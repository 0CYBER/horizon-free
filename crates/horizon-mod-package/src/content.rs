//! A content mod's `assets/` and `data/` (API 0.2, docs/modpacks.md): the
//! files it adds to the game's resource tree, and the blocks, items, mob
//! effects, entity types, menu types and processing machines it declares in
//! `data/<id>/horizon/{block,item,mob_effect,entity_type,menu,machine}/`.
//!
//! Content is data, not code: nothing here executes. What a mod
//! may add is fenced instead. Its own namespaces (its id and the ones its
//! manifest lists), plus additions to vanilla tags, to the convention
//! tags (`c`, which NeoForge and Fabric mods share), to the villagers'
//! work-block tags (`horizon:villager_secondary_poi/<job>`) and to the
//! golem-head tag (`horizon:golem_heads`). Paths are plain, files
//! and totals are capped, vanilla ids cannot be redefined, and no two mods
//! share a namespace ([`clash`]).
use crate::manifest::Manifest;
pub use horizon_core::arm_pose::ArmPose;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
};

/// Content files per mod, bytes per file and bytes per mod. A big decoration mod carries
/// more than 65,536 files (about 87,000 in about 200 MiB), so the file count is
/// 2^18 and the bytes stay what bounds a mod. `MAX_FILE`/`MAX_TOTAL` remain the
/// primary byte-size guards; `HORIZON_MAX_CONTENT_FILES` overrides [`MAX_FILES`]
/// when set to a positive integer.
pub const MAX_FILES: usize = 1 << 18;
/// Environment override for the content-file cap. Parsed as a positive integer.
/// Invalid or zero values fall back to [`MAX_FILES`].
pub const MAX_FILES_ENV: &str = "HORIZON_MAX_CONTENT_FILES";
pub const MAX_FILE: u64 = 16 << 20;
pub const MAX_TOTAL: u64 = 512 << 20;

/// Returns the active content-file cap.
///
/// Default is [`MAX_FILES`]. `HORIZON_MAX_CONTENT_FILES` overrides it when set to a
/// positive integer; invalid values fall back to the default.
pub fn max_files() -> usize {
    parse_max_files(std::env::var(MAX_FILES_ENV).ok().as_deref())
}

fn parse_max_files(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(MAX_FILES)
}

/// Why the game would refuse a content file for what it is, not where it lies
/// ([`check_path`]): an executable, by its extension or its first bytes (a `#!`
/// script, an ELF, Mach-O, PE or wasm binary). A tool that writes content,
/// such as a port of a Java mod, leaves such a file out; the game refuses the
/// whole mod for one.
pub fn check_bytes(name: &str, bytes: &[u8]) -> Result<(), String> {
    crate::manifest::check_file(name, 0o100_644, || Ok(bytes)).map_err(|e| e.to_string())
}

/// Checks a content path: `assets/` or `data/`, then `/`-separated parts of
/// `[a-z0-9_.-]`, none of them `.` or `..` and none ending in `.` (vanilla's
/// resource-location characters, so the path means the same on every OS: Windows
/// drops a trailing dot). No part is a Windows device name or over 255 bytes either.
pub fn check_path(name: &str) -> Result<(), String> {
    let bad = || format!("{name:?} is not a plain assets/ or data/ path");
    let mut parts = name.split('/');
    if !matches!(parts.next(), Some("assets" | "data")) {
        return Err(bad());
    }
    let mut count = 0;
    for part in parts {
        count += 1;
        let chars_ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if part.is_empty() || part.ends_with('.') || !chars_ok {
            return Err(bad());
        }
        if let Some(why) = crate::manifest::part_problem(part) {
            return Err(format!("{name:?}: {why}; rename it"));
        }
    }
    // assets/<namespace>/<file> at least.
    if count < 2 {
        return Err(bad());
    }
    Ok(())
}

/// The shared resource namespace fence for folders and native archives.
pub(crate) fn check_namespace(name: &str, manifest: &Manifest) -> Result<(), String> {
    let mut parts = name.splitn(3, '/');
    let (top, namespace, rest) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let id = manifest.id.as_str();
    let own = namespace == id;
    let owned = own || manifest.namespaces.iter().any(|n| n == namespace);
    // Vanilla's own files stay vanilla's; a mod may only add to its
    // tags and atlases, and to the convention tags mods share.
    let shared = matches!(namespace, "minecraft" | "c");
    let atlas = top == "assets" && namespace == "minecraft" && rest.starts_with("atlases/");
    // A vanilla item's model definition (`assets/minecraft/items/<item>.json`, one flat file per item): the
    // way to change how a vanilla item is drawn (use and eating animations, per-state models). The models
    // and textures it names may be the mod's own or vanilla's; the check does not restrict them.
    let item_definition = top == "assets"
        && namespace == "minecraft"
        && rest
            .strip_prefix("items/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|item| {
                !item.is_empty()
                    && item
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    // The blocks each job's villagers also work at, which the villager brain reads: one
    // `<job>.json` per job, nothing deeper; the rest of the `horizon` namespace stays the game's.
    let villager_poi = top == "data"
        && namespace == "horizon"
        && rest
            .strip_prefix("tags/block/villager_secondary_poi/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|job| {
                !job.is_empty()
                    && job
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    let golem_heads =
        top == "data" && namespace == "horizon" && rest == "tags/block/golem_heads.json";
    let allowed = owned
        || (top == "data" && shared && rest.starts_with("tags/"))
        || atlas
        || item_definition
        || villager_poi
        || golem_heads;
    if !allowed {
        return Err(format!(
            "{name}: a mod adds files in its own namespaces ({top}/{id}/ and those listed in namespaces), to vanilla and convention (c) tags, to the villagers' work-block tags (data/horizon/tags/block/villager_secondary_poi/<job>.json, <job> of [a-z0-9_]), to the golem-head tag (data/horizon/tags/block/golem_heads.json), to vanilla's atlases, or to a vanilla item's model definition (assets/minecraft/items/<item>.json)"
        ));
    }

    Ok(())
}

/// A vanilla identifier, `minecraft:path`.
/// `Identifier.isValidNamespace` and `isValidPath` on an id with both parts
/// given: `[a-z0-9_.-]`, and `/` in the path too.
pub fn namespaced_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b);
    id.split_once(':').is_some_and(|(namespace, path)| {
        !namespace.is_empty()
            && !path.is_empty()
            && namespace.bytes().all(ok)
            && path.bytes().all(|b| ok(b) || b == b'/')
    })
}

fn vanilla_id(id: &str) -> bool {
    id.strip_prefix("minecraft:").is_some_and(|path| {
        !path.is_empty()
            && path
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_./-".contains(&b))
    })
}

/// What a declared block changes from its template; unset keeps the
/// template's value.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BlockProperties {
    /// Destroy time in seconds of hand mining (-1: unbreakable).
    pub hardness: Option<f32>,
    pub explosion_resistance: Option<f32>,
    /// Light emitted, 0 to 15.
    pub light: Option<u8>,
    /// `true`: the block's parts answer `light_emission`, the light a cell emits by where it is
    /// (`IBlockExtension.hasDynamicLightEmission`); `light` is a cell's without an answer.
    pub dynamic_light: Option<bool>,
    pub requires_tool: Option<bool>,
    pub friction: Option<f32>,
    /// A `MapColor` id, 0 to 61.
    pub map_color: Option<u8>,
    /// A vanilla block whose sounds this block uses.
    pub sounds: Option<String>,
    /// Which states tick randomly, whatever the template does (`isRandomlyTicking`).
    pub random_ticks: Option<RandomTicks>,
    /// How the block is drawn, whatever the template does (`BlockBehaviour.getRenderShape`).
    pub render_shape: Option<RenderShape>,
    /// Vanilla's piston push reaction, or the template's when unset.
    #[serde(default, deserialize_with = "deserialize_push_reaction")]
    pub push_reaction: Option<PushReaction>,
    /// `false`: the block occludes nothing, so its neighbours' faces are drawn and light passes
    /// it (`BlockBehaviour.Properties.noOcclusion`); unset or `true`: as its template.
    pub occludes: Option<bool>,
    /// `false`: the breaking crack (`destroy_stage_0..9`) is not drawn on the block, as for a
    /// block broken by use; unset or `true`, it is drawn. Only the overlay: the break and the
    /// destroy-progress packets are vanilla's.
    pub destroy_overlay: Option<bool>,
    /// Vanilla's `NoteBlockInstrument` constant name, or the template's when unset.
    #[serde(default, deserialize_with = "deserialize_note_instrument")]
    pub instrument: Option<NoteInstrument>,
    /// Whether lava can ignite this block (`BlockBehaviour.Properties.ignitedByLava`); unset
    /// inherits the template.
    pub ignited_by_lava: Option<bool>,
    /// Whether this block can be replaced by placement and features
    /// (`BlockBehaviour.Properties.replaceable`); unset inherits the template.
    pub replaceable: Option<bool>,
    /// `true`: hide faces against another state of the same block (`same_block`); `false`:
    /// disable same-block face skipping (`never`); unset inherits the template's render rule.
    pub skip_same_block_faces: Option<bool>,
    /// Whether this block conducts redstone power (`BlockBehaviour.Properties.isRedstoneConductor`);
    /// unset inherits the template.
    pub redstone_conductor: Option<bool>,
}

/// Vanilla's `NoteBlockInstrument`, by its constant's name.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NoteInstrument {
    Harp,
    Basedrum,
    Snare,
    Hat,
    Bass,
    Flute,
    Bell,
    Guitar,
    Chime,
    Xylophone,
    IronXylophone,
    CowBell,
    Didgeridoo,
    Bit,
    Banjo,
    Pling,
    Trumpet,
    TrumpetExposed,
    TrumpetOxidized,
    TrumpetWeathered,
    Zombie,
    Skeleton,
    Creeper,
    Dragon,
    WitherSkeleton,
    Piglin,
    CustomHead,
}

impl NoteInstrument {
    /// Every vanilla instrument, in `NoteBlockInstrument` declaration order.
    pub const ALL: [Self; 27] = [
        Self::Harp,
        Self::Basedrum,
        Self::Snare,
        Self::Hat,
        Self::Bass,
        Self::Flute,
        Self::Bell,
        Self::Guitar,
        Self::Chime,
        Self::Xylophone,
        Self::IronXylophone,
        Self::CowBell,
        Self::Didgeridoo,
        Self::Bit,
        Self::Banjo,
        Self::Pling,
        Self::Trumpet,
        Self::TrumpetExposed,
        Self::TrumpetOxidized,
        Self::TrumpetWeathered,
        Self::Zombie,
        Self::Skeleton,
        Self::Creeper,
        Self::Dragon,
        Self::WitherSkeleton,
        Self::Piglin,
        Self::CustomHead,
    ];

    /// The constant's name, as `block-behaviours.json` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Harp => "HARP",
            Self::Basedrum => "BASEDRUM",
            Self::Snare => "SNARE",
            Self::Hat => "HAT",
            Self::Bass => "BASS",
            Self::Flute => "FLUTE",
            Self::Bell => "BELL",
            Self::Guitar => "GUITAR",
            Self::Chime => "CHIME",
            Self::Xylophone => "XYLOPHONE",
            Self::IronXylophone => "IRON_XYLOPHONE",
            Self::CowBell => "COW_BELL",
            Self::Didgeridoo => "DIDGERIDOO",
            Self::Bit => "BIT",
            Self::Banjo => "BANJO",
            Self::Pling => "PLING",
            Self::Trumpet => "TRUMPET",
            Self::TrumpetExposed => "TRUMPET_EXPOSED",
            Self::TrumpetOxidized => "TRUMPET_OXIDIZED",
            Self::TrumpetWeathered => "TRUMPET_WEATHERED",
            Self::Zombie => "ZOMBIE",
            Self::Skeleton => "SKELETON",
            Self::Creeper => "CREEPER",
            Self::Dragon => "DRAGON",
            Self::WitherSkeleton => "WITHER_SKELETON",
            Self::Piglin => "PIGLIN",
            Self::CustomHead => "CUSTOM_HEAD",
        }
    }
}

fn deserialize_note_instrument<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<NoteInstrument>, D::Error> {
    Option::<NoteInstrument>::deserialize(deserializer)
        .map_err(|e| serde::de::Error::custom(format!("instrument: {e}")))
}

/// Vanilla's `PushReaction`, by its constant's name.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PushReaction {
    PushPull,
    Push,
    Popped,
    Immoveable,
    IgnoreEntity,
}

impl PushReaction {
    /// The constant's name, as the block tables write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PushPull => "PUSH_PULL",
            Self::Push => "PUSH",
            Self::Popped => "POPPED",
            Self::Immoveable => "IMMOVEABLE",
            Self::IgnoreEntity => "IGNORE_ENTITY",
        }
    }
}

fn deserialize_push_reaction<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PushReaction>, D::Error> {
    Option::<PushReaction>::deserialize(deserializer)
        .map_err(|e| serde::de::Error::custom(format!("push_reaction: {e}")))
}

/// Vanilla's `RenderShape`, by its constant's name: `MODEL` puts the block model in the chunk
/// mesh, `ENTITYBLOCK_ANIMATED` leaves it out for a block whose parts are drawn every frame
/// (its block entity's drawing), and `INVISIBLE` draws nothing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RenderShape {
    Model,
    EntityblockAnimated,
    Invisible,
}

impl RenderShape {
    /// The constant's name, as the block tables write it.
    pub fn name(self) -> &'static str {
        match self {
            RenderShape::Model => "MODEL",
            RenderShape::EntityblockAnimated => "ENTITYBLOCK_ANIMATED",
            RenderShape::Invisible => "INVISIBLE",
        }
    }
}

/// Which of a block's states get random ticks (`BlockBehaviour.isRandomlyTicking(state)`), so a
/// crop, sapling or soil on a template that doesn't tick still grows. The sections' random tick
/// counts follow it, and `native_random_tick` fires for the states it picks.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum RandomTicks {
    /// Every state (`true`), or none (`false`, for a template that ticks).
    All(bool),
    /// The states whose own state property `property` is one of `values`.
    States {
        property: String,
        values: Vec<String>,
    },
}

impl RandomTicks {
    /// Whether a state ticks, `combo` being its values of the block's own state properties.
    pub fn applies(&self, combo: &[(String, String)]) -> bool {
        match self {
            RandomTicks::All(all) => *all,
            RandomTicks::States { property, values } => combo
                .iter()
                .any(|(name, value)| name == property && values.contains(value)),
        }
    }
}

/// Values selected by one property or an ordered tuple of state properties.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StateValues<T> {
    #[serde(default)]
    pub property: String,
    #[serde(default)]
    pub properties: Vec<String>,
    #[serde(default)]
    pub values: BTreeMap<String, T>,
    pub default: Option<T>,
}

/// Block-local boxes selected by one state property or an ordered tuple.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BlockShapes(pub StateValues<Vec<[f64; 6]>>);

impl std::ops::Deref for BlockShapes {
    type Target = StateValues<Vec<[f64; 6]>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for BlockShapes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
/// Light emitted by a state, as an integer from 0 to 15.
pub type StateLight = StateValues<u8>;

impl<T> StateValues<T> {
    pub fn property_names(&self) -> Vec<&str> {
        if self.property.is_empty() {
            self.properties.iter().map(String::as_str).collect()
        } else {
            vec![self.property.as_str()]
        }
    }

    fn check_selection(&self, label: &str) -> Result<(), String> {
        let names = self.property_names();
        if (!self.property.is_empty() && !self.properties.is_empty())
            || names.iter().any(|name| !state_name(name))
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
            || (names.is_empty() && !self.values.is_empty())
            || (self.values.is_empty() && self.default.is_none())
        {
            return Err(format!(
                "{label} needs distinct properties and values, or a default"
            ));
        }
        for key in self.values.keys() {
            let values: Vec<_> = key.split(',').collect();
            if values.len() != names.len() || values.iter().any(|value| !state_name(value)) {
                return Err(format!(
                    "invalid {label} key {key:?}: one value per property"
                ));
            }
        }
        Ok(())
    }
}

impl BlockShapes {
    fn check(&self) -> Result<(), String> {
        self.check_selection("shapes")?;
        for boxes in self.values.values().chain(self.default.iter()) {
            if boxes.iter().any(|bounds| {
                bounds.iter().any(|value| !value.is_finite())
                    || (0..3).any(|axis| bounds[axis] > bounds[axis + 3])
            }) {
                return Err("shape needs finite boxes with ordered bounds".into());
            }
        }
        Ok(())
    }
}

impl StateLight {
    fn check(&self) -> Result<(), String> {
        self.check_selection("state_light")?;
        if self
            .values
            .values()
            .chain(self.default.iter())
            .any(|value| *value > 15)
        {
            return Err("state_light values are integers 0 to 15".into());
        }
        Ok(())
    }
}

/// The querying entity class, captured by the real caller. Empty and position-only
/// queries have no entity and always use the ordinary shape tables.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum ShapeEntityKind {
    Item,
    Player,
    Living,
    Other,
}
impl ShapeEntityKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Player => "player",
            Self::Living => "living",
            Self::Other => "other",
        }
    }
}

/// A vanilla block's shape for one entity class: each state's own vanilla shape of the
/// same channel cut to a box, or a table of boxes by the block's vanilla state properties.
#[derive(Clone, Debug, PartialEq)]
pub enum VanillaShape {
    /// `{"clip": [minX,minY,minZ,maxX,maxY,maxZ]}`, in block units.
    Clip([f64; 6]),
    /// A shape table, as `shapes` takes it.
    Table(BlockShapes),
}

impl<'de> Deserialize<'de> for VanillaShape {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Clip {
            clip: [f64; 6],
        }
        let value = serde_json::Value::deserialize(d)?;
        if value.get("clip").is_some() {
            let Clip { clip } = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self::Clip(clip))
        } else {
            serde_json::from_value(value)
                .map(Self::Table)
                .map_err(serde::de::Error::custom)
        }
    }
}

/// Entity-context outlines and collisions for vanilla blocks
/// (`data/<id>/horizon/vanilla_block_shapes/<name>.json`, or `mod_api::VanillaBlockShapes`
/// from code): a mod block's `outline_context_shapes` and `collision_context_shapes`, for
/// blocks no mod owns.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VanillaBlockShapes {
    /// `minecraft:<path>` block ids.
    pub blocks: Vec<String>,
    #[serde(default)]
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
    #[serde(default)]
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
}

impl VanillaBlockShapes {
    /// What can be checked without the vanilla registry: ids, boxes and tables. Whether each
    /// block exists, its tables' properties and its shape being static are checked at load.
    pub fn check(&self) -> Result<(), String> {
        if self.blocks.is_empty() {
            return Err("vanilla block shapes name no blocks".into());
        }
        let mut seen = BTreeSet::new();
        for block in &self.blocks {
            if !vanilla_id(block) {
                return Err(format!("{block:?} is not a minecraft: block id"));
            }
            if !seen.insert(block) {
                return Err(format!("{block} is named twice"));
            }
        }
        if self.outline_context_shapes.is_empty() && self.collision_context_shapes.is_empty() {
            return Err("vanilla block shapes declare no outline or collision".into());
        }
        for shape in self
            .outline_context_shapes
            .values()
            .chain(self.collision_context_shapes.values())
        {
            match shape {
                VanillaShape::Clip(bounds) => {
                    if bounds.iter().any(|value| !value.is_finite())
                        || (0..3).any(|axis| bounds[axis] > bounds[axis + 3])
                    {
                        return Err("clip needs a finite box with ordered bounds".into());
                    }
                }
                VanillaShape::Table(table) => table.check()?,
            }
        }
        Ok(())
    }
}

/// A state property a block declares on its own, beside its template's.
/// A block's states become the template's states times these values, so a
/// pipe can have a connection per side without a template that has one.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum StateProperty {
    /// `false` and `true`, in vanilla's spelling.
    Boolean,
    /// A list of values, in the order the state space is built in.
    Enum { values: Vec<String> },
}

impl StateProperty {
    /// Its values, in the order the state space is built in; a boolean's two
    /// come `false` first, as vanilla orders them.
    pub fn values(&self) -> Vec<&str> {
        match self {
            StateProperty::Boolean => vec!["false", "true"],
            StateProperty::Enum { values } => values.iter().map(String::as_str).collect(),
        }
    }
}

/// A vanilla state property's name, and a value's: lower case, digits and
/// underscores (`minecraft:oak_log` is `axis`, a repeater is `delay`).
fn state_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Vanilla's default suspicious stew effect duration in ticks (`SuspiciousStewEffects.DEFAULT_DURATION`).
pub const DEFAULT_SUSPICIOUS_STEW_DURATION: i32 = 160;

fn default_stew_duration() -> i32 {
    DEFAULT_SUSPICIOUS_STEW_DURATION
}

/// One effect entry in a block's `suspicious_stew_effects` (`SuspiciousStewEffects.Entry`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SuspiciousStewEffect {
    pub id: String,
    #[serde(default = "default_stew_duration")]
    pub duration: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockFile {
    template: String,
    #[serde(default)]
    growing_plant: Option<GrowingPlant>,
    #[serde(default)]
    properties: BlockProperties,
    shapes: Option<BlockShapes>,
    collision_shapes: Option<BlockShapes>,
    #[serde(default)]
    outline_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    #[serde(default)]
    collision_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    interaction_shapes: Option<BlockShapes>,
    state_light: Option<StateLight>,
    #[serde(default)]
    state_properties: BTreeMap<String, StateProperty>,
    #[serde(default)]
    default_state: BTreeMap<String, String>,
    #[serde(default)]
    connects_to: Option<String>,
    #[serde(default)]
    thickness: Option<f32>,
    #[serde(default)]
    wood_type: Option<String>,
    #[serde(default)]
    wall_block: Option<String>,
    attachment_direction: Option<String>,
    #[serde(default)]
    sign_text_color: Option<String>,
    #[serde(default)]
    sign_text_glow: Option<bool>,
    #[serde(default)]
    base_block: Option<String>,
    #[serde(default)]
    scaffolding_collision: bool,
    #[serde(default)]
    shapes_from_block_entity: bool,
    #[serde(default)]
    suspicious_stew_effects: Vec<SuspiciousStewEffect>,
    #[serde(default = "yes")]
    item: bool,
    #[serde(default = "yes")]
    use_block_description_prefix: bool,
    #[serde(default)]
    open_sound: Option<String>,
    #[serde(default)]
    close_sound: Option<String>,
    block_item: Option<String>,
    #[serde(default)]
    pick_item: Option<String>,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    menu: Option<String>,
    #[serde(default)]
    without_mod: Option<String>,
}
fn yes() -> bool {
    true
}

/// A block the mod adds: a vanilla template's behaviour, states and shapes
/// under a new id, with `properties` applied. A mod's code declares one as a
/// `mod_api::Block` (`native_blocks`), whose `item` is true as a file's is.
/// Here `..Default::default()` leaves the rest as a file leaves it out, except
/// `item`, false: the engine's own blocks, such as a fluid's, have none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// `<mod id>:<path>`.
    pub id: String,
    /// The vanilla block it copies, `minecraft:<path>`.
    pub template: String,
    /// A custom growing-plant family, declared on its head block. The same
    /// pair is used for survival checks of both the head and body blocks.
    pub growing_plant: Option<GrowingPlant>,
    pub properties: BlockProperties,
    pub shapes: Option<BlockShapes>,
    pub collision_shapes: Option<BlockShapes>,
    /// Independent overrides for actual entity queries; omitted kinds use the defaults.
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    /// Ray-face override; does not replace the outline hit point or create a hit.
    pub interaction_shapes: Option<BlockShapes>,
    /// Per-state emission; takes precedence over `properties.light`.
    pub state_light: Option<StateLight>,
    /// State properties of its own, which its template does not have.
    pub state_properties: BTreeMap<String, StateProperty>,
    /// State properties overlaid on the template default.
    pub default_state: BTreeMap<String, String>,
    /// Also add a block item with the same id.
    pub item: bool,
    /// Name the block's item by its own key (`item.<namespace>.<path>`) instead of
    /// the block's (`block.<namespace>.<path>`): the inverse of `use_block_description_prefix`,
    /// so `Default` leaves it false. Needs `item` true.
    pub own_item_name: bool,
    /// The sound event a fence gate plays opening, instead of its wood's
    /// (`WoodType.fenceGateOpen`); needs a `*_fence_gate` template.
    pub open_sound: Option<String>,
    /// The sound event a fence gate plays closing (`WoodType.fenceGateClose`).
    pub close_sound: Option<String>,
    /// The item this block is, for pick-block and `Block.asItem`, when
    /// it is not a block item of its own: an item of this mod or a vanilla
    /// one, checked to exist when the content loads. Needs `item` false.
    pub block_item: Option<String>,
    /// The item pick-block takes from this block (`getCloneItemStack`), when it is not
    /// the block's item: a mature crop picks its seed. An item of this mod or a vanilla
    /// one, checked to exist when the content loads. Absent is the block's item.
    pub pick_item: Option<String>,
    /// Its item's component patch, as an [`Item`]'s.
    pub components: BTreeMap<String, serde_json::Value>,
    /// The `menu/` type right-clicking the block opens, holding its slots in
    /// its block entity (`ModBlockEntity`). One of this mod's own, checked
    /// when the content loads; the block is a container of that many slots.
    pub menu: Option<String>,
    /// A connecting block (template `minecraft:chorus_plant`, a `PipeBlock`
    /// without the chorus plant's rules): the block tag, without `#`, whose
    /// blocks it joins besides itself (a cable's machines).
    pub connects_to: Option<String>,
    /// A connecting block's width in pixels (2 to 14): its shapes, the
    /// chorus plant's (10) when unset.
    pub thickness: Option<f32>,
    /// A sign's `WoodType` (template a vanilla sign), which names its editor's
    /// background: `<namespace>:<path>` a mod's texture, a bare name vanilla's.
    /// The template's when unset.
    pub wood_type: Option<String>,
    /// The wall form placed by this block's item, another block of this mod.
    /// Signs require the matching wall sign template.
    pub wall_block: Option<String>,
    /// `"down"` for a floor or `"up"` for a ceiling; requires `wall_block`.
    pub attachment_direction: Option<String>,
    /// A sign's new text colour (`SignBlockEntity.createDefaultSignText`): a `DyeColor` name,
    /// black when unset. Applies to a sign when it is placed, front and back.
    pub sign_text_color: Option<String>,
    /// Whether a new sign's text glows, false when unset.
    pub sign_text_glow: Option<bool>,
    /// The block farmland turns into; the template's base when unset.
    pub base_block: Option<String>,
    /// Whether this block uses scaffolding-style collision (stand on top, climb up, descend
    /// through like vanilla scaffolding).
    pub scaffolding_collision: bool,
    /// Whether its block entity publishes its outline and collision (`BlockEntityShapes`, its
    /// handle's `set_shapes`); the declared shapes stand until it does. Needs a block entity
    /// type that owns the block. False when unset.
    pub shapes_from_block_entity: bool,
    /// Suspicious stew effects supplied by this block (`SuspiciousEffectHolder`), in list order.
    pub suspicious_stew_effects: Vec<SuspiciousStewEffect>,
}

impl Block {
    /// Whether the block collides as scaffolding: declared so, or copied from vanilla's
    /// scaffolding, whose collision depends on who touches it and so has no other rule.
    pub fn collides_as_scaffolding(&self) -> bool {
        self.scaffolding_collision || self.template == "minecraft:scaffolding"
    }
}

/// The paired blocks and vertical direction of a content growing plant.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GrowingPlant {
    /// The declared growing-plant head block id.
    pub head: String,
    /// The declared growing-plant body block id.
    pub body: String,
    /// Direction in which the family grows.
    pub direction: GrowingPlantDirection,
    /// Whether the family refuses support blocks tagged `cannot_support_kelp`.
    #[serde(default)]
    pub kelp: bool,
}

impl GrowingPlant {
    pub fn direction_name(&self) -> &'static str {
        match self.direction {
            GrowingPlantDirection::Up => "up",
            GrowingPlantDirection::Down => "down",
        }
    }
}

/// The vertical direction of a growing plant.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GrowingPlantDirection {
    Up,
    Down,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabFile {
    title: String,
    icon: CreativeTabIconFile,
    items: Vec<CreativeTabIconFile>,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CreativeTabIconFile {
    Item(String),
    Stack(CreativeTabIconStack),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabIconStack {
    id: String,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
}

/// Where a creative-tab stack sits, so a refusal can name the icon or the item.
#[derive(Clone, Copy)]
enum CreativeTabSlot {
    Icon,
    Item(usize),
}

/// One creative-tab stack: a plain item id, or an id with components.
fn creative_tab_entry(
    name: &str,
    entry: CreativeTabIconFile,
    slot: CreativeTabSlot,
) -> Result<(String, Option<horizon_core::nbt::Tag>), String> {
    let id_like = |s: &str| {
        s.split_once(':')
            .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty())
    };
    match entry {
        CreativeTabIconFile::Item(id) if id_like(&id) => Ok((id, None)),
        CreativeTabIconFile::Item(_) => Err(match slot {
            CreativeTabSlot::Icon => {
                format!("{name}: icon and items are item ids (namespace:path)")
            }
            CreativeTabSlot::Item(_) => {
                format!("{name}: items are item ids (namespace:path)")
            }
        }),
        CreativeTabIconFile::Stack(stack) => {
            let id_field = match slot {
                CreativeTabSlot::Icon => "icon.id".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}].id"),
            };
            if !namespaced_id(&stack.id) {
                return Err(format!(
                    "{name}: {id_field} must be a valid item id (namespace:path)"
                ));
            }
            let components_field = match slot {
                CreativeTabSlot::Icon => "icon".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}]"),
            };
            check_components(&stack.components, &[])
                .map_err(|e| format!("{name}: {components_field}: {e}"))?;
            let components = if stack.components.is_empty() {
                None
            } else {
                let fields = stack
                    .components
                    .iter()
                    .map(|(key, value)| (key.as_str(), value));
                let convert_field = match slot {
                    CreativeTabSlot::Icon => "icon.components".to_string(),
                    CreativeTabSlot::Item(i) => format!("items[{i}].components"),
                };
                let map = horizon_core::json_nbt::json_fields_to_compound(fields, 1)
                    .map_err(|e| format!("{name}: {convert_field}: {e}"))?;
                Some(horizon_core::nbt::Tag::Compound(map))
            };
            Ok((stack.id, components))
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(deny_unknown_fields)]
struct FluidFile {
    sprite: Option<String>,
    tint: Option<u32>,
    bucket_item: Option<String>,
    light_level: Option<u8>,
    world: Option<WorldFluid>,
}

/// What makes a fluid exist in the world: a block holding it, as `minecraft:water`'s does, and
/// how it flows. Each value defaults to water's, in `data/<id>/horizon/fluid/` as in code
/// (`Registrar::declare_world_fluid`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(default, deny_unknown_fields)]
pub struct WorldFluid {
    /// Game ticks between two flow steps (`Fluid.getTickDelay`), 1 or more.
    pub tick_delay: i32,
    /// What it loses per block it flows (`FlowingFluid.getDropOff`), 1 to 7.
    pub drop_off: i32,
    /// How far it looks for a way down (`FlowingFluid.getSlopeFindDistance`), 1 to 4.
    pub slope_find_distance: i32,
    /// Whether two sources make a third (`FlowingFluid.canConvertToSource`). Off by default:
    /// water's comes from a game rule, which a mod's fluid does not read.
    pub source_conversion: bool,
    /// Whether it registers a filled bucket item (`<id>_bucket` unless `bucket_item` overrides it).
    pub bucket: bool,
    /// The flowing form's id in the fluid's namespace (`<namespace>:flowing_<path>` when unset).
    pub flowing: Option<String>,
}
impl Default for WorldFluid {
    fn default() -> Self {
        Self {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            source_conversion: false,
            bucket: true,
            flowing: None,
        }
    }
}
impl WorldFluid {
    /// Refuses values the simulation cannot run: no step, no spread, an unbounded search, or an
    /// invalid flowing identifier.
    pub fn check(&self) -> Result<(), String> {
        if self.tick_delay < 1 {
            return Err("tick_delay is 1 or more".into());
        }
        if !(1..=7).contains(&self.drop_off) {
            return Err("drop_off is 1 to 7".into());
        }
        if !(1..=4).contains(&self.slope_find_distance) {
            return Err("slope_find_distance is 1 to 4".into());
        }
        if let Some(flowing) = &self.flowing
            && !namespaced_id(flowing)
        {
            return Err("flowing is a namespaced identifier (namespace:path)".into());
        }
        Ok(())
    }
}

/// How a fluid the mod names looks on the client (`data/<id>/horizon/fluid/`), as
/// NeoForge's `IClientFluidTypeExtensions`: `getStillTexture` and `getTintColor`.
/// The fluid needs no block, so it can be a fluid only a tank holds.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
pub struct FluidLook {
    /// `<mod id>:<path>`.
    pub id: String,
    /// An atlas sprite id (`namespace:path`); none draws a flat square of the tint.
    pub sprite: Option<String>,
    /// `0xAARRGGBB`.
    pub tint: Option<u32>,
    /// The filled bucket item's id (`Fluid.getBucket`), when declared explicitly.
    pub bucket_item: Option<String>,
    /// Emitted light level (`FluidType.getLightLevel`), 0 to 15.
    pub light_level: u8,
    /// How it exists in the world; none for a fluid only a tank holds.
    pub world: Option<WorldFluid>,
}
impl FluidLook {
    /// The registry name of its flowing form: `world.flowing` when declared, else
    /// `<namespace>:flowing_<path>`.
    pub fn flowing_id(&self) -> String {
        if let Some(flowing) = self.world.as_ref().and_then(|w| w.flowing.as_deref()) {
            return flowing.to_owned();
        }
        match self.id.split_once(':') {
            Some((namespace, path)) => format!("{namespace}:flowing_{path}"),
            None => format!("flowing_{}", self.id),
        }
    }
    /// The generated filled bucket item a world fluid registers when `world.bucket` is true.
    pub fn bucket_id(&self) -> Option<String> {
        self.world.as_ref().filter(|world| world.bucket).map(|_| {
            self.bucket_item
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", self.id))
        })
    }
    /// The block a world fluid is in the world: water's behaviour and states under its own id,
    /// emitting the fluid's `light_level`.
    pub fn world_block(&self) -> Option<Block> {
        self.world.as_ref().map(|_| {
            let mut block = Block {
                id: self.id.clone(),
                template: "minecraft:water".into(),
                ..Block::default()
            };
            block.properties.light = (self.light_level > 0).then_some(self.light_level);
            block
        })
    }
    /// The item its bucket is: a water bucket's under its own id, leaving the empty bucket.
    pub fn world_bucket(&self) -> Option<Item> {
        self.bucket_id().map(|id| Item {
            id,
            template: "minecraft:water_bucket".into(),
            crafting_remainder: Some("minecraft:bucket".into()),
            ..Item::default()
        })
    }
}

/// What a world fluid draws with beyond its [`FluidLook`], as NeoForge's fluid models: registered
/// by a client mod in `register_fluid_models`. An unset sprite keeps the look's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FluidModel {
    /// The world fluid's id, `<mod id>:<path>`.
    pub fluid: String,
    /// The block atlas sprite on a surface at rest; the look's `sprite` when unset.
    pub still: Option<String>,
    /// The sprite on a surface that flows, and on its sides; `still` when unset.
    pub flowing: Option<String>,
    /// The sprite on sides against glass and leaves, as water's overlay; `flowing` when unset.
    pub overlay: Option<String>,
    /// `0xRRGGBB` over the sprites; the look's tint when unset.
    pub tint: Option<u32>,
}

/// One item listed on a creative tab: a plain id, or a stack with components.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTabItem {
    pub id: String,
    /// The stack's components compound, absent for an item-id-only entry.
    pub components: Option<horizon_core::nbt::Tag>,
}

/// A creative inventory tab the mod adds (`data/<id>/horizon/creative_tab/`):
/// its title, the item on its button, and its items in order. Items no mod
/// or vanilla registers are left out when the game loads.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTab {
    /// `<mod id>:<path>`.
    pub id: String,
    pub title: String,
    pub icon: String,
    /// The icon stack's components compound, absent for an item-id-only icon.
    pub icon_components: Option<horizon_core::nbt::Tag>,
    pub items: Vec<CreativeTabItem>,
    /// An optional custom tab this one precedes.
    pub before: Option<String>,
    /// An optional custom tab this one follows.
    pub after: Option<String>,
}

/// Orders custom tabs by their declared constraints. Unavailable anchors in
/// other packages add no edges. Prefer the original order whenever multiple
/// tabs are ready to be placed; tab IDs and vanilla positions never change.
pub fn sort_creative_tabs(tabs: &mut [&CreativeTab]) -> Result<(), String> {
    if !tabs.iter().any(|t| t.before.is_some() || t.after.is_some()) {
        return Ok(());
    }
    let indices: BTreeMap<_, _> = tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| (tab.id.as_str(), i))
        .collect();
    let mut successors = vec![Vec::new(); tabs.len()];
    let mut incoming = vec![0; tabs.len()];
    let mut edge = |before: usize, after: usize| {
        successors[before].push(after);
        incoming[after] += 1;
    };
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(&j) = tab.before.as_deref().and_then(|id| indices.get(id)) {
            edge(i, j);
        }
        if let Some(&j) = tab.after.as_deref().and_then(|id| indices.get(id)) {
            edge(j, i);
        }
    }
    let mut ready: BTreeSet<_> = (0..tabs.len()).filter(|&i| incoming[i] == 0).collect();
    let mut ordered = Vec::with_capacity(tabs.len());
    while let Some(i) = ready.pop_first() {
        ordered.push(tabs[i]);
        for &j in &successors[i] {
            incoming[j] -= 1;
            if incoming[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if ordered.len() != tabs.len() {
        let blocked = tabs
            .iter()
            .zip(incoming)
            .filter_map(|(tab, n)| (n > 0).then_some(tab.id.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("creative tab ordering cycle blocks: {blocked}"));
    }
    tabs.copy_from_slice(&ordered);
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Epic,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemFile {
    template: String,
    max_stack_size: Option<u8>,
    rarity: Option<Rarity>,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
    crafting_remainder: Option<String>,
    block: Option<String>,
    arm_pose: Option<ArmPose>,
    shrink_after_ticks: Option<std::num::NonZeroU16>,
    without_mod: Option<String>,
}

/// An item the mod adds: a vanilla template item's components under a new
/// id, with these changed. A native mod may build one in code
/// (`native_items`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// The vanilla item it copies, `minecraft:<path>`.
    pub template: String,
    pub max_stack_size: Option<u8>,
    pub rarity: Option<Rarity>,
    /// A 26.3 data component patch over the template's: `!minecraft:<type>` removes one.
    pub components: BTreeMap<String, serde_json::Value>,
    /// What it leaves in the crafting grid (`Item.Properties.craftRemainder`):
    /// a vanilla item or one of the mod's own.
    pub crafting_remainder: Option<String>,
    /// The block placed by this item, if any.
    pub block: Option<String>,
    /// The arm pose a humanoid takes holding it, in place of vanilla's (`ArmPose`).
    pub arm_pose: Option<ArmPose>,
    /// Shrink by one on the logical server after this many uninterrupted use ticks.
    pub shrink_after_ticks: Option<std::num::NonZeroU16>,
}

/// `MobEffectCategory`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

/// One attribute modifier entry on a content mod's [`MobEffect`]
/// (`MobEffect.addAttributeModifier`), scaled by `amplifier + 1` while active.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EffectAttributeModifier {
    /// Target attribute registry id (`minecraft:movement_speed` or `<mod>:<path>`).
    pub attribute: String,
    /// Namespaced modifier id (`<mod>:<path>`).
    pub id: String,
    /// Modifier amount at amplifier 0 (multiplied by `amplifier + 1`).
    pub amount: f64,
    /// Vanilla operation name: `"add_value"`, `"add_multiplied_base"`, or `"add_multiplied_total"`.
    pub operation: String,
}

/// Valid `AttributeModifier.Operation` serialized names.
pub const ATTRIBUTE_MODIFIER_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A mob effect the mod adds: what `new MobEffect(category, color)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MobEffect {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    pub category: EffectCategory,
    /// RGB, `0x000000` to `0xFFFFFF`.
    pub color: u32,
    /// Where the effect sits in the HUD icons and the inventory's effect list
    /// (NeoForge's `IMobEffectExtension.getSortOrder`): compared where vanilla
    /// compares the colour, which it is when absent.
    #[serde(default)]
    pub sort_order: Option<i32>,
    /// Attribute modifiers attached to this effect (`MobEffect.addAttributeModifier`),
    /// scaled by `amplifier + 1` while active.
    #[serde(default)]
    pub attribute_modifiers: Vec<EffectAttributeModifier>,
}

/// One effect of a [`Potion`] (`MobEffectInstance`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PotionEffect {
    /// A mob effect id, vanilla's or a mod's.
    pub id: String,
    /// Ticks, -1 for ever.
    pub duration: i32,
    #[serde(default)]
    pub amplifier: u8,
}

/// A potion the mod adds: what `new Potion(name, effects...)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Potion {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// The suffix of its `item.minecraft.potion.effect.<name>` keys, and the
    /// splash, lingering and tipped arrow ones. The file's path when absent.
    #[serde(default)]
    pub name: String,
    /// None makes a base potion, as vanilla's `awkward` is.
    #[serde(default)]
    pub effects: Vec<PotionEffect>,
}

/// Vanilla's `DyeColor` names, by id.
pub const DYE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// the vanilla entity types a mod's type may copy: thrown item
/// projectiles (`ThrowableItemProjectile`), then living mobs
/// ([`LIVING_TEMPLATES`]).
pub const ENTITY_TEMPLATES: [&str; 47] = [
    "minecraft:snowball",
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

/// the [`ENTITY_TEMPLATES`] that are living mobs: a type copying one is a mob
/// of its template's class (NeoForge's `EntityType.Builder.of(Zombie::new,
/// ...)`), with its own default attributes (`EntityAttributeCreationEvent`).
/// Every hostile mob template is here — every vanilla `Monster` (`creeper`,
/// `enderman`, `stray`, `bogged`, `wither_skeleton`, `parched`, zombies,
/// skeletons, spiders, raiders, guardians and the rest) plus the other hostile
/// mobs (`ghast`, `hoglin`, `phantom`, `shulker`, `slime`, `magma_cube`) —
/// beside the neutral wandering trader (whose behaviour is all goals, which a
/// native mod can replace with `register_goals`) and villager (whose is its
/// brain), and the tameable cat, parrot and wolf (`TamableAnimal`): a type
/// copying one tames, sits and follows its owner.
pub const LIVING_TEMPLATES: [&str; 46] = [
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

pub mod entity_sounds;
mod entity_type;
mod fluid_interactions;
pub mod references;
pub use entity_type::EntityType;
pub use fluid_interactions::{FluidContact, FluidInteraction};

/// A block entity type declared in code, with the blocks it supports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntityType {
    pub id: String,
    pub blocks: Vec<String>,
}

/// a menu type the mod adds (vanilla's `MenuType`, NeoForge's
/// `IMenuTypeExtension.create`): its container's slot count, the
/// `ContainerData` count its menu syncs, and its take-only slots
/// (`FurnaceResultSlot.mayPlace`). The slots come first in the menu, then the
/// player's 36, and a mod screen (`native_screen`) places them.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuType {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// 1 to [`MAX_MENU_SLOTS`].
    pub slots: u16,
    /// 0 to [`MAX_MENU_SLOTS`].
    #[serde(default)]
    pub data_slots: u16,
    /// slots a player takes from but never puts into, each below `slots`.
    #[serde(default)]
    pub results: Vec<u16>,
    /// machine feed slots, each below `slots`, unique, and not a result or crafting slot.
    #[serde(default)]
    pub inputs: Vec<u16>,
    /// a crafting grid over some of the slots, which crafts as vanilla's
    /// crafting table does (`CraftingMenu`).
    #[serde(default)]
    pub crafting: Option<MenuCrafting>,
    /// slots that show other containers' slots instead of the block
    /// entity's, as a crafting station shows the chests beside it; a native
    /// mod names the containers (`native_menu_links`).
    #[serde(default)]
    pub links: Option<MenuLinks>,
    /// whether the menu appends the player's four worn armour slots (head to
    /// feet, `Inventory` 39..36) and off-hand slot (`Inventory` 40) after the
    /// 36 player inventory slots.
    #[serde(default)]
    pub player_equipment: bool,
}

/// a mod menu type's linked slots (`links`): `count` slots from `from` on,
/// which show the slots of the containers a native mod links them to
/// (`native_menu_links`), in order, rather than the block entity's. The
/// block entity never holds them; a linked slot with nothing behind it holds
/// nothing and takes nothing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuLinks {
    /// the first linked slot.
    pub from: u16,
    /// how many slots, 1 or more.
    pub count: u16,
}

impl MenuLinks {
    fn range(&self) -> std::ops::Range<u32> {
        u32::from(self.from)..u32::from(self.from) + u32::from(self.count)
    }
}

/// a mod menu type's crafting grid (`crafting`): `size`x`size` slots from
/// `grid` on, row by row, and the slot that shows what they craft
/// (`ResultSlot`). The block entity holds the grid; the result is the
/// menu's, never in the block entity.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuCrafting {
    /// the grid's first slot.
    pub grid: u16,
    /// 2 (the inventory's grid) or 3 (a crafting table's); 3 by default.
    #[serde(default = "MenuCrafting::default_size")]
    pub size: u16,
    /// the result slot, outside the grid and not one of `results`.
    pub result: u16,
}

impl MenuCrafting {
    fn default_size() -> u16 {
        3
    }
}

/// the most container or data slots a mod menu type has, as many as a mod
/// container (`native_block_entity_container`) may.
pub const MAX_MENU_SLOTS: u16 = 256;

/// A processing machine a mod adds (`data/<id>/horizon/machine/`): the recipes
/// its block entity runs, read from a Java mod's own recipe type by the port
/// pack (`horizon-port-pack`). A block entity no native mod claims ticks from it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    /// `<mod id>:<path>`, from the file's name.
    #[serde(skip)]
    pub id: String,
    /// The recipes it runs, in file order.
    pub recipes: Vec<MachineRecipe>,
}

impl Machine {
    fn check(&self) -> Result<(), String> {
        if self.recipes.is_empty() {
            return Err("a machine has no recipes".into());
        }
        for (i, recipe) in self.recipes.iter().enumerate() {
            recipe.check().map_err(|e| format!("recipe {i}: {e}"))?;
        }
        Ok(())
    }
}

/// One recipe a machine runs: what goes in, what comes out, after `time` ticks
/// and `energy` FE.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRecipe {
    /// Ingredient forms the game matches: an item id, `#tag`, or a list of item ids.
    pub inputs: Vec<serde_json::Value>,
    /// What it makes.
    pub outputs: Vec<MachineOutput>,
    /// Ticks of work, 1 or more.
    pub time: u32,
    /// FE the work takes, 0 for none.
    #[serde(default)]
    pub energy: u32,
}

impl MachineRecipe {
    fn check(&self) -> Result<(), String> {
        if self.inputs.is_empty() {
            return Err("no inputs".into());
        }
        for input in &self.inputs {
            check_machine_ingredient(input)?;
        }
        if self.outputs.is_empty() {
            return Err("no outputs".into());
        }
        for output in &self.outputs {
            if !namespaced_id(&output.id) {
                return Err(format!(
                    "output {:?} is not a namespaced item id",
                    output.id
                ));
            }
            if !(1..=99).contains(&output.count) {
                return Err(format!("{}: count is 1 to 99", output.id));
            }
            if let Some(chance) = output.chance
                && (!chance.is_finite() || !(0.0..=1.0).contains(&chance))
            {
                return Err(format!("{}: chance is 0 to 1", output.id));
            }
        }
        if self.time == 0 {
            return Err("time is 1 or more".into());
        }
        Ok(())
    }
}

/// One output of a machine recipe.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineOutput {
    /// Item id, in a mod's own namespace or vanilla's.
    pub id: String,
    /// 1 to 99.
    #[serde(default = "MachineOutput::one")]
    pub count: u32,
    /// 0 to 1: how often it is made; unset, every time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f32>,
}

impl MachineOutput {
    fn one() -> u32 {
        1
    }
}

/// An ingredient of a machine recipe: an item id, `#tag`, or a list of item ids.
fn check_machine_ingredient(v: &serde_json::Value) -> Result<(), String> {
    let item = |id: &str| !id.starts_with('#') && namespaced_id(id);
    match v {
        serde_json::Value::String(s) if s.starts_with('#') => {
            if namespaced_id(&s[1..]) {
                Ok(())
            } else {
                Err(format!("ingredient {v} is not a #tag of a namespaced item"))
            }
        }
        serde_json::Value::String(s) if namespaced_id(s) => Ok(()),
        serde_json::Value::Array(list)
            if !list.is_empty() && list.iter().all(|v| v.as_str().is_some_and(item)) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "ingredient {v} is not an item id, a #tag or a list of item ids"
        )),
    }
}

#[derive(Debug, Clone)]
enum Source {
    Dir(PathBuf),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(PathBuf),
    /// No files: content a native mod declares in code.
    Code,
}

/// A mod's content: its files and declarations.
#[derive(Debug)]
pub struct Content {
    source: Source,
    /// Every content file (`assets/...`, `data/...`), sorted.
    pub files: Vec<String>,
    pub blocks: Vec<Block>,
    /// Package-relative declaration file path (`data/<ns>/horizon/block/<path>.json`)
    /// for each file-declared block, keyed by block id. Code-declared blocks have none.
    pub block_files: BTreeMap<String, String>,
    pub items: Vec<Item>,
    /// The vanilla block each block file's `without_mod` names, by the mod block's id: what a
    /// world reads it as when the mod is not loaded.
    pub blocks_without_mod: BTreeMap<String, String>,
    /// [`Content::blocks_without_mod`] for item files, by the mod item's id.
    pub items_without_mod: BTreeMap<String, String>,
    pub effects: Vec<MobEffect>,
    /// Its potions, by id.
    pub potions: Vec<Potion>,
    /// Its creative inventory tabs, by id.
    pub creative_tabs: Vec<CreativeTab>,
    /// How its fluids look, by id.
    pub fluids: Vec<FluidLook>,
    /// What fluids make of what they touch, in file order.
    pub fluid_interactions: Vec<FluidInteraction>,
    pub entity_types: Vec<EntityType>,
    /// Block entity types declared by native code, not content files.
    pub block_entity_types: Vec<BlockEntityType>,
    pub menu_types: Vec<MenuType>,
    /// Processing machines its recipes run, by id.
    pub machines: Vec<Machine>,
    /// Entity-context shapes it gives vanilla blocks, from its files and its code.
    pub vanilla_shapes: Vec<VanillaBlockShapes>,
    /// The namespaces it owns: the mod id, then the manifest's `namespaces`.
    pub namespaces: Vec<String>,
}

/// Reads a mod's content files ([`Content::reader`]).
pub enum FileReader<'a> {
    Dir(&'a Path),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(Box<zip::ZipArchive<std::fs::File>>),
}
impl FileReader<'_> {
    /// One content file's bytes.
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, String> {
        check_path(name)?;
        let reader: Box<dyn Read + '_> = match self {
            Self::Dir(root) => {
                Box::new(std::fs::File::open(root.join(name)).map_err(|e| format!("{name}: {e}"))?)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(zip) => Box::new(zip.by_name(name).map_err(|e| format!("{name}: {e}"))?),
        };
        let mut out = Vec::new();
        reader
            .take(MAX_FILE + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("{name}: {e}"))?;
        if out.len() as u64 > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(out)
    }
    /// A content file's path on disk, checked as [`read`](Self::read) checks it (the name,
    /// the size), for a caller that copies it without reading it; `None` in an archive.
    pub fn path(&self, name: &str) -> Result<Option<std::path::PathBuf>, String> {
        check_path(name)?;
        let root = match self {
            Self::Dir(root) => root,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(_) => return Ok(None),
        };
        let path = root.join(name);
        let len = std::fs::metadata(&path)
            .map_err(|e| format!("{name}: {e}"))?
            .len();
        if len > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(Some(path))
    }
}

/// Why two content mods cannot be on together: a namespace both own (one's
/// id or listed namespace is the other's), which would mix their files.
/// `a` and `b` are (mod id, owned namespaces).
pub fn clash(a: (&str, &[String]), b: (&str, &[String])) -> Option<String> {
    let shared = a.1.iter().find(|ns| b.1.contains(ns))?;
    Some(format!(
        "mods {} and {} both use the namespace {shared}; turn one of them off",
        a.0, b.0
    ))
}

impl Content {
    /// The content of the mod at `path` (a `.hmod` or a mod folder).
    pub fn read(path: &Path, manifest: &Manifest) -> Result<Content, String> {
        Self::read_declaring(path, manifest, &[])
    }
    /// [`Content::read`] for a mod whose native code also declares items (`native_items`):
    /// a file's `crafting_remainder` may name one of those `declared` ids, which are not in the
    /// files.
    pub fn read_declaring(
        path: &Path,
        manifest: &Manifest,
        declared: &[String],
    ) -> Result<Content, String> {
        let (source, sized) = if path.is_dir() {
            (Source::Dir(path.to_owned()), folder_files(path)?)
        } else {
            #[cfg(target_arch = "wasm32")]
            return Err("archive I/O is unavailable on wasm32".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut zip = open_zip(path)?;
                let mut out = Vec::new();
                for i in 0..zip.len() {
                    let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
                    let name = entry.name().map_err(|e| e.to_string())?.into_owned();
                    // As `Package::read_zip`: the loader reads `\` as `/`, so no entry may
                    // name a path these checks would read differently.
                    let bare = name.strip_suffix('/').unwrap_or(&name);
                    if let Some(why) = crate::manifest::path_problem(bare) {
                        return Err(format!("invalid package path: {name:?}: {why}; rename it"));
                    }
                    if (name.starts_with("assets/") || name.starts_with("data/")) && !entry.is_dir()
                    {
                        out.push((name.to_owned(), entry.size()));
                    }
                }
                (Source::Zip(path.to_owned()), out)
            }
        };
        let mut files = Vec::with_capacity(sized.len());
        let mut total = 0u64;
        for (name, size) in sized {
            check_path(&name)?;
            if size > MAX_FILE {
                return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
            }
            total += size;
            files.push(name);
        }
        let max_files = max_files();
        if files.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
        if total > MAX_TOTAL {
            return Err(format!("content is over {} MiB", MAX_TOTAL >> 20));
        }
        files.sort();
        files.dedup();
        let mut content = Content {
            source,
            files,
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            blocks_without_mod: BTreeMap::new(),
            items_without_mod: BTreeMap::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            fluid_interactions: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: manifest.owned_namespaces().map(str::to_owned).collect(),
        };
        content.check(manifest, declared)?;
        Ok(content)
    }

    /// Content with no files, for native declarations in `namespace`
    /// ([`Content::declare`]).
    pub fn declared(namespace: &str) -> Content {
        Content {
            source: Source::Code,
            files: Vec::new(),
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            blocks_without_mod: BTreeMap::new(),
            items_without_mod: BTreeMap::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            fluid_interactions: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: vec![namespace.to_owned()],
        }
    }

    /// Adds the vanilla block shapes a mod's code declares (`vanilla_block_shapes`), checked
    /// as declaration files are. All or nothing: on an error nothing is added.
    pub fn declare_vanilla_shapes(&mut self, shapes: &[VanillaBlockShapes]) -> Result<(), String> {
        for shape in shapes {
            shape.check()?;
        }
        self.vanilla_shapes.extend_from_slice(shapes);
        Ok(())
    }

    /// Adds blocks and items a native mod declares in code (`native_blocks`,
    /// `native_items`), checked as declaration files are: ids in any of this
    /// mod's owned namespaces (its id and manifest `namespaces`) and declared once
    /// with what it already has, a vanilla template, a crafting remainder
    /// that is vanilla or this mod's. All or nothing: on an error nothing is
    /// added.
    pub fn declare(&mut self, blocks: &[Block], items: &[Item]) -> Result<(), String> {
        let mut ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let mut item_ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let in_own = |id: &str| {
            namespaced_id(id)
                && id
                    .split_once(':')
                    .is_some_and(|(ns, _)| self.namespaces.iter().any(|owned| owned == ns))
        };
        for block in blocks {
            let id = block.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "block {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_block(block).map_err(|e| format!("block {id}: {e}"))?;
            if !ids.insert(id) {
                return Err(format!("block {id} is declared twice"));
            }
            if block.item {
                item_ids.insert(id);
            }
        }
        let all: Vec<&Block> = self.blocks.iter().chain(blocks).collect();
        check_growing_plant_pairs(&all, &self.namespaces)?;
        check_wall_pairs(&all)?;
        for item in items {
            let id = item.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "item {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_item(item).map_err(|e| format!("item {id}: {e}"))?;
            if !item_ids.insert(id) {
                return Err(format!(
                    "item {id} is declared twice, or is also a block's item"
                ));
            }
        }
        for item in items {
            if let Some(rest) = &item.crafting_remainder
                && (rest == "minecraft:air"
                    || !vanilla_id(rest) && !item_ids.contains(rest.as_str()))
            {
                return Err(format!(
                    "item {}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's",
                    item.id
                ));
            }
        }
        self.blocks.extend_from_slice(blocks);
        self.items.extend_from_slice(items);
        Ok(())
    }

    /// Where the files are read from: the mod's folder or its `.hmod`.
    pub fn source(&self) -> &Path {
        match &self.source {
            Source::Dir(path) => path,
            #[cfg(not(target_arch = "wasm32"))]
            Source::Zip(path) => path,
            Source::Code => Path::new(""),
        }
    }

    /// No files: a mod with code only.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The refusal of a `side = "server"` or `side = "both_optional"` package whose files declare
    /// registry content (`data/<owned namespace>/horizon/`), naming the mod and the first such
    /// file: every client must have that content. Assets and data vanilla syncs itself (recipes,
    /// loot, tags) are allowed. None for a package of any other side.
    pub fn server_only_refusal(&self, manifest: &Manifest) -> Option<String> {
        let label = match manifest.side {
            crate::manifest::Side::Server => "server",
            crate::manifest::Side::BothOptional => "both_optional",
            _ => return None,
        };
        let name = self.files.iter().find(|name| {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (parts.next(), parts.next(), parts.next());
            top == Some("data")
                && rest.is_some_and(|rest| rest.starts_with("horizon/"))
                && manifest
                    .owned_namespaces()
                    .any(|owned| Some(owned) == namespace)
        })?;
        Some(format!(
            "{}: a side = \"{label}\" mod carries {name}, which every client must have; \
             declare side = \"both\"",
            manifest.id
        ))
    }

    /// Package-relative declaration file path for a file-declared block, if any.
    pub fn block_file(&self, id: &str) -> Option<&str> {
        self.block_files.get(id).map(String::as_str)
    }

    /// One content file's bytes.
    pub fn file(&self, name: &str) -> Result<Vec<u8>, String> {
        self.reader()?.read(name)
    }

    /// A reader of its content files. A packaged mod's archive is opened
    /// once for all of them (opening it reads its whole index).
    pub fn reader(&self) -> Result<FileReader<'_>, String> {
        reader_of(&self.source)
    }

    /// Where content may go, and the declarations.
    fn check(&mut self, manifest: &Manifest, declared: &[String]) -> Result<(), String> {
        let id = manifest.id.as_str();
        let mut blocks = Vec::new();
        let mut items = Vec::new();
        let mut effects = Vec::new();
        let mut potions = Vec::new();
        let mut tabs = Vec::new();
        let mut fluids = Vec::new();
        let mut fluid_interactions = Vec::new();
        let mut types = Vec::new();
        let mut menus = Vec::new();
        let mut machines = Vec::new();
        let mut vanilla_shapes = Vec::new();
        for name in &self.files {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            let owned = manifest.owned_namespaces().any(|owned| owned == namespace);
            check_namespace(name, manifest)?;
            let Some(decl) = (owned && top == "data")
                .then(|| rest.strip_prefix("horizon/"))
                .flatten()
            else {
                continue;
            };
            // A server or both_optional package's registry declaration refuses the whole package
            // by name (`server_only_refusal`), so it is not parsed: a malformed one must not turn
            // that refusal into a skipped content error.
            if matches!(
                manifest.side,
                crate::manifest::Side::Server | crate::manifest::Side::BothOptional
            ) {
                continue;
            }
            let parse = |kind: &str| -> Option<String> {
                let path = decl
                    .strip_prefix(kind)?
                    .strip_prefix('/')?
                    .strip_suffix(".json")?;
                Some(format!("{namespace}:{path}"))
            };
            if let Some(block) = parse("block") {
                blocks.push((block, name.clone()));
            } else if let Some(item) = parse("item") {
                items.push((item, name.clone()));
            } else if let Some(effect) = parse("mob_effect") {
                effects.push((effect, name.clone()));
            } else if let Some(potion) = parse("potion") {
                potions.push((potion, name.clone()));
            } else if let Some(tab) = parse("creative_tab") {
                tabs.push((tab, name.clone()));
            } else if let Some(fluid) = parse("fluid") {
                fluids.push((fluid, name.clone()));
            } else if parse("fluid_interaction").is_some() {
                fluid_interactions.push(name.clone());
            } else if let Some(kind) = parse("entity_type") {
                types.push((kind, name.clone()));
            } else if let Some(menu) = parse("menu") {
                menus.push((menu, name.clone()));
            } else if let Some(machine) = parse("machine") {
                machines.push((machine, name.clone()));
            } else if parse("vanilla_block_shapes").is_some() {
                vanilla_shapes.push(name.clone());
            } else {
                return Err(format!(
                    "{name}: data/{id}/horizon/ holds block/, item/, mob_effect/, potion/, creative_tab/, fluid/, fluid_interaction/, entity_type/, menu/, machine/ and vanilla_block_shapes/*.json only"
                ));
            }
        }
        // One reader for every declaration: opening a packaged mod reads its
        // whole index, so a reader per file made loading a big mod quadratic.
        let source = self.source.clone();
        let mut reader = reader_of(&source)?;
        for name in vanilla_shapes {
            let file: VanillaBlockShapes =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.vanilla_shapes.push(file);
        }
        for name in fluid_interactions {
            let rule: FluidInteraction =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            rule.check().map_err(|e| format!("{name}: {e}"))?;
            if let Some(e) = (self.fluid_interactions.iter()).find_map(|other| rule.clash(other)) {
                return Err(format!("{name}: {e}"));
            }
            self.fluid_interactions.push(rule);
        }
        let mut ids = BTreeSet::new();
        for (block, name) in blocks {
            let file: BlockFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file
                .connects_to
                .as_ref()
                .is_some_and(|t| !t.starts_with('#'))
            {
                return Err(format!(
                    "{name}: connects_to is a block tag, #namespace:path"
                ));
            }
            let block = Block {
                id: block,
                template: file.template,
                growing_plant: file.growing_plant,
                properties: file.properties,
                shapes: file.shapes,
                collision_shapes: file.collision_shapes,
                outline_context_shapes: file.outline_context_shapes,
                collision_context_shapes: file.collision_context_shapes,
                interaction_shapes: file.interaction_shapes,
                state_light: file.state_light,
                state_properties: file.state_properties,
                default_state: file.default_state,
                item: file.item,
                own_item_name: !file.use_block_description_prefix,
                open_sound: file.open_sound,
                close_sound: file.close_sound,
                block_item: file.block_item,
                pick_item: file.pick_item,
                components: file.components,
                menu: file.menu,
                connects_to: file
                    .connects_to
                    .map(|t| t.trim_start_matches('#').to_owned()),
                thickness: file.thickness,
                wood_type: file.wood_type,
                wall_block: file.wall_block,
                attachment_direction: file.attachment_direction,
                sign_text_color: file.sign_text_color,
                sign_text_glow: file.sign_text_glow,
                base_block: file.base_block,
                scaffolding_collision: file.scaffolding_collision,
                shapes_from_block_entity: file.shapes_from_block_entity,
                suspicious_stew_effects: file.suspicious_stew_effects,
            };
            check_block(&block).map_err(|e| format!("{name}: {e}"))?;
            if let Some(without) = file.without_mod {
                check_without_mod(&without).map_err(|e| format!("{name}: {e}"))?;
                self.blocks_without_mod.insert(block.id.clone(), without);
            }
            if block.item {
                ids.insert(block.id.clone());
            }
            self.block_files.insert(block.id.clone(), name);
            self.blocks.push(block);
        }
        check_growing_plant_pairs(&self.blocks.iter().collect::<Vec<_>>(), &self.namespaces)?;
        // After every block, so a wall form may be declared in a later file.
        check_wall_pairs(&self.blocks.iter().collect::<Vec<_>>())?;
        let mut remainders = Vec::new();
        for (item, name) in items {
            let file: ItemFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            let item = Item {
                id: item,
                template: file.template,
                max_stack_size: file.max_stack_size,
                rarity: file.rarity,
                components: file.components,
                crafting_remainder: file.crafting_remainder,
                block: file.block,
                arm_pose: file.arm_pose,
                shrink_after_ticks: file.shrink_after_ticks,
            };
            check_item(&item).map_err(|e| format!("{name}: {e}"))?;
            if let Some(without) = file.without_mod {
                check_without_mod(&without).map_err(|e| format!("{name}: {e}"))?;
                self.items_without_mod.insert(item.id.clone(), without);
            }
            if !ids.insert(item.id.clone()) {
                return Err(format!("{name}: {} is also a block's item", item.id));
            }
            if let Some(rest) = &item.crafting_remainder {
                remainders.push((name, rest.clone()));
            }
            self.items.push(item);
        }
        for (effect, name) in effects {
            let file: MobEffect =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.color > 0xFF_FFFF {
                return Err(format!("{name}: color is RGB, 0 to 16777215 (0xFFFFFF)"));
            }
            let mut seen_modifier_ids = BTreeSet::new();
            for m in &file.attribute_modifiers {
                if !namespaced_id(&m.attribute) {
                    return Err(format!(
                        "{name}: attribute_modifiers attribute {:?} must be a namespaced id",
                        m.attribute
                    ));
                }
                if !namespaced_id(&m.id) {
                    return Err(format!(
                        "{name}: attribute_modifiers id {:?} must be a namespaced id",
                        m.id
                    ));
                }
                if !m.amount.is_finite() {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} amount must be finite",
                        m.id
                    ));
                }
                if !ATTRIBUTE_MODIFIER_OPERATIONS.contains(&m.operation.as_str()) {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} unknown operation {:?} (expected one of add_value, add_multiplied_base, add_multiplied_total)",
                        m.id, m.operation
                    ));
                }
                if !seen_modifier_ids.insert(m.id.as_str()) {
                    return Err(format!(
                        "{name}: duplicate attribute_modifiers id {:?}",
                        m.id
                    ));
                }
            }
            self.effects.push(MobEffect { id: effect, ..file });
        }
        for (potion, name) in potions {
            let mut file: Potion =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            for e in &file.effects {
                if !namespaced_id(&e.id) {
                    return Err(format!(
                        "{name}: effects id {:?} must be a namespaced id",
                        e.id
                    ));
                }
                if e.duration < -1 {
                    return Err(format!(
                        "{name}: effects duration is in ticks, -1 for ever, not {}",
                        e.duration
                    ));
                }
            }
            if file.name.is_empty() {
                file.name = potion
                    .split_once(':')
                    .map_or(potion.as_str(), |(_, path)| path)
                    .to_owned();
            }
            self.potions.push(Potion { id: potion, ..file });
        }
        // After every item, so a remainder may be declared in a later file.
        for (name, rest) in remainders {
            if rest == "minecraft:air" {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is no remainder (leave it out)"
                ));
            }
            if !vanilla_id(&rest) && !ids.contains(&rest) && !declared.contains(&rest) {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's"
                ));
            }
        }
        for (tab, name) in tabs {
            let file: CreativeTabFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !namespaced_id(&tab) {
                return Err(format!(
                    "{name}: expected a valid creative tab id (namespace:path)"
                ));
            }
            let (icon, icon_components) =
                creative_tab_entry(&name, file.icon, CreativeTabSlot::Icon)?;
            let mut items = Vec::with_capacity(file.items.len());
            for (index, entry) in file.items.into_iter().enumerate() {
                let (id, components) =
                    creative_tab_entry(&name, entry, CreativeTabSlot::Item(index))?;
                items.push(CreativeTabItem { id, components });
            }
            for (field, anchor) in [("before", &file.before), ("after", &file.after)] {
                if let Some(anchor) = anchor
                    && (!namespaced_id(anchor) || anchor.starts_with("minecraft:"))
                {
                    return Err(format!(
                        "{name}: {field} must name a custom tab (namespace:path)"
                    ));
                }
            }
            self.creative_tabs.push(CreativeTab {
                id: tab,
                title: file.title,
                icon,
                icon_components,
                items,
                before: file.before,
                after: file.after,
            });
        }
        if self
            .creative_tabs
            .iter()
            .any(|t| t.before.is_some() || t.after.is_some())
        {
            let mut tabs: Vec<_> = self.creative_tabs.iter().collect();
            let ids: BTreeSet<_> = tabs.iter().map(|t| t.id.as_str()).collect();
            for tab in &tabs {
                for (field, anchor) in [("before", &tab.before), ("after", &tab.after)] {
                    if let Some(anchor) = anchor
                        && let Some((namespace, _)) = anchor.split_once(':')
                        && manifest.owned_namespaces().any(|owned| owned == namespace)
                        && !ids.contains(anchor.as_str())
                    {
                        return Err(format!(
                            "{}: {field} names undeclared creative tab {anchor:?}",
                            tab.id
                        ));
                    }
                }
            }
            sort_creative_tabs(&mut tabs)?;
        }
        let mut fluid_names = BTreeSet::new();
        let mut block_ids: BTreeSet<String> = self.blocks.iter().map(|b| b.id.clone()).collect();
        let mut item_ids: BTreeSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
        for (fluid, name) in fluids {
            let file: FluidFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.sprite.as_deref().is_some_and(|s| !namespaced_id(s)) {
                return Err(format!(
                    "{name}: sprite is an atlas sprite id (namespace:path)"
                ));
            }
            let light_level = file.light_level.unwrap_or(0);
            if light_level > 15 {
                return Err(format!("{name}: light_level is 0 to 15"));
            }
            let fluid_namespace = fluid.split_once(':').map(|(ns, _)| ns).unwrap_or("");
            if let Some(bucket_item) = &file.bucket_item {
                if !namespaced_id(bucket_item) {
                    return Err(format!(
                        "{name}: bucket_item is a namespaced identifier (namespace:path)"
                    ));
                }
                if file.world.as_ref().is_some_and(|w| w.bucket)
                    && bucket_item.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace)
                {
                    return Err(format!(
                        "{name}: bucket_item {bucket_item:?} must be in namespace {fluid_namespace:?} when world.bucket is true"
                    ));
                }
            }
            if let Some(world) = &file.world {
                world.check().map_err(|e| format!("{name}: world: {e}"))?;
                if let Some(flowing) = &world.flowing {
                    if flowing.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace) {
                        return Err(format!(
                            "{name}: world.flowing {flowing:?} must be in namespace {fluid_namespace:?}"
                        ));
                    }
                    if flowing == &fluid {
                        return Err(format!(
                            "{name}: world.flowing cannot be the fluid's own id {fluid:?}"
                        ));
                    }
                }
            }
            let look = FluidLook {
                id: fluid,
                sprite: file.sprite,
                tint: file.tint,
                bucket_item: file.bucket_item,
                light_level,
                world: file.world,
            };
            // Every registry name a fluid takes: its id, and its flowing form if it flows.
            if fluid_names.contains(&look.id)
                || (look.world.is_some() && fluid_names.contains(&look.flowing_id()))
            {
                return Err(format!("{name}: fluid name declared twice"));
            }
            if let Some(block) = look.world_block() {
                if !block_ids.insert(block.id.clone()) {
                    return Err(format!("{name}: block {} is declared twice", block.id));
                }
                self.blocks.push(block);
            }
            if let Some(item) = look.world_bucket() {
                if !item_ids.insert(item.id.clone()) {
                    return Err(format!("{name}: item {} is declared twice", item.id));
                }
                self.items.push(item);
            }
            fluid_names.insert(look.id.clone());
            if look.world.is_some() {
                fluid_names.insert(look.flowing_id());
            }
            self.fluids.push(look);
        }
        for (kind, name) in types {
            let file: EntityType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.sounds.validate(&kind)?;
            if !ENTITY_TEMPLATES.contains(&file.template.as_str()) {
                return Err(format!(
                    "{name}: template {:?} is not one of {ENTITY_TEMPLATES:?}",
                    file.template
                ));
            }
            file.validate_raid_waves(&name)?;
            if file.is_living() {
                // a mob is spawned, not thrown: nothing throws it, and its
                // attack is its `minecraft:attack_damage`.
                if file.item.is_some() || file.damage != 0.0 {
                    return Err(format!(
                        "{name}: a living type has no item or damage (its template is {})",
                        file.template
                    ));
                }
                for (attribute, value) in &file.attributes {
                    let id_like = attribute
                        .split_once(':')
                        .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty());
                    if !id_like {
                        return Err(format!(
                            "{name}: attribute {attribute:?} is an attribute id (namespace:path)"
                        ));
                    }
                    if !value.is_finite() {
                        return Err(format!("{name}: attribute {attribute} is a finite number"));
                    }
                }
                for pt in &file.passenger_attachments {
                    if !pt.iter().all(|f| f.is_finite()) {
                        return Err(format!("{name}: passenger attachments are finite numbers"));
                    }
                }
                file.validate_box(&name)?;
                file.validate_baby_and_experience(&name)?;
                self.entity_types.push(EntityType { id: kind, ..file });
                continue;
            }
            if !file.attributes.is_empty() {
                return Err(format!(
                    "{name}: only a living type has attributes (its template is {})",
                    file.template
                ));
            }
            file.validate_thrown_attachments_and_sounds(&name)?;
            let Some(item) = &file.item else {
                return Err(format!(
                    "{name}: a thrown type names the item that throws it"
                ));
            };
            // its own item, so no vanilla item loses its use to it.
            if !ids.contains(item) {
                return Err(format!(
                    "{name}: item {item:?} is not one of this mod's items"
                ));
            }
            if self
                .entity_types
                .iter()
                .any(|t| t.item.as_ref() == Some(item))
            {
                return Err(format!(
                    "{name}: item {item:?} already throws another entity type"
                ));
            }
            if !(file.damage.is_finite() && file.damage >= 0.0) {
                return Err(format!("{name}: damage is 0 or more"));
            }
            self.entity_types.push(EntityType { id: kind, ..file });
        }
        for (menu, name) in menus {
            let file: MenuType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !(1..=MAX_MENU_SLOTS).contains(&file.slots) || file.data_slots > MAX_MENU_SLOTS {
                return Err(format!(
                    "{name}: slots is 1 to {MAX_MENU_SLOTS}, data_slots 0 to {MAX_MENU_SLOTS}"
                ));
            }
            let mut seen = BTreeSet::new();
            for &r in &file.results {
                if r >= file.slots {
                    return Err(format!(
                        "{name}: result {r} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen.insert(r) {
                    return Err(format!("{name}: result {r} is listed twice"));
                }
            }
            let mut seen_inputs = BTreeSet::new();
            for &i in &file.inputs {
                if i >= file.slots {
                    return Err(format!(
                        "{name}: input {i} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen_inputs.insert(i) {
                    return Err(format!("{name}: input {i} is listed twice"));
                }
                if seen.contains(&i) {
                    return Err(format!("{name}: input {i} is also a result"));
                }
            }
            if let Some(c) = file.crafting {
                let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                if !matches!(c.size, 2 | 3) {
                    return Err(format!("{name}: crafting size is 2 or 3"));
                }
                if end > u32::from(file.slots) || c.result >= file.slots {
                    return Err(format!(
                        "{name}: the crafting grid and result are slots below {}",
                        file.slots
                    ));
                }
                if (u32::from(c.grid)..end).contains(&u32::from(c.result)) {
                    return Err(format!("{name}: the crafting result is in its grid"));
                }
                if file
                    .results
                    .iter()
                    .any(|&r| r == c.result || (u32::from(c.grid)..end).contains(&u32::from(r)))
                {
                    return Err(format!(
                        "{name}: results lists a crafting slot (the result is take-only already)"
                    ));
                }
                if file
                    .inputs
                    .iter()
                    .any(|&i| i == c.result || (u32::from(c.grid)..end).contains(&u32::from(i)))
                {
                    return Err(format!("{name}: inputs lists a crafting slot"));
                }
            }
            if let Some(l) = file.links {
                let linked = l.range();
                if l.count == 0 || linked.end > u32::from(file.slots) {
                    return Err(format!(
                        "{name}: links are 1 or more slots below {}",
                        file.slots
                    ));
                }
                if file.results.iter().any(|&r| linked.contains(&u32::from(r))) {
                    return Err(format!("{name}: results lists a linked slot"));
                }
                if let Some(c) = file.crafting {
                    let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                    if linked.contains(&u32::from(c.result))
                        || (u32::from(c.grid)..end).any(|s| linked.contains(&s))
                    {
                        return Err(format!("{name}: links overlap the crafting slots"));
                    }
                }
            }
            self.menu_types.push(MenuType { id: menu, ..file });
        }
        for (machine, name) in machines {
            let file: Machine =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.machines.push(Machine {
                id: machine,
                ..file
            });
        }
        // After every menu, so a block may name one declared in a later file.
        let menu_ids: BTreeSet<&str> = self.menu_types.iter().map(|m| m.id.as_str()).collect();
        for block in &self.blocks {
            if let Some(menu) = &block.menu
                && !menu_ids.contains(menu.as_str())
            {
                return Err(format!(
                    "{}: menu {menu:?} is not one of this mod's menu/ declarations",
                    block.id
                ));
            }
        }
        Ok(())
    }
}

/// Namespaced component types, removals as `{}`, and none of `fields`,
/// which the file sets with its own keys.
fn check_components(
    components: &BTreeMap<String, serde_json::Value>,
    fields: &[&str],
) -> Result<(), String> {
    for (key, value) in components {
        let (removed, kind) = match key.strip_prefix('!') {
            Some(kind) => (true, kind),
            None => (false, key.as_str()),
        };
        if !namespaced_id(kind) {
            return Err(format!("component {key:?} must be namespaced and valid"));
        }
        if let Some(own) = kind
            .strip_prefix("minecraft:")
            .filter(|k| fields.contains(k))
        {
            return Err(format!("component {key:?}: set {own} instead"));
        }
        if removed && !value.as_object().is_some_and(|o| o.is_empty()) {
            return Err(format!("component {key:?}: a removal's value is {{}}"));
        }
    }
    Ok(())
}

/// A `without_mod` field names a vanilla block or item: the only ones there are without the mod.
fn check_without_mod(id: &str) -> Result<(), String> {
    if vanilla_id(id) {
        return Ok(());
    }
    Err(format!(
        "without_mod {id:?} is not a vanilla id (minecraft:...)"
    ))
}

/// An item's fields, as a file or code gives them.
fn check_item(item: &Item) -> Result<(), String> {
    if !vanilla_id(&item.template) {
        return Err(format!(
            "template {:?} is not a vanilla item (minecraft:...)",
            item.template
        ));
    }
    if item.block.as_ref().is_some_and(|id| !namespaced_id(id)) {
        return Err("block must be a namespaced block id".into());
    }
    if item.max_stack_size.is_some_and(|n| !(1..=99).contains(&n)) {
        return Err("max_stack_size is 1 to 99".into());
    }
    if let Some(block) = &item.block
        && (!namespaced_id(block)
            || block.split_once(':').map(|(ns, _)| ns) != item.id.split_once(':').map(|(ns, _)| ns)
                && !vanilla_id(block))
    {
        return Err("block is a vanilla block or a block in this item's namespace".into());
    }
    // Carry emits the action on an inert template. Inheriting a consumable
    // or adding another use component would give the item two finish paths.
    if item.shrink_after_ticks.is_some()
        && (item.template != "minecraft:stick"
            || item.block.is_some()
            || !item.components.is_empty())
    {
        return Err(
            "shrink_after_ticks requires minecraft:stick without a block or component patch".into(),
        );
    }
    check_components(&item.components, &["max_stack_size", "rarity"])
}

/// A block's fields, as a file or code gives them (`connects_to` without
/// its `#`).
fn check_block(file: &Block) -> Result<(), String> {
    if !vanilla_id(&file.template) {
        return Err(format!(
            "template {:?} is not a vanilla block (minecraft:...)",
            file.template
        ));
    }
    for shapes in file
        .shapes
        .iter()
        .chain(file.collision_shapes.iter())
        .chain(file.outline_context_shapes.values())
        .chain(file.collision_context_shapes.values())
        .chain(file.interaction_shapes.iter())
    {
        shapes.check()?;
    }
    if let Some(light) = &file.state_light {
        light.check()?;
    }
    for (name, property) in &file.state_properties {
        if !state_name(name) {
            return Err(format!(
                "state property {name:?} is lower case letters, digits and underscores"
            ));
        }
        if name == "waterlogged" && !matches!(property, StateProperty::Boolean) {
            return Err("state property \"waterlogged\" must be boolean".into());
        }
        let values = property.values();
        if values.is_empty() {
            return Err(format!("state property {name:?} needs a value"));
        }
        let mut seen = BTreeSet::new();
        for value in values {
            if !state_name(value) {
                return Err(format!(
                    "state property {name:?}: value {value:?} is lower case letters, digits and underscores"
                ));
            }
            if !seen.insert(value) {
                return Err(format!("state property {name:?}: value {value:?} repeats"));
            }
        }
    }
    for key in file.default_state.keys() {
        if !state_name(key) {
            return Err(format!(
                "default_state key {key:?} is lower case letters, digits and underscores"
            ));
        }
    }
    let p = &file.properties;
    if let Some(RandomTicks::States { property, values }) = &p.random_ticks {
        let declared = file
            .state_properties
            .get(property)
            .map(StateProperty::values);
        if declared.is_none_or(|all| {
            values.is_empty() || values.iter().any(|v| !all.contains(&v.as_str()))
        }) {
            return Err(format!(
                "random_ticks needs values of the block's own state property {property:?} (state_properties)"
            ));
        }
    }
    let finite = |v: Option<f32>| v.is_none_or(f32::is_finite);
    if !finite(p.hardness) || !finite(p.explosion_resistance) || !finite(p.friction) {
        return Err("hardness, explosion_resistance and friction are numbers".into());
    }
    if p.hardness.is_some_and(|h| h < 0.0 && h != -1.0) {
        return Err("hardness is 0 or more, or -1 (unbreakable)".into());
    }
    if p.explosion_resistance.is_some_and(|r| r < 0.0) {
        return Err("explosion_resistance is 0 or more".into());
    }
    if p.friction.is_some_and(|f| !(0.0..=2.0).contains(&f)) {
        return Err("friction is 0 to 2".into());
    }
    if p.light.is_some_and(|l| l > 15) {
        return Err("light is 0 to 15".into());
    }
    if p.map_color.is_some_and(|c| c > 61) {
        return Err("map_color is a MapColor id, 0 to 61".into());
    }
    if p.sounds.as_deref().is_some_and(|s| !vanilla_id(s)) {
        return Err("sounds names a vanilla block (minecraft:...)".into());
    }
    if !file.item && !file.components.is_empty() {
        return Err("item is false, so the block has no item to take components".into());
    }
    if !file.item && file.own_item_name {
        return Err("item is false, so the block has no item to name".into());
    }
    check_components(&file.components, &[])?;
    // A block file has no `max_stack_size` / `rarity` keys, so those two take the same checks here.
    if let Some(n) = file.components.get("minecraft:max_stack_size")
        && !n.as_u64().is_some_and(|n| (1..=99).contains(&n))
    {
        return Err("component \"minecraft:max_stack_size\" is an integer 1 to 99".into());
    }
    if let Some(r) = file.components.get("minecraft:rarity")
        && serde_json::from_value::<Rarity>(r.clone()).is_err()
    {
        return Err("component \"minecraft:rarity\" is common, uncommon, rare or epic".into());
    }
    if let Some(tag) = &file.connects_to {
        if file.template != "minecraft:chorus_plant" {
            return Err("connects_to needs template minecraft:chorus_plant (a PipeBlock)".into());
        }
        let id = tag.as_str();
        let valid = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c))
        };
        if !id
            .split_once(':')
            .is_some_and(|(ns, path)| valid(ns) && valid(path))
        {
            return Err("connects_to is a block tag, #namespace:path".into());
        }
    }
    match file.thickness {
        Some(_) if file.connects_to.is_none() => {
            return Err("thickness is a connecting block's (connects_to)".into());
        }
        Some(t) if !(2.0..=14.0).contains(&t) => return Err("thickness is 2 to 14 pixels".into()),
        Some(_) if file.shapes.is_some() => {
            return Err("thickness sets the shapes, so a block has one or the other".into());
        }
        _ => {}
    }
    if let Some(base) = &file.base_block {
        if file.template != "minecraft:farmland" {
            return Err("base_block needs template minecraft:farmland".into());
        }
        if !namespaced_id(base) {
            return Err("base_block is a block id, namespace:path".into());
        }
    }
    if let Some(family) = &file.growing_plant {
        if file.id != family.head {
            return Err("growing_plant must be declared on its head block".into());
        }
        if !namespaced_id(&family.head) || !namespaced_id(&family.body) {
            return Err("growing_plant head and body are namespaced block ids".into());
        }
        if family.head == family.body {
            return Err("growing_plant head and body must be different blocks".into());
        }
        if growing_plant_body_template(&file.template).is_none() {
            return Err("growing_plant needs a vanilla growing-plant head template".into());
        }
    }
    // Every vanilla `SignBlock`'s id ends in `_sign`, and no other block's does.
    let sign = file.template.ends_with("_sign");
    if let Some(wood) = &file.wood_type {
        if !sign {
            return Err("wood_type needs a vanilla sign template".into());
        }
        let (namespace, path) = wood.split_once(':').unwrap_or(("minecraft", wood));
        if !namespaced_id(&format!("{namespace}:{path}"))
            || check_path(&format!("assets/{namespace}/{path}")).is_err()
        {
            return Err("wood_type is a name, or namespace:path, in lower case".into());
        }
    }
    if let Some(color) = &file.sign_text_color {
        if !sign {
            return Err("sign_text_color needs a vanilla sign template".into());
        }
        if !DYE_COLORS.contains(&color.as_str()) {
            return Err("sign_text_color is a DyeColor name, such as white or light_blue".into());
        }
    }
    if file.sign_text_glow.is_some() && !sign {
        return Err("sign_text_glow needs a vanilla sign template".into());
    }
    for effect in &file.suspicious_stew_effects {
        if effect.duration <= 0 {
            return Err(format!(
                "suspicious_stew_effects duration for {:?} must be positive",
                effect.id
            ));
        }
        let qualified = if effect.id.contains(':') {
            std::borrow::Cow::Borrowed(effect.id.as_str())
        } else {
            std::borrow::Cow::Owned(format!("minecraft:{}", effect.id))
        };
        if !namespaced_id(&qualified) {
            return Err(format!(
                "suspicious_stew_effects id {:?} is a mob effect id, namespace:path",
                effect.id
            ));
        }
    }
    for (key, sound) in [
        ("open_sound", &file.open_sound),
        ("close_sound", &file.close_sound),
    ] {
        let Some(sound) = sound else { continue };
        if !file.template.ends_with("_fence_gate") {
            return Err(format!(
                "{key} needs a fence gate template (minecraft:*_fence_gate), not {}",
                file.template
            ));
        }
        if !namespaced_id(sound) {
            return Err(format!(
                "{key} {sound:?} is a sound event id, namespace:path"
            ));
        }
    }
    if let Some(item) = &file.block_item {
        if item == "none" {
            return Err("block_item is an item id; a block with no item is \"item\": false".into());
        }
        if file.item {
            return Err(
                "block_item is the item this block yields instead of its own, and item is true"
                    .into(),
            );
        }
        if !namespaced_id(item) {
            return Err("block_item is an item id, namespace:path".into());
        }
    }
    if let Some(item) = &file.pick_item
        && !namespaced_id(item)
    {
        return Err("pick_item is an item id, namespace:path".into());
    }
    if let Some(wall) = &file.wall_block {
        if sign && file.template.contains("_wall_") {
            return Err("wall_block needs a standing or ceiling sign, not a wall sign".into());
        }
        if !file.item {
            return Err("wall_block is where the item places the block, and item is false".into());
        }
        if !namespaced_id(wall) {
            return Err("wall_block is a block id, namespace:path".into());
        }
    }
    if let Some(direction) = file.attachment_direction.as_deref() {
        if file.wall_block.is_none() || !matches!(direction, "down" | "up") {
            return Err(
                "attachment_direction needs wall_block and must be \"down\" or \"up\"".into(),
            );
        }
        if sign && (direction == "up") != file.template.ends_with("_hanging_sign") {
            return Err("attachment_direction must match the sign template".into());
        }
    }
    Ok(())
}

fn growing_plant_body_template(head_template: &str) -> Option<&'static str> {
    match head_template {
        "minecraft:kelp" => Some("minecraft:kelp_plant"),
        "minecraft:cave_vines" => Some("minecraft:cave_vines_plant"),
        "minecraft:twisting_vines" => Some("minecraft:twisting_vines_plant"),
        "minecraft:weeping_vines" => Some("minecraft:weeping_vines_plant"),
        _ => None,
    }
}

fn check_growing_plant_pairs(blocks: &[&Block], namespaces: &[String]) -> Result<(), String> {
    let mut body_owners = BTreeMap::new();
    for head in blocks {
        let Some(family) = &head.growing_plant else {
            continue;
        };
        let body_is_owned = family
            .body
            .split_once(':')
            .is_some_and(|(namespace, _)| namespaces.iter().any(|owned| owned == namespace));
        if !body_is_owned {
            return Err(format!(
                "{}: growing_plant body {} must be one of this mod's blocks",
                head.id, family.body
            ));
        }
        if let Some(previous_head) = body_owners.insert(family.body.as_str(), head.id.as_str()) {
            return Err(format!(
                "{}: growing_plant body {} is already assigned to {previous_head}",
                head.id, family.body
            ));
        }
        let body = blocks
            .iter()
            .find(|block| block.id == family.body)
            .ok_or_else(|| {
                format!(
                    "{}: growing_plant body {} is not declared",
                    head.id, family.body
                )
            })?;
        let expected_template = growing_plant_body_template(&head.template)
            .expect("check_block validates growing_plant head templates");
        if body.template != expected_template {
            return Err(format!(
                "{}: growing_plant body {} must use template {expected_template}",
                head.id, family.body
            ));
        }
        if body.item || body.block_item.is_some() || body.pick_item.is_some() {
            return Err(format!(
                "{}: growing_plant body {} has no item, so it sets \"item\": false and no block_item or pick_item",
                head.id, family.body
            ));
        }
    }
    Ok(())
}

/// A wall form is owned by exactly one block item in the same mod. A wall form
/// cannot itself be a primary form, so chains and cycles are invalid.
fn check_wall_pairs(blocks: &[&Block]) -> Result<(), String> {
    // First block of each id, as `iter().find` would return it.
    let mut by_id: BTreeMap<&str, &Block> = BTreeMap::new();
    for block in blocks {
        by_id.entry(block.id.as_str()).or_insert(*block);
    }
    let mut paired = BTreeMap::new();
    for primary in blocks {
        let Some(wall) = &primary.wall_block else {
            continue;
        };
        let id = &primary.id;
        if id == wall {
            return Err(format!("{id}: wall_block must be a distinct block"));
        }
        let Some(block) = by_id.get(wall.as_str()).copied() else {
            return Err(format!(
                "{id}: wall_block {wall} is not one of this mod's blocks"
            ));
        };
        let form = if primary.template.ends_with("_hanging_sign") {
            Some("_wall_hanging_sign")
        } else {
            primary.template.ends_with("_sign").then_some("_wall_sign")
        };
        if let Some(form) = form
            && !block.template.ends_with(form)
        {
            return Err(format!(
                "{id}: wall_block {wall} needs a template ending in {form}"
            ));
        }
        if block.wall_block.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} cannot itself declare wall_block"
            ));
        }
        if block.block_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so it declares no block_item"
            ));
        }
        if block.pick_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} picks the primary block's item, so it declares no pick_item"
            ));
        }
        if block.item {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so its own \"item\" is false"
            ));
        }
        fn text(b: &Block) -> (&str, bool) {
            (
                b.sign_text_color.as_deref().unwrap_or("black"),
                b.sign_text_glow.unwrap_or(false),
            )
        }
        if form.is_some() && text(primary) != text(block) {
            return Err(format!(
                "{id}: wall_block {wall} declares a different sign_text_color or sign_text_glow"
            ));
        }
        if let Some(other) = paired.insert(wall, id) {
            return Err(format!(
                "{id}: wall_block {wall} is already paired with {other}"
            ));
        }
    }
    Ok(())
}

fn reader_of(source: &Source) -> Result<FileReader<'_>, String> {
    Ok(match source {
        Source::Dir(root) => FileReader::Dir(root),
        #[cfg(not(target_arch = "wasm32"))]
        Source::Zip(path) => FileReader::Zip(Box::new(open_zip(path)?)),
        Source::Code => FileReader::Dir(Path::new("")),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| e.to_string())
}

/// Files under `dir`, relative to `root` with `/` separators. Symbolic links
/// are not followed: a mod folder holds its own files.
pub(crate) fn folder_files(root: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut out = Vec::new();
    let max_files = max_files();
    for top in ["assets", "data"] {
        walk(root, &root.join(top), &mut out, max_files)?;
    }
    Ok(out)
}

fn walk(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, u64)>,
    max_files: usize,
) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in read {
        let path = entry.map_err(|e| e.to_string())?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            walk(root, &path, out, max_files)?;
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let parts: Option<Vec<&str>> = rel.iter().map(|p| p.to_str()).collect();
            let name = parts.ok_or_else(|| format!("{} is not UTF-8", rel.display()))?;
            out.push((name.join("/"), meta.len()));
        } else {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                path.display()
            ));
        }
        if out.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Package;

    /// `without_mod` names the vanilla block or item read in place of the mod's when the mod is
    /// not loaded (horizon-rust/horizon#30612); anything else there is refused.
    #[test]
    fn without_mod_names_a_vanilla_block_and_item() {
        let content = |block: &str, item: &str| {
            let block = format!(r#"{{"template":"minecraft:barrel","without_mod":"{block}"}}"#);
            let item = format!(r#"{{"template":"minecraft:stick","without_mod":"{item}"}}"#);
            let files: &[(&str, &[u8])] = &[
                ("data/ruby/horizon/block/barrel.json", block.as_bytes()),
                ("data/ruby/horizon/item/rod.json", item.as_bytes()),
            ];
            hmod("without-mod", MANIFEST_TEXT, files)
        };
        let ok = content("minecraft:barrel", "minecraft:stick").unwrap();
        assert_eq!(ok.blocks_without_mod["ruby:barrel"], "minecraft:barrel");
        assert_eq!(ok.items_without_mod["ruby:rod"], "minecraft:stick");
        for (block, item) in [
            ("ruby:barrel", "minecraft:stick"),
            ("minecraft:barrel", "stick"),
        ] {
            let error = content(block, item).unwrap_err();
            assert!(error.contains("without_mod"), "{error}");
        }
    }

    #[test]
    fn plain_content_files_over_the_size_limit_are_refused() {
        let dir = scratch("plain-size-limit");
        let name = "assets/ruby/textures/block/huge.png";
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        let mut reader = FileReader::Dir(&dir);
        let error = reader.path(name).unwrap_err();
        assert!(error.contains("is over"), "{error}");
        let error = reader.read(name).unwrap_err();
        assert!(error.contains("is over"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    pub(super) const MANIFEST_TEXT: &str = r#"
id = "ruby"
name = "Ruby"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
    const BLOCK: &[u8] = br#"{"template": "minecraft:iron_block",
        "properties": {"hardness": 4.0, "light": 3, "sounds": "minecraft:amethyst_block"}}"#;
    const ITEM: &[u8] = br#"{"template": "minecraft:diamond", "rarity": "uncommon"}"#;

    fn scratch(name: &str) -> PathBuf {
        // Tests run together and may repeat a name, so each call gets its own folder.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "horizon-content-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn shape_tables_validate_tuples_defaults_and_collision() {
        let content = hmod("shape-tuples", MANIFEST_TEXT, &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","shapes":{"properties":["facing","count"],"values":{"north,2":[[0,0,0,1,0.5,1]]},"default":[[0,0,0,1,1,1]]},"collision_shapes":{"default":[]}}"#,
        )]).unwrap();
        let block = &content.blocks[0];
        assert_eq!(
            block.shapes.as_ref().unwrap().properties,
            ["facing", "count"]
        );
        assert_eq!(
            block.collision_shapes.as_ref().unwrap().default,
            Some(vec![])
        );
        for value in [
            r#"{"property":"axis","properties":["axis"],"default":[]}"#,
            r#"{"properties":["axis","axis"],"default":[]}"#,
            r#"{"properties":["Axis"],"default":[]}"#,
            r#"{"properties":["axis","count"],"values":{"x":[]}}"#,
            r#"{"properties":["axis"],"values":{"":[]}}"#,
            r#"{"values":{"x":[]},"default":[]}"#,
            r#"{"default":[[1,0,0,0,1,1]]}"#,
        ] {
            let shapes: BlockShapes = serde_json::from_str(value).unwrap();
            assert!(shapes.check().is_err(), "{value}");
            let declaration =
                format!(r#"{{"template":"minecraft:stone","collision_shapes":{value}}}"#);
            assert!(
                hmod(
                    "bad-collision",
                    MANIFEST_TEXT,
                    &[("data/ruby/horizon/block/a.json", declaration.as_bytes(),)]
                )
                .is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn vanilla_block_shapes_files_name_minecraft_blocks_and_valid_shapes() {
        let read = |text: &str| {
            hmod(
                "vanilla-shapes",
                MANIFEST_TEXT,
                &[(
                    "data/ruby/horizon/vanilla_block_shapes/fences.json",
                    text.as_bytes(),
                )],
            )
        };
        let content = read(
            r#"{"blocks":["minecraft:oak_fence","minecraft:stone_wall"],
                "collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1]},
                  "item":{"default":[[0,0,0,1,0.5,1]]}}}"#,
        )
        .unwrap();
        let [shapes] = content.vanilla_shapes.as_slice() else {
            panic!("{:?}", content.vanilla_shapes)
        };
        assert_eq!(
            shapes.blocks,
            ["minecraft:oak_fence", "minecraft:stone_wall"]
        );
        assert_eq!(
            shapes.collision_context_shapes[&ShapeEntityKind::Player],
            VanillaShape::Clip([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
        );
        assert!(matches!(
            shapes.collision_context_shapes[&ShapeEntityKind::Item],
            VanillaShape::Table(_)
        ));
        for (text, refusal) in [
            (
                r#"{"blocks":["ruby:post"],"collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1]}}}"#,
                "is not a minecraft: block id",
            ),
            (
                r#"{"blocks":["minecraft:oak_fence"],"collision_context_shapes":{"player":{"clip":[0,1,0,1,0,1]}}}"#,
                "ordered bounds",
            ),
            (
                r#"{"blocks":["minecraft:oak_fence"]}"#,
                "no outline or collision",
            ),
            (
                r#"{"blocks":["minecraft:oak_fence"],"collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1],"default":[]}}}"#,
                "unknown field",
            ),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(refusal), "{text}: {error}");
        }
    }

    #[test]
    fn content_package_accepts_legacy_single_property_shapes() {
        let content = hmod(
            "legacy-shapes",
            MANIFEST_TEXT,
            &[(
                "data/ruby/horizon/block/pipe.json",
                br#"{"template":"minecraft:iron_chain","shapes":{"property":"axis","values":{"x":[[0,0.375,0.375,1,0.625,0.625]]}},"collision_shapes":{"property":"axis","values":{"x":[]}}}"#,
            )],
        )
        .unwrap();
        let block = &content.blocks[0];
        let shapes = block.shapes.as_ref().unwrap();
        assert_eq!(shapes.property_names(), ["axis"]);
        assert_eq!(shapes.values["x"], [[0.0, 0.375, 0.375, 1.0, 0.625, 0.625]]);
        let collision = block.collision_shapes.as_ref().unwrap();
        assert_eq!(collision.property_names(), ["axis"]);
        assert!(collision.values["x"].is_empty());
    }

    /// A mod of more than 65,536 small files loads.
    #[test]
    fn a_mod_may_hold_more_than_65536_files() {
        let names: Vec<String> = (0..70_000)
            .map(|i| format!("assets/ruby/textures/block/t{i}.png"))
            .collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
        let content = hmod("many-files", MANIFEST_TEXT, &files).unwrap();
        assert_eq!(content.files.len(), 70_000);
    }

    pub(super) fn hmod(
        name: &str,
        manifest: &str,
        files: &[(&str, &[u8])],
    ) -> Result<Content, String> {
        let dir = scratch(name);
        let path = dir.join("m.hmod");
        std::fs::write(&path, Package::write_files(manifest, files)?).unwrap();
        let package = Package::read(&path);
        let content = package.and_then(|p| Content::read(&path, &p.manifest));
        std::fs::remove_dir_all(&dir).unwrap();
        content
    }

    #[test]
    fn state_light_checks_ranges_selectors_and_native_declarations() {
        let load = |name: &str, table: &str| {
            let declaration = format!(
                r#"{{"template":"minecraft:stone","properties":{{"light":3}},"state_light":{table}}}"#
            );
            hmod(
                name,
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/lamp.json", declaration.as_bytes())],
            )
        };
        let content = load(
            "state-light-valid",
            r#"{"properties":["facing","lit"],"values":{"north,true":15},"default":0}"#,
        )
        .unwrap();
        assert_eq!(content.blocks[0].properties.light, Some(3));
        let table = content.blocks[0].state_light.as_ref().unwrap();
        assert_eq!(table.default, Some(0));
        assert_eq!(table.values["north,true"], 15);
        for (i, table) in [
            r#"{"default":-1}"#,
            r#"{"default":16}"#,
            r#"{"default":256}"#,
            r#"{"default":2.5}"#,
            r#"{"default":true}"#,
            r#"{"default":"15"}"#,
            r#"{"properties":["axis","axis"],"default":0}"#,
            r#"{"property":"axis","properties":["axis"],"default":0}"#,
            r#"{"properties":["axis","lit"],"values":{"x":15},"default":0}"#,
            r#"{"values":{"x":15},"default":0}"#,
            r#"{}"#,
        ]
        .iter()
        .enumerate()
        {
            assert!(
                load(&format!("state-light-invalid-{i}"), table).is_err(),
                "{table}"
            );
        }
        let mut declared = Content::declared("ruby");
        let mut lamp = content.blocks[0].clone();
        lamp.state_light.as_mut().unwrap().default = Some(16);
        assert!(declared.declare(&[lamp], &[]).is_err());
        assert!(declared.blocks.is_empty());
    }

    #[test]
    fn place_block_checks_files_and_native_declarations() {
        for (i, target) in ["ruby:frame", "minecraft:stone"].iter().enumerate() {
            let text = format!(r#"{{"template":"minecraft:stick","block":"{target}"}}"#);
            let content = hmod(
                &format!("place-block-{i}"),
                MANIFEST_TEXT,
                &[("data/ruby/horizon/item/empty_frame.json", text.as_bytes())],
            )
            .unwrap();
            assert_eq!(content.items[0].block.as_deref(), Some(*target));
        }
        for (i, target) in ["stone", "other:frame", "ruby:Bad", "ruby:"]
            .iter()
            .enumerate()
        {
            let text = format!(r#"{{"template":"minecraft:stick","block":"{target}"}}"#);
            assert!(
                hmod(
                    &format!("bad-place-block-{i}"),
                    MANIFEST_TEXT,
                    &[("data/ruby/horizon/item/empty_frame.json", text.as_bytes())]
                )
                .is_err()
            );
            let mut content = Content::declared("ruby");
            assert!(
                content
                    .declare(
                        &[],
                        &[Item {
                            id: "ruby:empty_frame".into(),
                            template: "minecraft:stick".into(),
                            block: Some((*target).into()),
                            ..Default::default()
                        }]
                    )
                    .is_err()
            );
            assert!(content.items.is_empty());
        }
    }

    #[test]
    fn blocks_and_items_declared_in_code_pass_the_files_checks() {
        let block = |id: &str| Block {
            id: id.into(),
            template: "minecraft:iron_block".into(),
            item: true,
            ..Block::default()
        };
        let item = |id: &str| Item {
            id: id.into(),
            template: "minecraft:diamond".into(),
            ..Item::default()
        };
        let mut content = Content::declared("ruby");
        assert!(content.is_empty());
        let wrench = Item {
            crafting_remainder: Some("ruby:gear".into()),
            ..item("ruby:wrench")
        };
        content
            .declare(&[block("ruby:gear"), block("ruby:casing")], &[wrench])
            .unwrap();
        assert_eq!(content.blocks.len(), 2);
        assert_eq!(content.items[0].id, "ruby:wrench");
        // Each refusal adds nothing.
        let refused = |blocks: &[Block], items: &[Item]| {
            let mut c = Content::declared("ruby");
            c.declare(&[block("ruby:gear")], &[]).unwrap();
            let e = c.declare(blocks, items).unwrap_err();
            assert_eq!((c.blocks.len(), c.items.len()), (1, 0), "{e}");
            e
        };
        for error in [
            refused(&[block("emerald:gear")], &[]),
            refused(&[block("minecraft:gear")], &[]),
            refused(&[], &[item("ruby")]),
        ] {
            assert!(
                error.contains("owned namespaces") && error.contains("ruby"),
                "{error}"
            );
        }
        assert!(refused(&[block("ruby:gear")], &[]).contains("declared twice"));
        assert!(refused(&[], &[item("ruby:gear")]).contains("block's item"));
        let modded = Block {
            template: "ruby:other".into(),
            ..block("ruby:casing")
        };
        assert!(refused(&[modded], &[]).contains("not a vanilla block"));
        let dim = Block {
            properties: BlockProperties {
                light: Some(16),
                ..BlockProperties::default()
            },
            ..block("ruby:lamp")
        };
        assert!(refused(&[dim], &[]).contains("light is 0 to 15"));
        let stack = Item {
            max_stack_size: Some(100),
            ..item("ruby:ingot")
        };
        assert!(refused(&[], &[stack]).contains("max_stack_size"));
        let rest = Item {
            crafting_remainder: Some("emerald:dust".into()),
            ..item("ruby:dust")
        };
        assert!(refused(&[block("ruby:pipe")], &[rest]).contains("crafting_remainder"));
        // A cable's tag comes bare from code.
        let cable = Block {
            template: "minecraft:chorus_plant".into(),
            connects_to: Some("ruby:cables".into()),
            ..block("ruby:cable")
        };
        content.declare(&[cable], &[]).unwrap();
    }

    #[test]
    fn a_connecting_block_file_names_its_tag_with_a_hash() {
        let cable = br#"{"template": "minecraft:chorus_plant", "connects_to": "ruby:cables"}"#;
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/cable.json", cable)];
        let e = hmod("bare-tag", MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains("#namespace:path"), "{e}");
    }

    #[test]
    fn content_only_mod_round_trips() {
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/block/ruby_block.json", BLOCK),
            ("data/ruby/horizon/item/ruby.json", ITEM),
            ("data/ruby/recipe/ruby_block.json", b"{}"),
            ("data/minecraft/tags/block/mineable/pickaxe.json", b"{}"),
            ("data/c/tags/item/gems/ruby.json", b"{}"),
            ("assets/ruby/textures/block/ruby_block.png", b"png"),
            ("assets/minecraft/atlases/blocks.json", b"{}"),
            ("assets/minecraft/items/apple.json", b"{}"),
        ];
        let content = hmod("ok", MANIFEST_TEXT, files).unwrap();
        assert_eq!(content.files.len(), 8);
        assert_eq!(
            content.blocks,
            [Block {
                id: "ruby:ruby_block".into(),
                template: "minecraft:iron_block".into(),
                menu: None,
                growing_plant: None,
                shapes: None,
                collision_shapes: None,
                outline_context_shapes: BTreeMap::new(),
                collision_context_shapes: BTreeMap::new(),
                interaction_shapes: None,
                state_light: None,
                state_properties: BTreeMap::new(),
                default_state: BTreeMap::new(),
                properties: BlockProperties {
                    hardness: Some(4.0),
                    light: Some(3),
                    sounds: Some("minecraft:amethyst_block".into()),
                    ..BlockProperties::default()
                },
                item: true,
                own_item_name: false,
                open_sound: None,
                close_sound: None,
                block_item: None,
                pick_item: None,
                components: BTreeMap::new(),
                connects_to: None,
                thickness: None,
                wood_type: None,
                wall_block: None,
                attachment_direction: None,
                sign_text_color: None,
                sign_text_glow: None,
                base_block: None,
                scaffolding_collision: false,
                shapes_from_block_entity: false,
                suspicious_stew_effects: Vec::new(),
            }]
        );
        assert_eq!(content.items[0].id, "ruby:ruby");
        assert_eq!(content.items[0].rarity, Some(Rarity::Uncommon));
        assert!(content.items[0].components.is_empty());
        assert_eq!(content.items[0].crafting_remainder, None);
    }

    #[test]
    fn items_name_the_block_they_place() {
        let file = "data/ruby/horizon/item/seeds.json";
        let content = hmod(
            "seeds",
            MANIFEST_TEXT,
            &[(
                file,
                br#"{"template":"minecraft:wheat_seeds","block":"ruby:crop"}"#,
            )],
        )
        .unwrap();
        assert_eq!(content.items[0].block.as_deref(), Some("ruby:crop"));
        let error = hmod(
            "bad-block",
            MANIFEST_TEXT,
            &[(
                file,
                br#"{"template":"minecraft:wheat_seeds","block":"crop"}"#,
            )],
        )
        .unwrap_err();
        assert!(
            error.contains("block must be a namespaced block id"),
            "{error}"
        );
    }

    #[test]
    fn items_name_their_crafting_remainder() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/item/a_stew.json",
                br#"{"template": "minecraft:mushroom_stew", "crafting_remainder": "minecraft:bowl"}"#,
            ),
            (
                "data/ruby/horizon/item/b_flask.json",
                br#"{"template": "minecraft:potion", "crafting_remainder": "ruby:c_flask"}"#,
            ),
            ("data/ruby/horizon/item/c_flask.json", ITEM),
        ];
        let content = hmod("remainder", MANIFEST_TEXT, files).unwrap();
        let rests: Vec<_> = content
            .items
            .iter()
            .map(|i| i.crafting_remainder.as_deref())
            .collect();
        assert_eq!(rests, [Some("minecraft:bowl"), Some("ruby:c_flask"), None]);
    }

    #[test]
    fn timed_shrink_has_one_use_path() {
        let item = |text: &str| {
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", text.as_bytes())];
            hmod("timed-shrink", MANIFEST_TEXT, files)
        };
        let plain = item(r#"{"template":"minecraft:stick","shrink_after_ticks":20}"#).unwrap();
        assert_eq!(plain.items[0].shrink_after_ticks.unwrap().get(), 20);
        for bad in [
            r#"{"template":"minecraft:apple","shrink_after_ticks":20}"#,
            r#"{"template":"minecraft:stick","shrink_after_ticks":20,"components":{"minecraft:consumable":{}}}"#,
            r#"{"template":"minecraft:stick","shrink_after_ticks":0}"#,
        ] {
            assert!(item(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn items_name_an_arm_pose() {
        let item = |pose: &str| {
            let text = format!(r#"{{"template": "minecraft:stick", "arm_pose": "{pose}"}}"#);
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", text.as_bytes())];
            hmod("arm-pose", MANIFEST_TEXT, files)
        };
        assert_eq!(
            item("toot_horn").unwrap().items[0].arm_pose,
            Some(ArmPose::TootHorn)
        );
        let refused = item("bow").unwrap_err();
        assert!(
            refused.contains("a.json") && refused.contains("bow"),
            "{refused}"
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", ITEM)];
        let plain = hmod("arm-pose", MANIFEST_TEXT, files).unwrap();
        assert_eq!(plain.items[0].arm_pose, None);
    }

    #[test]
    fn a_file_item_may_leave_a_code_declared_item_as_its_remainder() {
        // `native_items` declares ruby:wrench in code; a file item names it as its remainder.
        let files: &[(&str, &[u8])] = &[(
            "data/ruby/horizon/item/tool.json",
            br#"{"template": "minecraft:iron_pickaxe", "crafting_remainder": "ruby:wrench"}"#,
        )];
        let read = |declared: &[String]| {
            let dir = scratch("declared-remainder");
            let path = dir.join("m.hmod");
            std::fs::write(&path, Package::write_files(MANIFEST_TEXT, files).unwrap()).unwrap();
            let package = Package::read(&path).unwrap();
            let content = Content::read_declaring(&path, &package.manifest, declared);
            std::fs::remove_dir_all(&dir).unwrap();
            content
        };
        assert!(read(&[]).is_err(), "a remainder nobody declares is refused");
        let content = read(&["ruby:wrench".to_owned()]).expect("the code-declared item is known");
        assert_eq!(
            content.items[0].crafting_remainder.as_deref(),
            Some("ruby:wrench")
        );
    }

    #[test]
    fn items_patch_their_template_components() {
        let sword = br#"{"template": "minecraft:iron_sword", "components": {
            "minecraft:max_damage": 900,
            "minecraft:attribute_modifiers": [{"type": "minecraft:attack_damage",
                "id": "minecraft:base_attack_damage", "amount": 7.0,
                "operation": "add_value", "slot": "mainhand"}],
            "!minecraft:repairable": {}}}"#;
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/ruby_sword.json", sword)];
        let content = hmod("components", MANIFEST_TEXT, files).unwrap();
        let components = &content.items[0].components;
        assert_eq!(
            components.keys().collect::<Vec<_>>(),
            [
                "!minecraft:repairable",
                "minecraft:attribute_modifiers",
                "minecraft:max_damage"
            ]
        );
        assert_eq!(components["minecraft:max_damage"], 900);
    }

    #[test]
    fn potions_take_a_name_and_effects() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/potion/haste.json",
                br#"{"effects": [{"id": "minecraft:haste", "duration": 3600}]}"#,
            ),
            (
                "data/ruby/horizon/potion/long_haste.json",
                br#"{"name": "haste", "effects": [{"id": "minecraft:haste", "duration": -1, "amplifier": 1}]}"#,
            ),
        ];
        let content = hmod("potions", MANIFEST_TEXT, files).unwrap();
        let potions: Vec<_> = content
            .potions
            .iter()
            .map(|p| {
                let e = &p.effects[0];
                (p.id.as_str(), p.name.as_str(), e.duration, e.amplifier)
            })
            .collect();
        assert_eq!(
            potions,
            [
                ("ruby:haste", "haste", 3600, 0),
                ("ruby:long_haste", "haste", -1, 1),
            ]
        );
        for (case, file, why) in [
            (
                "potion-effect-id",
                r#"{"effects": [{"id": "haste", "duration": 1}]}"#,
                "must be a namespaced id",
            ),
            (
                "potion-duration",
                r#"{"effects": [{"id": "minecraft:haste", "duration": -2}]}"#,
                "-1 for ever",
            ),
            ("potion-key", r#"{"colour": 1}"#, "unknown field"),
        ] {
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/potion/a.json", file.as_bytes())];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn mob_effects_take_a_category_a_colour_and_a_sort_order() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/mob_effect/glow.json",
                br#"{"category": "beneficial", "color": 16711680, "sort_order": -3}"#,
            ),
            (
                "data/ruby/horizon/mob_effect/curse/dark.json",
                br#"{"category": "harmful", "color": 0}"#,
            ),
        ];
        let content = hmod("effects", MANIFEST_TEXT, files).unwrap();
        let effects: Vec<_> = content
            .effects
            .iter()
            .map(|e| (e.id.as_str(), e.category, e.color, e.sort_order))
            .collect();
        assert_eq!(
            effects,
            [
                ("ruby:curse/dark", EffectCategory::Harmful, 0, None),
                ("ruby:glow", EffectCategory::Beneficial, 0xFF0000, Some(-3)),
            ]
        );
        for (case, file, why) in [
            (
                "effect-colour",
                r#"{"category": "neutral", "color": 16777216}"#,
                "color is RGB",
            ),
            (
                "effect-category",
                r#"{"category": "good", "color": 1}"#,
                "unknown variant",
            ),
            (
                "effect-key",
                r#"{"category": "neutral", "color": 1, "id": "x"}"#,
                "unknown field",
            ),
            (
                "effect-missing",
                r#"{"category": "neutral"}"#,
                "missing field",
            ),
            (
                "effect-bad-op",
                r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "multiply"}]}"#,
                "unknown operation",
            ),
            (
                "effect-dup-mod-id",
                r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "add_multiplied_total"}, {"attribute": "minecraft:attack_damage", "id": "ruby:slow", "amount": -1.0, "operation": "add_value"}]}"#,
                "duplicate attribute_modifiers id",
            ),
            (
                "effect-bad-attr-id",
                r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "add_value"}]}"#,
                "must be a namespaced id",
            ),
            (
                "effect-bad-mod-id",
                r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "slow", "amount": -0.2, "operation": "add_value"}]}"#,
                "must be a namespaced id",
            ),
        ] {
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/mob_effect/a.json", file.as_bytes())];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn mob_effects_parse_attribute_modifiers() {
        let files: &[(&str, &[u8])] = &[(
            "data/ruby/horizon/mob_effect/bind.json",
            br#"{
                "category": "harmful",
                "color": 3355443,
                "attribute_modifiers": [
                    {
                        "attribute": "minecraft:movement_speed",
                        "id": "ruby:effect.bind_speed",
                        "amount": -0.3,
                        "operation": "add_multiplied_total"
                    },
                    {
                        "attribute": "minecraft:attack_damage",
                        "id": "ruby:effect.bind_damage",
                        "amount": -2.0,
                        "operation": "add_value"
                    }
                ]
            }"#,
        )];
        let content = hmod("effect-modifiers", MANIFEST_TEXT, files).unwrap();
        assert_eq!(content.effects.len(), 1);
        assert_eq!(
            content.effects[0].attribute_modifiers,
            vec![
                EffectAttributeModifier {
                    attribute: "minecraft:movement_speed".into(),
                    id: "ruby:effect.bind_speed".into(),
                    amount: -0.3,
                    operation: "add_multiplied_total".into(),
                },
                EffectAttributeModifier {
                    attribute: "minecraft:attack_damage".into(),
                    id: "ruby:effect.bind_damage".into(),
                    amount: -2.0,
                    operation: "add_value".into(),
                },
            ]
        );
    }

    #[test]
    fn a_block_names_the_menu_it_opens_and_only_one_of_its_own() {
        let chest = br#"{"template": "minecraft:chest", "menu": "ruby:press"}"#;
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/block/press.json", chest),
            ("data/ruby/horizon/menu/press.json", br#"{"slots": 27}"#),
        ];
        let content = hmod("block-menu", MANIFEST_TEXT, files).unwrap();
        assert_eq!(content.blocks[0].menu.as_deref(), Some("ruby:press"));

        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/press.json", chest)];
        let e = hmod("block-menu-undeclared", MANIFEST_TEXT, files).unwrap_err();
        assert!(
            e.contains("menu \"ruby:press\" is not one of this mod's menu/ declarations"),
            "{e}"
        );
    }

    #[test]
    fn menu_types_take_slots_data_slots_and_results() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/menu/press.json",
                br#"{"slots": 9, "data_slots": 2, "results": [7, 8], "inputs": [0, 1]}"#,
            ),
            ("data/ruby/horizon/menu/bag.json", br#"{"slots": 4}"#),
            (
                "data/ruby/horizon/menu/station.json",
                br#"{"slots": 16, "results": [11], "inputs": [10, 12], "crafting": {"grid": 1, "result": 0}, "links": {"from": 12, "count": 4}}"#,
            ),
        ];
        let content = hmod("menus", MANIFEST_TEXT, files).unwrap();
        let menus: Vec<_> = content
            .menu_types
            .iter()
            .map(|m| {
                (
                    m.id.as_str(),
                    m.slots,
                    m.data_slots,
                    m.results.clone(),
                    m.inputs.clone(),
                )
            })
            .collect();
        assert_eq!(
            menus,
            [
                ("ruby:bag", 4, 0, vec![], vec![]),
                ("ruby:press", 9, 2, vec![7, 8], vec![0, 1]),
                ("ruby:station", 16, 0, vec![11], vec![10, 12])
            ]
        );
        let links: Vec<_> = content.menu_types.iter().map(|m| m.links).collect();
        assert_eq!(
            links,
            [None, None, Some(super::MenuLinks { from: 12, count: 4 })]
        );
        let crafting: Vec<_> = content.menu_types.iter().map(|m| m.crafting).collect();
        assert_eq!(
            crafting,
            [
                None,
                None,
                Some(super::MenuCrafting {
                    grid: 1,
                    size: 3,
                    result: 0
                })
            ]
        );
        assert!(content.menu_types.iter().all(|m| !m.player_equipment));
        let equip_files: &[(&str, &[u8])] = &[(
            "data/ruby/horizon/menu/charger.json",
            br#"{"slots": 2, "player_equipment": true}"#,
        )];
        let equip_content = hmod("menu-equipment", MANIFEST_TEXT, equip_files).unwrap();
        assert_eq!(equip_content.menu_types.len(), 1);
        assert!(equip_content.menu_types[0].player_equipment);
        for (case, file, why) in [
            ("menu-empty", r#"{"slots": 0}"#, "slots is 1 to 256"),
            ("menu-large", r#"{"slots": 257}"#, "slots is 1 to 256"),
            (
                "menu-data",
                r#"{"slots": 1, "data_slots": 257}"#,
                "data_slots 0 to 256",
            ),
            (
                "menu-result",
                r#"{"slots": 3, "results": [3]}"#,
                "result 3 is past the last slot, 2",
            ),
            (
                "menu-twice",
                r#"{"slots": 3, "results": [1, 1]}"#,
                "result 1 is listed twice",
            ),
            (
                "menu-input-past",
                r#"{"slots": 3, "inputs": [3]}"#,
                "input 3 is past the last slot, 2",
            ),
            (
                "menu-input-twice",
                r#"{"slots": 3, "inputs": [1, 1]}"#,
                "input 1 is listed twice",
            ),
            (
                "menu-input-result",
                r#"{"slots": 3, "results": [2], "inputs": [2]}"#,
                "input 2 is also a result",
            ),
            (
                "craft-inputs-grid",
                r#"{"slots": 10, "inputs": [2], "crafting": {"grid": 0, "result": 9}}"#,
                "inputs lists a crafting slot",
            ),
            (
                "craft-inputs-result",
                r#"{"slots": 10, "inputs": [9], "crafting": {"grid": 0, "result": 9}}"#,
                "inputs lists a crafting slot",
            ),
            ("menu-key", r#"{"slots": 3, "rows": 1}"#, "unknown field"),
            (
                "craft-size",
                r#"{"slots": 20, "crafting": {"grid": 0, "size": 4, "result": 19}}"#,
                "crafting size is 2 or 3",
            ),
            (
                "craft-past",
                r#"{"slots": 9, "crafting": {"grid": 1, "result": 0}}"#,
                "grid and result are slots below 9",
            ),
            (
                "craft-result-past",
                r#"{"slots": 9, "crafting": {"grid": 0, "size": 2, "result": 9}}"#,
                "grid and result are slots below 9",
            ),
            (
                "craft-overlap",
                r#"{"slots": 10, "crafting": {"grid": 0, "result": 4}}"#,
                "the crafting result is in its grid",
            ),
            (
                "craft-results",
                r#"{"slots": 10, "results": [2], "crafting": {"grid": 0, "result": 9}}"#,
                "results lists a crafting slot",
            ),
            (
                "craft-key",
                r#"{"slots": 10, "crafting": {"grid": 0, "result": 9, "width": 3}}"#,
                "unknown field",
            ),
            (
                "links-past",
                r#"{"slots": 10, "links": {"from": 8, "count": 3}}"#,
                "links are 1 or more slots below 10",
            ),
            (
                "links-empty",
                r#"{"slots": 10, "links": {"from": 2, "count": 0}}"#,
                "links are 1 or more slots below 10",
            ),
            (
                "links-results",
                r#"{"slots": 10, "results": [5], "links": {"from": 4, "count": 2}}"#,
                "results lists a linked slot",
            ),
            (
                "links-grid",
                r#"{"slots": 20, "crafting": {"grid": 1, "result": 0}, "links": {"from": 9, "count": 4}}"#,
                "links overlap the crafting slots",
            ),
            (
                "links-key",
                r#"{"slots": 10, "links": {"from": 2, "count": 2, "rows": 1}}"#,
                "unknown field",
            ),
            ("menu-missing", r#"{"data_slots": 1}"#, "missing field"),
        ] {
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/menu/a.json", file.as_bytes())];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn machine_recipes_are_read_and_checked() {
        let files: &[(&str, &[u8])] = &[(
            "data/ruby/horizon/machine/crushing.json",
            br##"{"recipes": [
                {"inputs": ["minecraft:iron_ore", "#c:raw_materials"],
                 "outputs": [{"id": "ruby:gem", "count": 2}, {"id": "minecraft:gravel", "chance": 0.25}],
                 "time": 200, "energy": 400}
            ]}"##,
        )];
        let content = hmod("machines", MANIFEST_TEXT, files).unwrap();
        let machine = &content.machines[0];
        assert_eq!(machine.id, "ruby:crushing");
        let recipe = &machine.recipes[0];
        assert_eq!(
            recipe.inputs,
            [
                serde_json::json!("minecraft:iron_ore"),
                serde_json::json!("#c:raw_materials")
            ]
        );
        assert_eq!(
            recipe.outputs,
            [
                MachineOutput {
                    id: "ruby:gem".into(),
                    count: 2,
                    chance: None
                },
                MachineOutput {
                    id: "minecraft:gravel".into(),
                    count: 1,
                    chance: Some(0.25)
                }
            ]
        );
        assert_eq!((recipe.time, recipe.energy), (200, 400));
        for (case, text, why) in [
            ("machine-empty", r#"{"recipes": []}"#, "no recipes"),
            (
                "machine-input",
                r#"{"recipes": [{"inputs": [1], "outputs": [{"id": "ruby:gem"}], "time": 1}]}"#,
                "ingredient",
            ),
            (
                "machine-output",
                r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "Gem"}], "time": 1}]}"#,
                "namespaced",
            ),
            (
                "machine-count",
                r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem", "count": 0}], "time": 1}]}"#,
                "count is 1 to 99",
            ),
            (
                "machine-chance",
                r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem", "chance": 2.0}], "time": 1}]}"#,
                "chance is 0 to 1",
            ),
            (
                "machine-time",
                r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem"}], "time": 0}]}"#,
                "time is 1 or more",
            ),
            (
                "machine-field",
                r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem"}], "time": 1, "slots": 2}]}"#,
                "unknown field",
            ),
        ] {
            let name = format!("data/ruby/horizon/machine/{case}.json");
            let files: &[(&str, &[u8])] = &[(name.as_str(), text.as_bytes())];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn entity_types_copy_a_throwable_and_name_its_item() {
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/item/gem.json", ITEM),
            (
                "data/ruby/horizon/entity_type/bolt.json",
                br#"{"template": "minecraft:snowball", "item": "ruby:gem", "damage": 2.5}"#,
            ),
            ("data/ruby/horizon/item/dust.json", ITEM),
            (
                "data/ruby/horizon/entity_type/puff.json",
                br#"{"template": "minecraft:snowball", "item": "ruby:dust"}"#,
            ),
        ];
        let content = hmod("types", MANIFEST_TEXT, files).unwrap();
        let types: Vec<_> = content
            .entity_types
            .iter()
            .map(|t| (t.id.as_str(), t.item.as_deref(), t.damage))
            .collect();
        assert_eq!(
            types,
            [
                ("ruby:bolt", Some("ruby:gem"), 2.5),
                ("ruby:puff", Some("ruby:dust"), 0.0)
            ]
        );
        let snowball = |rest: &str| format!(r#"{{"template": "minecraft:snowball"{rest}}}"#);
        for (case, file, why) in [
            (
                "type-template",
                r#"{"template": "minecraft:egg", "item": "ruby:gem"}"#.to_owned(),
                "is not one of",
            ),
            (
                "type-vanilla-item",
                snowball(r#", "item": "minecraft:stick""#),
                "is not one of this mod's items",
            ),
            (
                "type-unknown-item",
                snowball(r#", "item": "ruby:none""#),
                "is not one of this mod's items",
            ),
            (
                "type-damage",
                snowball(r#", "item": "ruby:gem", "damage": -1"#),
                "damage is 0 or more",
            ),
            (
                "type-key",
                snowball(r#", "item": "ruby:gem", "size": 1"#),
                "unknown field",
            ),
            (
                "type-no-item",
                snowball(""),
                "names the item that throws it",
            ),
            (
                "type-thrown-attributes",
                snowball(r#", "item": "ruby:gem", "attributes": {"minecraft:max_health": 4}"#),
                "only a living type has attributes",
            ),
            (
                "type-thrown-passenger-attachments",
                snowball(r#", "item": "ruby:gem", "passenger_attachments": [0.5]"#),
                "only a living type has passenger attachments",
            ),
        ] {
            let files: &[(&str, &[u8])] = &[
                ("data/ruby/horizon/item/gem.json", ITEM),
                ("data/ruby/horizon/entity_type/a.json", file.as_bytes()),
            ];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
        let shared = snowball(r#", "item": "ruby:gem""#);
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/item/gem.json", ITEM),
            ("data/ruby/horizon/entity_type/a.json", shared.as_bytes()),
            ("data/ruby/horizon/entity_type/b.json", shared.as_bytes()),
        ];
        let e = hmod("type-shared", MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains("already throws another entity type"), "{e}");
    }

    #[test]
    fn living_entity_types_copy_a_mob_with_their_own_attributes() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/entity_type/ghoul.json",
                br#"{"template": "minecraft:zombie",
                     "attributes": {"minecraft:max_health": 40, "minecraft:movement_speed": 0.3}}"#,
            ),
            (
                "data/ruby/horizon/entity_type/archer.json",
                br#"{"template": "minecraft:skeleton",
                     "attributes": {"minecraft:max_health": 30}}"#,
            ),
            (
                "data/ruby/horizon/entity_type/kelpie.json",
                br#"{"template": "minecraft:drowned",
                     "attributes": {"minecraft:max_health": 26}}"#,
            ),
            (
                "data/ruby/horizon/entity_type/settler.json",
                br#"{"template": "minecraft:villager"}"#,
            ),
            (
                "data/ruby/horizon/entity_type/merchant.json",
                br#"{"template": "minecraft:wandering_trader"}"#,
            ),
            // The tameable ones (arismoko/horizon#4031).
            (
                "data/ruby/horizon/entity_type/hound.json",
                br#"{"template": "minecraft:wolf", "attributes": {"minecraft:max_health": 20}}"#,
            ),
            (
                "data/ruby/horizon/entity_type/macaw.json",
                br#"{"template": "minecraft:parrot"}"#,
            ),
            (
                "data/ruby/horizon/entity_type/tabby.json",
                br#"{"template": "minecraft:cat"}"#,
            ),
        ];
        let content = hmod("living", MANIFEST_TEXT, files).unwrap();
        let types: Vec<_> = content
            .entity_types
            .iter()
            .map(|t| {
                let attributes: Vec<_> =
                    t.attributes.iter().map(|(a, v)| (a.as_str(), *v)).collect();
                (
                    t.id.as_str(),
                    t.template.as_str(),
                    t.is_living(),
                    attributes,
                )
            })
            .collect();
        assert_eq!(
            types,
            [
                (
                    "ruby:archer",
                    "minecraft:skeleton",
                    true,
                    vec![("minecraft:max_health", 30.0)]
                ),
                (
                    "ruby:ghoul",
                    "minecraft:zombie",
                    true,
                    vec![
                        ("minecraft:max_health", 40.0),
                        ("minecraft:movement_speed", 0.3)
                    ]
                ),
                (
                    "ruby:hound",
                    "minecraft:wolf",
                    true,
                    vec![("minecraft:max_health", 20.0)]
                ),
                (
                    "ruby:kelpie",
                    "minecraft:drowned",
                    true,
                    vec![("minecraft:max_health", 26.0)]
                ),
                ("ruby:macaw", "minecraft:parrot", true, vec![]),
                ("ruby:merchant", "minecraft:wandering_trader", true, vec![]),
                ("ruby:settler", "minecraft:villager", true, vec![]),
                ("ruby:tabby", "minecraft:cat", true, vec![]),
            ]
        );
        let zombie = |rest: &str| format!(r#"{{"template": "minecraft:zombie"{rest}}}"#);
        for (case, file, why) in [
            (
                "living-item",
                zombie(r#", "item": "ruby:gem""#),
                "a living type has no item or damage",
            ),
            (
                "living-damage",
                zombie(r#", "damage": 2"#),
                "a living type has no item or damage",
            ),
            (
                "living-attribute-id",
                zombie(r#", "attributes": {"max_health": 40}"#),
                "is an attribute id",
            ),
            (
                "living-attribute-value",
                zombie(r#", "attributes": {"minecraft:max_health": "40"}"#),
                "invalid type",
            ),
        ] {
            let files: &[(&str, &[u8])] = &[
                ("data/ruby/horizon/item/gem.json", ITEM),
                ("data/ruby/horizon/entity_type/a.json", file.as_bytes()),
            ];
            let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn living_entity_types_load_passenger_attachments() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/entity_type/bird.json",
                br#"{"template": "minecraft:zombie", "passenger_attachments": [0.0, 0.7, -0.1]}"#,
            ),
            (
                "data/ruby/horizon/entity_type/raft.json",
                br#"{"template": "minecraft:villager", "passenger_attachments": [[0.0, 0.5, 0.3], [0.0, 0.5, -0.3]]}"#,
            ),
            (
                "data/ruby/horizon/entity_type/tall.json",
                br#"{"template": "minecraft:wandering_trader", "passenger_attachments": 1.25}"#,
            ),
        ];
        let content = hmod("passengers", MANIFEST_TEXT, files).unwrap();
        assert_eq!(
            content.entity_types[0].passenger_attachments,
            vec![[0.0, 0.7, -0.1]]
        );
        assert_eq!(
            content.entity_types[1].passenger_attachments,
            vec![[0.0, 0.5, 0.3], [0.0, 0.5, -0.3]]
        );
        assert_eq!(
            content.entity_types[2].passenger_attachments,
            vec![[0.0, 1.25, 0.0]]
        );
    }

    #[test]
    fn a_block_may_occlude_nothing() {
        let block = |occludes: &str| {
            let text = format!(
                r#"{{"template": "minecraft:barrel", "properties": {{"occludes": {occludes}}}}}"#
            );
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/block/panel.json", text.as_bytes())];
            hmod("occludes", MANIFEST_TEXT, files)
        };
        let occludes = |c: Result<Content, String>| c.unwrap().blocks[0].properties.occludes;
        assert_eq!(occludes(block("false")), Some(false));
        assert_eq!(occludes(block("true")), Some(true));
        assert!(block(r#""no""#).is_err());
    }

    #[test]
    fn blocks_choose_their_render_shape() {
        let block = |shape: &str| {
            let text = format!(
                r#"{{"template": "minecraft:stone", "properties": {{"render_shape": {shape}}}}}"#
            );
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/gear.json", text.as_bytes())];
            hmod("render-shape", MANIFEST_TEXT, files)
        };
        let shape = |c: Result<Content, String>| c.unwrap().blocks[0].properties.render_shape;
        assert_eq!(shape(block(r#""MODEL""#)), Some(RenderShape::Model));
        assert_eq!(
            shape(block(r#""ENTITYBLOCK_ANIMATED""#)),
            Some(RenderShape::EntityblockAnimated)
        );
        assert_eq!(shape(block(r#""INVISIBLE""#)), Some(RenderShape::Invisible));
        // Only vanilla's constants, as written there.
        for bad in [r#""animated""#, r#""model""#, "1"] {
            assert!(block(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn blocks_choose_vanilla_push_reactions() {
        for name in ["PUSH_PULL", "PUSH", "POPPED", "IMMOVEABLE", "IGNORE_ENTITY"] {
            let text = format!(
                r#"{{"template":"minecraft:stone","properties":{{"push_reaction":"{name}"}}}}"#
            );
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/gear.json", text.as_bytes())];
            let content = hmod("push-reaction", MANIFEST_TEXT, files).unwrap();
            assert_eq!(
                content.blocks[0].properties.push_reaction.unwrap().name(),
                name
            );
        }
    }

    #[test]
    fn blocks_choose_vanilla_instruments_and_property_flags() {
        for expected in NoteInstrument::ALL {
            let name = expected.name();
            let text = format!(
                r#"{{"template":"minecraft:stone","properties":{{"instrument":"{name}","ignited_by_lava":true,"replaceable":true,"skip_same_block_faces":true,"redstone_conductor":false}}}}"#
            );
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/tone.json", text.as_bytes())];
            let content = hmod("instrument", MANIFEST_TEXT, files).unwrap();
            let props = &content.blocks[0].properties;
            assert_eq!(props.instrument, Some(expected));
            assert_eq!(props.instrument.unwrap().name(), name);
            assert_eq!(props.ignited_by_lava, Some(true));
            assert_eq!(props.replaceable, Some(true));
            assert_eq!(props.skip_same_block_faces, Some(true));
            assert_eq!(props.redstone_conductor, Some(false));
        }
    }

    #[test]
    fn blocks_pick_the_states_that_tick_randomly() {
        let own = r#""state_properties": {"grown": {"type": "boolean"}}"#;
        let block = |ticks: &str| {
            let text = format!(
                r#"{{"template": "minecraft:dirt", {own}, "properties": {{"random_ticks": {ticks}}}}}"#
            );
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/crop.json", text.as_bytes())];
            hmod("random-ticks", MANIFEST_TEXT, files)
        };
        let ticks =
            |c: Result<Content, String>| c.unwrap().blocks[0].properties.random_ticks.clone();
        let state = |v: &str| [("grown".to_owned(), v.to_owned())];
        // Every state, whatever the template does; `false` stops a template that ticks.
        let all = ticks(block("true")).unwrap();
        assert!(all.applies(&state("true")) && all.applies(&[]));
        assert!(!ticks(block("false")).unwrap().applies(&state("false")));
        // Chosen states: a crop that stops ticking once it is grown.
        let chosen = ticks(block(r#"{"property": "grown", "values": ["false"]}"#)).unwrap();
        assert!(chosen.applies(&state("false")) && !chosen.applies(&state("true")));
        assert!(
            !chosen.applies(&[]),
            "a state without the property does not tick"
        );
        // Not the block's own property, no values, or a value it doesn't have.
        for bad in [
            r#"{"property": "age", "values": ["0"]}"#,
            r#"{"property": "grown", "values": []}"#,
            r#"{"property": "grown", "values": ["maybe"]}"#,
        ] {
            let e = block(bad).err().unwrap();
            assert!(e.contains("random_ticks"), "{bad}: {e}");
        }
        assert!(block("3").is_err());
    }

    #[test]
    fn block_items_patch_their_components() {
        let block = br#"{"template": "minecraft:iron_block", "components": {
            "minecraft:max_stack_size": 16, "!minecraft:lore": {}}}"#;
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/ruby_block.json", block)];
        let content = hmod("block-components", MANIFEST_TEXT, files).unwrap();
        let components = &content.blocks[0].components;
        assert_eq!(
            components.keys().collect::<Vec<_>>(),
            ["!minecraft:lore", "minecraft:max_stack_size"]
        );
        assert_eq!(components["minecraft:max_stack_size"], 16);
    }

    #[test]
    fn a_server_mod_is_refused_for_registry_files_but_not_for_assets() {
        let recipe: &[u8] = br#"{"type": "minecraft:crafting_shapeless"}"#;
        for side in ["server", "both_optional"] {
            let text = MANIFEST_TEXT.replace("side = \"both\"", &format!("side = \"{side}\""));
            let manifest = Manifest::parse(&text).unwrap();
            for (file, bytes) in [
                ("data/ruby/horizon/item/gem.json", ITEM),
                ("data/ruby/horizon/block/ruby_block.json", BLOCK),
            ] {
                let content = hmod("server-refused", &text, &[(file, bytes)]).unwrap();
                assert_eq!(
                    content.server_only_refusal(&manifest).unwrap(),
                    format!(
                        "ruby: a side = \"{side}\" mod carries {file}, which every client must have; declare side = \"both\""
                    )
                );
            }
            let content = hmod(
                "server-loads",
                &text,
                &[
                    ("assets/ruby/lang/en_us.json", &b"{}"[..]),
                    ("data/ruby/recipe/gem.json", recipe),
                ],
            )
            .unwrap();
            assert_eq!(content.server_only_refusal(&manifest), None);
            assert_eq!(
                content.files,
                ["assets/ruby/lang/en_us.json", "data/ruby/recipe/gem.json"]
            );
        }
    }

    #[test]
    fn folder_mod_reads_the_same() {
        let dir = scratch("folder");
        std::fs::write(dir.join(crate::manifest::MANIFEST), MANIFEST_TEXT).unwrap();
        let block = dir.join("data/ruby/horizon/block");
        std::fs::create_dir_all(&block).unwrap();
        std::fs::write(block.join("ruby_block.json"), BLOCK).unwrap();
        let package = Package::read(&dir).unwrap();
        let content = Content::read(&dir, &package.manifest).unwrap();
        assert_eq!(content.files, ["data/ruby/horizon/block/ruby_block.json"]);
        assert_eq!(content.file(&content.files[0]).unwrap(), BLOCK);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A connecting block names a block tag and copies a `PipeBlock`.
    #[test]
    fn connecting_blocks_copy_a_pipe_and_name_a_tag() {
        let block = |json: &str| {
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/block/cable.json", json.as_bytes())];
            hmod("cable", MANIFEST_TEXT, files)
        };
        let content = block(
            r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:cable_joins"}"##,
        )
        .unwrap();
        assert_eq!(
            content.blocks[0].connects_to.as_deref(),
            Some("ruby:cable_joins")
        );
        let thin =
            r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:j", "thickness": 4}"##;
        assert_eq!(block(thin).unwrap().blocks[0].thickness, Some(4.0));
        let e = block(r#"{"template": "minecraft:chorus_plant", "thickness": 4}"#).unwrap_err();
        assert!(e.contains("connects_to"), "{e}");
        let e = block(r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:j", "thickness": 16}"##)
            .unwrap_err();
        assert!(e.contains("2 to 14"), "{e}");
        let e = block(r##"{"template": "minecraft:stone", "connects_to": "#ruby:cable_joins"}"##)
            .unwrap_err();
        assert!(e.contains("chorus_plant"), "{e}");
        for tag in ["ruby:cable_joins", "#cable_joins", "#Ruby:Cable"] {
            let json =
                format!(r#"{{"template": "minecraft:chorus_plant", "connects_to": "{tag}"}}"#);
            let e = block(&json).unwrap_err();
            assert!(e.contains("block tag"), "{tag}: {e}");
        }
    }

    #[test]
    fn gate_sounds_need_a_fence_gate_and_sound_ids() {
        let block = |json: &str| {
            hmod(
                "gate",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/gate.json", json.as_bytes())],
            )
        };
        let parsed = block(
            r#"{"template": "minecraft:oak_fence_gate", "open_sound": "ruby:gate.open", "close_sound": "minecraft:block.chain.break"}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.blocks[0].open_sound.as_deref(),
            Some("ruby:gate.open")
        );
        assert_eq!(
            parsed.blocks[0].close_sound.as_deref(),
            Some("minecraft:block.chain.break")
        );
        let plain = block(r#"{"template": "minecraft:oak_fence_gate"}"#).unwrap();
        assert_eq!(
            (&plain.blocks[0].open_sound, &plain.blocks[0].close_sound),
            (&None, &None)
        );
        for (bad, word) in [
            (
                r#"{"template": "minecraft:oak_fence", "open_sound": "ruby:gate.open"}"#,
                "minecraft:oak_fence",
            ),
            (
                r#"{"template": "minecraft:oak_fence_gate", "close_sound": "gate"}"#,
                "namespace:path",
            ),
        ] {
            let e = block(bad).unwrap_err();
            assert!(e.contains(word), "{bad}: {e}");
        }
    }

    #[test]
    fn block_item_names_an_item_and_needs_item_false() {
        let block = |json: &str| {
            hmod(
                "blockitem",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/slab.json", json.as_bytes())],
            )
        };
        let parsed = block(
            r#"{"template": "minecraft:stone", "item": false, "block_item": "ruby:slab_item"}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.blocks[0].block_item.as_deref(),
            Some("ruby:slab_item")
        );
        assert_eq!(
            block(r#"{"template": "minecraft:stone"}"#).unwrap().blocks[0].block_item,
            None
        );
        for (bad, word) in [
            (
                r#"{"template": "minecraft:stone", "block_item": "ruby:slab_item"}"#,
                "item is true",
            ),
            (
                r#"{"template": "minecraft:stone", "item": false, "block_item": "none"}"#,
                "\"item\": false",
            ),
            (
                r#"{"template": "minecraft:stone", "item": false, "block_item": "slab"}"#,
                "namespace:path",
            ),
        ] {
            let e = block(bad).unwrap_err();
            assert!(e.contains(word), "{bad}: {e}");
        }
    }

    #[test]
    fn pick_item_names_an_item_whatever_the_blocks_own_is() {
        let block = |json: &str| {
            hmod(
                "pickitem",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/crop.json", json.as_bytes())],
            )
        };
        for json in [
            r#"{"template": "minecraft:stone", "item": false, "pick_item": "ruby:seed"}"#,
            r#"{"template": "minecraft:stone", "pick_item": "ruby:seed"}"#,
            r#"{"template": "minecraft:stone", "item": false, "block_item": "ruby:fruit", "pick_item": "ruby:seed"}"#,
        ] {
            let parsed = block(json).unwrap();
            assert_eq!(parsed.blocks[0].pick_item.as_deref(), Some("ruby:seed"));
        }
        assert_eq!(
            block(r#"{"template": "minecraft:stone"}"#).unwrap().blocks[0].pick_item,
            None
        );
        for bad in ["seed", "none", ""] {
            let e = block(&format!(
                r#"{{"template": "minecraft:stone", "pick_item": "{bad}"}}"#
            ))
            .unwrap_err();
            assert!(
                e.contains("pick_item") && e.contains("namespace:path"),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn farmland_base_requires_farmland_and_a_block_id() {
        let block = |json: &str| {
            hmod(
                "farmland",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/farm.json", json.as_bytes())],
            )
        };
        let parsed =
            block(r#"{"template":"minecraft:farmland","base_block":"ruby:soil"}"#).unwrap();
        assert_eq!(parsed.blocks[0].base_block.as_deref(), Some("ruby:soil"));
        for bad in [
            r#"{"template":"minecraft:stone","base_block":"ruby:soil"}"#,
            r#"{"template":"minecraft:farmland","base_block":"soil"}"#,
        ] {
            assert!(block(bad).unwrap_err().contains("base_block"));
        }
    }

    /// A sign names its wood; a standing or ceiling sign names the wall form
    /// its item places. Neither means anything on another template.
    #[test]
    fn signs_name_their_wood_and_wall_form() {
        let block = |json: &str| {
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/block/notice.json", json.as_bytes())];
            hmod("sign", MANIFEST_TEXT, files)
        };
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/block/notice.json",
                br#"{"template": "minecraft:oak_sign", "wood_type": "ruby:elm", "wall_block": "ruby:notice_wall"}"#,
            ),
            (
                "data/ruby/horizon/block/notice_wall.json",
                br#"{"template": "minecraft:oak_wall_sign", "item": false}"#,
            ),
        ];
        let content = hmod("sign-pair", MANIFEST_TEXT, files).unwrap();
        assert_eq!(content.blocks[0].wood_type.as_deref(), Some("ruby:elm"));
        assert_eq!(
            content.blocks[0].wall_block.as_deref(),
            Some("ruby:notice_wall")
        );
        // Vanilla's woods go by their bare names, as `WoodType.name` does.
        let cherry = r#"{"template": "minecraft:cherry_wall_hanging_sign", "wood_type": "cherry", "item": false}"#;
        assert_eq!(
            block(cherry).unwrap().blocks[0].wood_type.as_deref(),
            Some("cherry")
        );
        assert_eq!(
            block(r#"{"template": "minecraft:oak_sign", "wood_type": "ruby-wood:old/elm"}"#)
                .unwrap()
                .blocks[0]
                .wood_type
                .as_deref(),
            Some("ruby-wood:old/elm")
        );
        for bad in [
            r#"{"template": "minecraft:stone", "wood_type": "ruby:elm"}"#,
            r#"{"template": "minecraft:oak_sign", "wood_type": "Ruby:Elm"}"#,
            r#"{"template": "minecraft:oak_sign", "wood_type": "a:b:c"}"#,
            r#"{"template": "minecraft:oak_sign", "wood_type": "../elm"}"#,
        ] {
            assert!(block(bad).unwrap_err().contains("wood_type"), "{bad}");
        }
        let text = block(
            r#"{"template": "minecraft:oak_sign", "sign_text_color": "light_blue", "sign_text_glow": true}"#,
        )
        .unwrap();
        assert_eq!(
            text.blocks[0].sign_text_color.as_deref(),
            Some("light_blue")
        );
        assert_eq!(text.blocks[0].sign_text_glow, Some(true));
        for bad in [
            r#"{"template": "minecraft:stone", "sign_text_color": "white"}"#,
            r#"{"template": "minecraft:oak_sign", "sign_text_color": "White"}"#,
            r##"{"template": "minecraft:oak_sign", "sign_text_color": "#ffffff"}"##,
        ] {
            assert!(block(bad).unwrap_err().contains("sign_text_color"), "{bad}");
        }
        assert!(
            block(r#"{"template": "minecraft:stone", "sign_text_glow": true}"#)
                .unwrap_err()
                .contains("sign_text_glow")
        );
        for bad in [
            r#"{"template":"minecraft:stone","attachment_direction":"up"}"#,
            r#"{"template":"minecraft:stone","wall_block":"ruby:wall","attachment_direction":"north"}"#,
            r#"{"template":"minecraft:oak_sign","wall_block":"ruby:wall","attachment_direction":"up"}"#,
            r#"{"template":"minecraft:oak_hanging_sign","wall_block":"ruby:wall","attachment_direction":"down"}"#,
        ] {
            assert!(
                block(bad).unwrap_err().contains("attachment_direction"),
                "{bad}"
            );
        }
        for bad in [
            r#"{"template": "minecraft:oak_wall_sign", "wall_block": "ruby:notice_wall", "item": false}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": "notice_wall"}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": ":wall"}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:"}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": "Ruby:wall"}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:wall:other"}"#,
            r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:notice_wall", "item": false}"#,
        ] {
            assert!(block(bad).unwrap_err().contains("wall_block"), "{bad}");
        }
    }

    /// A sign's wall form is one of the mod's blocks, of the matching wall
    /// template, with no item and no other sign. Anything else refuses this
    /// mod when it is read, and leaves the other mods alone.
    #[test]
    fn a_signs_wall_block_is_its_own_mods_wall_form() {
        let refused = |template: &str, wall_block: &str, wall: &str, wanted: &str| {
            let sign =
                format!(r#"{{"template": "minecraft:{template}", "wall_block": "{wall_block}"}}"#);
            let second =
                format!(r#"{{"template": "minecraft:{template}", "wall_block": "ruby:wall"}}"#);
            let mut files: Vec<(&str, &[u8])> = vec![
                ("data/ruby/horizon/block/sign.json", sign.as_bytes()),
                ("data/ruby/horizon/block/wall.json", wall.as_bytes()),
            ];
            if wanted == "already paired" {
                files.push(("data/ruby/horizon/block/second.json", second.as_bytes()));
            }
            let e = hmod("sign-wall", MANIFEST_TEXT, &files).unwrap_err();
            assert!(e.contains(wanted), "{wanted}: {e}");
        };
        let wall = r#"{"template": "minecraft:oak_wall_sign", "item": false}"#;
        for (template, wall_template) in [
            ("oak_sign", "stone"),
            ("oak_sign", "oak_wall_hanging_sign"),
            ("oak_hanging_sign", "oak_wall_sign"),
        ] {
            let other = format!(r#"{{"template": "minecraft:{wall_template}", "item": false}}"#);
            refused(template, "ruby:wall", &other, "needs a template");
        }
        refused(
            "oak_sign",
            "ruby:wall",
            r#"{"template": "minecraft:oak_wall_sign"}"#,
            "\"item\" is false",
        );
        refused("oak_sign", "ruby:wall", wall, "already paired");
        for absent in ["ruby:elsewhere", "other:wall", "minecraft:oak_wall_sign"] {
            refused("oak_sign", absent, wall, "not one of this mod's blocks");
        }
        // A sign and the wall form it hangs as start with the same text, or it would change
        // colour on a wall.
        let pair = |sign_text: &str, wall_text: &str| {
            let sign = format!(
                r#"{{"template": "minecraft:oak_sign", "wall_block": "ruby:wall"{sign_text}}}"#
            );
            let wall =
                format!(r#"{{"template": "minecraft:oak_wall_sign", "item": false{wall_text}}}"#);
            let files: &[(&str, &[u8])] = &[
                ("data/ruby/horizon/block/sign.json", sign.as_bytes()),
                ("data/ruby/horizon/block/wall.json", wall.as_bytes()),
            ];
            hmod("sign-text", MANIFEST_TEXT, files)
        };
        let white = r#", "sign_text_color": "white""#;
        assert!(pair(white, white).is_ok());
        assert!(
            pair(
                "",
                r#", "sign_text_color": "black", "sign_text_glow": false"#
            )
            .is_ok()
        );
        for (sign, wall) in [
            (white, ""),
            ("", white),
            (white, r#", "sign_text_color": "red""#),
        ] {
            assert!(
                pair(sign, wall)
                    .unwrap_err()
                    .contains("different sign_text")
            );
        }
        assert!(pair(r#", "sign_text_glow": true"#, "").is_err());

        // Declared in code, the same; nothing is added.
        let block = |id: &str, template: &str, item, wall_block: Option<&str>| Block {
            id: id.into(),
            template: template.into(),
            item,
            wall_block: wall_block.map(str::to_owned),
            ..Block::default()
        };
        let mut content = Content::declared("ruby");
        let sign = block("ruby:sign", "minecraft:oak_sign", true, Some("ruby:wall"));
        assert!(content.declare(std::slice::from_ref(&sign), &[]).is_err());
        assert!(content.blocks.is_empty());
        let wall = block("ruby:wall", "minecraft:oak_wall_sign", false, None);
        content.declare(&[sign, wall], &[]).unwrap();
        assert_eq!(content.blocks.len(), 2);
    }

    #[test]
    fn growing_plant_families_validate_their_head_and_body_pair() {
        let family = |head: &str, body: &str| GrowingPlant {
            head: head.into(),
            body: body.into(),
            direction: GrowingPlantDirection::Down,
            kelp: false,
        };
        let block = |id: &str, template: &str, growing_plant: Option<GrowingPlant>| Block {
            id: id.into(),
            template: template.into(),
            growing_plant,
            ..Block::default()
        };
        const VALID_HEAD: &[u8] = br#"{"template":"minecraft:weeping_vines","growing_plant":{"head":"ruby:head","body":"ruby:body","direction":"down"}}"#;
        const MISSING_BODY_HEAD: &[u8] = br#"{"template":"minecraft:weeping_vines","growing_plant":{"head":"ruby:head","body":"ruby:missing","direction":"down"}}"#;
        const VALID_BODY: &[u8] = br#"{"template":"minecraft:weeping_vines_plant","item":false}"#;
        const WRONG_BODY: &[u8] = br#"{"template":"minecraft:twisting_vines_plant"}"#;
        let load = |name: &str, head: &[u8], body: Option<&[u8]>| {
            let mut files = vec![("data/ruby/horizon/block/head.json", head)];
            if let Some(body) = body {
                files.push(("data/ruby/horizon/block/body.json", body));
            }
            hmod(name, MANIFEST_TEXT, &files)
        };

        for (invalid, message) in [
            (
                block(
                    "ruby:body",
                    "minecraft:weeping_vines_plant",
                    Some(family("ruby:head", "ruby:body")),
                ),
                "declared on its head",
            ),
            (
                block(
                    "ruby:plant",
                    "minecraft:weeping_vines",
                    Some(family("ruby:plant", "ruby:plant")),
                ),
                "must be different blocks",
            ),
            (
                block(
                    "ruby:plant",
                    "minecraft:stone",
                    Some(family("ruby:plant", "ruby:body")),
                ),
                "vanilla growing-plant head template",
            ),
        ] {
            assert!(check_block(&invalid).unwrap_err().contains(message));
        }

        let head = block(
            "ruby:head",
            "minecraft:weeping_vines",
            Some(family("ruby:head", "ruby:body")),
        );
        let body = block("ruby:body", "minecraft:weeping_vines_plant", None);

        let foreign_head = block(
            "ruby:head",
            "minecraft:weeping_vines",
            Some(family("ruby:head", "dependency:body")),
        );
        let error = Content::declared("ruby")
            .declare(&[foreign_head], &[])
            .unwrap_err();
        assert!(error.contains("body dependency:body must be one of this mod's blocks"));

        let mut namespaced_content = Content::declared("ruby");
        namespaced_content.namespaces.push("ruby_extra".into());
        namespaced_content
            .declare(
                &[
                    block(
                        "ruby:head",
                        "minecraft:weeping_vines",
                        Some(family("ruby:head", "ruby_extra:body")),
                    ),
                    block("ruby_extra:body", "minecraft:weeping_vines_plant", None),
                ],
                &[],
            )
            .unwrap();

        for (name, body) in [
            {
                let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
                body.item = true;
                ("item", body)
            },
            {
                let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
                body.block_item = Some("ruby:body_item".into());
                ("block_item", body)
            },
            {
                let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
                body.pick_item = Some("ruby:seed".into());
                ("pick_item", body)
            },
        ] {
            let mut content = Content::declared("ruby");
            let error = content.declare(&[head.clone(), body], &[]).unwrap_err();
            assert!(
                error.contains("body ruby:body has no item"),
                "{name}: {error}"
            );
        }

        let mut content = Content::declared("ruby");
        content.declare(&[head, body.clone()], &[]).unwrap();

        let duplicate_head = block(
            "ruby:other_head",
            "minecraft:twisting_vines",
            Some(family("ruby:other_head", "ruby:body")),
        );
        let error = content
            .declare(std::slice::from_ref(&duplicate_head), &[])
            .unwrap_err();
        assert!(error.contains("already assigned to ruby:head"), "{error}");
        assert_eq!(content.blocks.len(), 2, "a rejected family is not declared");

        let loaded = load("growing-plant", VALID_HEAD, Some(VALID_BODY)).unwrap();
        let loaded_head = loaded
            .blocks
            .iter()
            .find(|block| block.id == "ruby:head")
            .unwrap();
        assert_eq!(
            loaded_head.growing_plant.as_ref().unwrap().body,
            "ruby:body"
        );

        let missing_body = load("growing-plant-missing-body", MISSING_BODY_HEAD, None).unwrap_err();
        assert!(
            missing_body.contains("body ruby:missing is not declared"),
            "{missing_body}"
        );

        let wrong_body_template =
            load("growing-plant-wrong-body", VALID_HEAD, Some(WRONG_BODY)).unwrap_err();
        assert!(
            wrong_body_template.contains("must use template minecraft:weeping_vines_plant"),
            "{wrong_body_template}"
        );
    }

    #[test]
    fn a_non_sign_wall_pair_has_one_owner_and_no_other_item() {
        let block = |id: &str, item, wall: Option<&str>| Block {
            id: id.into(),
            template: "minecraft:stone".into(),
            item,
            wall_block: wall.map(str::to_owned),
            ..Block::default()
        };
        let primary = block("ruby:sconce", true, Some("ruby:wall"));
        let wall = block("ruby:wall", false, None);
        let check = |blocks: &[Block]| Content::declared("ruby").declare(blocks, &[]);
        assert!(check(&[primary.clone(), wall.clone()]).is_ok());

        for (pair, why) in [
            (
                vec![block("ruby:sconce", true, Some("ruby:sconce"))],
                "distinct block",
            ),
            (
                vec![block("ruby:sconce", true, Some("other:wall")), wall.clone()],
                "not one of this mod's blocks",
            ),
            (
                vec![
                    primary.clone(),
                    block("ruby:wall", true, Some("ruby:sconce")),
                ],
                "cannot itself declare wall_block",
            ),
            (
                vec![
                    primary.clone(),
                    wall.clone(),
                    block("ruby:other", true, Some("ruby:wall")),
                ],
                "already paired",
            ),
            (
                vec![
                    primary.clone(),
                    Block {
                        block_item: Some("minecraft:stick".into()),
                        ..wall.clone()
                    },
                ],
                "declares no block_item",
            ),
            (
                vec![
                    primary,
                    Block {
                        pick_item: Some("minecraft:stick".into()),
                        ..wall
                    },
                ],
                "declares no pick_item",
            ),
        ] {
            assert!(check(&pair).unwrap_err().contains(why), "{why}");
        }
    }

    /// A creative tab: a title, an icon and its items, all item ids.
    #[test]
    fn world_fluid_generated_names_cannot_collide() {
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/fluid/oil.json", br#"{"world":{}}"#),
            (
                "data/ruby/horizon/fluid/flowing_oil.json",
                br#"{"world":{}}"#,
            ),
        ];
        assert!(
            hmod("fluid-collision", MANIFEST_TEXT, files)
                .unwrap_err()
                .contains("declared twice")
        );
    }

    #[test]
    fn a_world_fluid_brings_its_block_and_bucket() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/fluid/oil.json",
                br#"{"tint":4278190080,"world":{"tick_delay":20,"drop_off":2,"slope_find_distance":2}}"#,
            ),
            (
                "data/ruby/horizon/fluid/mist.json",
                br#"{"world":{"bucket":false}}"#,
            ),
        ];
        let content = hmod("world-fluid", MANIFEST_TEXT, files).unwrap();
        let oil = content.fluids.iter().find(|f| f.id == "ruby:oil").unwrap();
        assert_eq!(oil.flowing_id(), "ruby:flowing_oil");
        assert_eq!(oil.world.as_ref().unwrap().tick_delay, 20);
        assert!(!oil.world.as_ref().unwrap().source_conversion);
        let block = content.blocks.iter().find(|b| b.id == "ruby:oil").unwrap();
        assert_eq!(block.template, "minecraft:water");
        assert!(!block.item, "the fluid's block has no block item");
        let bucket = content
            .items
            .iter()
            .find(|i| i.id == "ruby:oil_bucket")
            .unwrap();
        assert_eq!(bucket.template, "minecraft:water_bucket");
        assert!(content.blocks.iter().any(|b| b.id == "ruby:mist"));
        assert!(!content.items.iter().any(|i| i.id == "ruby:mist_bucket"));
    }

    #[test]
    fn a_world_fluid_refuses_what_cannot_flow_and_a_second_block() {
        for world in [
            br#"{"world":{"tick_delay":0}}"#.as_slice(),
            br#"{"world":{"drop_off":8}}"#,
            br#"{"world":{"slope_find_distance":5}}"#,
        ] {
            let files: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/oil.json", world)];
            assert!(hmod("bad-world-fluid", MANIFEST_TEXT, files).is_err());
        }
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/fluid/oil.json", br#"{"world":{}}"#),
            (
                "data/ruby/horizon/block/oil.json",
                br#"{"template":"minecraft:stone"}"#,
            ),
        ];
        assert!(
            hmod("clashing-world-fluid", MANIFEST_TEXT, files)
                .unwrap_err()
                .contains("declared twice")
        );
    }

    #[test]
    fn fluids_declare_custom_bucket_flowing_id_and_light_level() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/fluid/xp_still.json",
                br#"{"bucket_item":"ruby:xp_bucket","light_level":12,"world":{"flowing":"ruby:xp_flowing"}}"#,
            ),
            (
                "data/ruby/horizon/fluid/tank_xp.json",
                br#"{"bucket_item":"other:tank_xp_bucket","light_level":10}"#,
            ),
            (
                "data/ruby/horizon/fluid/custom_world.json",
                br#"{"bucket_item":"other:custom_bucket","light_level":15,"world":{"bucket":false}}"#,
            ),
        ];
        let content = hmod("custom-fluid", MANIFEST_TEXT, files).unwrap();
        let xp = content
            .fluids
            .iter()
            .find(|f| f.id == "ruby:xp_still")
            .unwrap();
        assert_eq!(xp.flowing_id(), "ruby:xp_flowing");
        assert_eq!(xp.bucket_id().as_deref(), Some("ruby:xp_bucket"));
        assert_eq!(xp.light_level, 12);
        assert!(content.items.iter().any(|i| i.id == "ruby:xp_bucket"));
        assert!(!content.items.iter().any(|i| i.id == "ruby:xp_still_bucket"));

        let tank_xp = content
            .fluids
            .iter()
            .find(|f| f.id == "ruby:tank_xp")
            .unwrap();
        assert_eq!(tank_xp.bucket_item.as_deref(), Some("other:tank_xp_bucket"));
        assert_eq!(tank_xp.bucket_id(), None);
        assert_eq!(tank_xp.light_level, 10);

        let custom_world = content
            .fluids
            .iter()
            .find(|f| f.id == "ruby:custom_world")
            .unwrap();
        assert_eq!(
            custom_world.bucket_item.as_deref(),
            Some("other:custom_bucket")
        );
        assert_eq!(custom_world.bucket_id(), None);
        assert_eq!(custom_world.light_level, 15);

        for (bad_json, expected) in [
            (br#"{"light_level":16}"#.as_slice(), "light_level"),
            (br#"{"bucket_item":"no_namespace"}"#, "bucket_item"),
            (
                br#"{"bucket_item":"other:xp_bucket","world":{"bucket":true}}"#,
                "bucket_item",
            ),
            (br#"{"world":{"flowing":"no_namespace"}}"#, "flowing"),
            (br#"{"world":{"flowing":"other:xp_flowing"}}"#, "flowing"),
            (br#"{"world":{"flowing":"ruby:bad"}}"#, "flowing"),
        ] {
            let bad: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/bad.json", bad_json)];
            let err = hmod("bad-custom-fluid", MANIFEST_TEXT, bad).unwrap_err();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn a_world_fluid_block_emits_the_fluids_light() {
        let look = |light_level| FluidLook {
            id: "ruby:molten".into(),
            sprite: None,
            tint: None,
            bucket_item: None,
            light_level,
            world: Some(WorldFluid::default()),
        };
        assert_eq!(look(15).world_block().unwrap().properties.light, Some(15));
        assert_eq!(look(0).world_block().unwrap().properties.light, None);
    }

    #[test]
    fn many_fluids_load_and_a_flowing_name_taken_by_an_earlier_fluid_is_refused() {
        let names: Vec<String> = (0..300)
            .map(|i| format!("data/ruby/horizon/fluid/f{i}.json"))
            .collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                (
                    n.as_str(),
                    if i % 2 == 0 {
                        &b"{}"[..]
                    } else {
                        br#"{"world":{}}"#
                    },
                )
            })
            .collect();
        let content = hmod("many-fluids", MANIFEST_TEXT, &files).unwrap();
        assert_eq!(content.fluids.len(), 300);
        assert_eq!(content.blocks.len(), 150);
        // `a` flows into `flowing_a`, which a later file may not declare.
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/fluid/a.json", br#"{"world":{}}"#),
            ("data/ruby/horizon/fluid/flowing_a.json", b"{}"),
        ];
        assert!(
            hmod("flowing-taken", MANIFEST_TEXT, files)
                .unwrap_err()
                .contains("declared twice")
        );
    }

    #[test]
    fn fluids_declare_a_sprite_and_a_tint() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/fluid/steam.json",
                br#"{"sprite":"ruby:gui/fluids/steam","tint":4291343520}"#,
            ),
            ("data/ruby/horizon/fluid/bare.json", b"{}"),
        ];
        let content = hmod("fluid", MANIFEST_TEXT, files).unwrap();
        assert_eq!(
            content.fluids,
            [
                FluidLook {
                    id: "ruby:bare".into(),
                    sprite: None,
                    tint: None,
                    bucket_item: None,
                    light_level: 0,
                    world: None,
                },
                FluidLook {
                    id: "ruby:steam".into(),
                    sprite: Some("ruby:gui/fluids/steam".into()),
                    tint: Some(4291343520),
                    bucket_item: None,
                    light_level: 0,
                    world: None,
                },
            ]
        );
        for sprite in [
            &br#"{"sprite":"steam"}"#[..],
            br#"{"sprite":"ruby:has space"}"#,
            br#"{"sprite":"Ruby:steam"}"#,
            br#"{"sprite":"ruby:"}"#,
        ] {
            let bad: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/x.json", sprite)];
            let e = hmod("fluid", MANIFEST_TEXT, bad).unwrap_err();
            assert!(e.contains("sprite"), "{e}");
        }
    }

    #[test]
    fn creative_tabs_name_their_items() {
        let tab = |json: &str| {
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())];
            hmod("tab", MANIFEST_TEXT, files)
        };
        let content =
            tab(r#"{"title": "Ruby Gems", "icon": "ruby:ruby", "items": ["ruby:ruby", "minecraft:diamond"]}"#)
                .unwrap();
        assert_eq!(
            content.creative_tabs,
            [CreativeTab {
                id: "ruby:gems".into(),
                title: "Ruby Gems".into(),
                icon: "ruby:ruby".into(),
                icon_components: None,
                items: vec![
                    CreativeTabItem {
                        id: "ruby:ruby".into(),
                        components: None,
                    },
                    CreativeTabItem {
                        id: "minecraft:diamond".into(),
                        components: None,
                    },
                ],
                before: None,
                after: None,
            }]
        );
        let e = tab(r#"{"title": "Gems", "icon": "ruby", "items": []}"#).unwrap_err();
        assert!(e.contains("item ids"), "{e}");
        let e = tab(r#"{"title": "Gems", "icon": "ruby:ruby", "items": ["ruby"]}"#).unwrap_err();
        assert!(e.contains("item ids"), "{e}");
    }

    #[test]
    fn creative_tab_icon_stacks_and_ordering_use_namespaced_keys() {
        let tab = |fields: &str| {
            let json = format!(r#"{{"title":"Gems","items":[],{fields}}}"#);
            hmod(
                "tab-icon",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())],
            )
        };
        let content = tab(
            r#""icon":{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},"before":"other:first","after":"other:last""#,
        )
        .unwrap();
        let tab_info = &content.creative_tabs[0];
        assert_eq!(tab_info.icon, "ruby:ruby");
        assert_eq!(
            tab_info
                .icon_components
                .as_ref()
                .and_then(|components| components.get("minecraft:custom_name")),
            Some(&horizon_core::nbt::Tag::Compound(BTreeMap::from([(
                "text".into(),
                horizon_core::nbt::Tag::String("Gems".into()),
            )])))
        );
        assert_eq!(tab_info.before.as_deref(), Some("other:first"));
        assert_eq!(tab_info.after.as_deref(), Some("other:last"));

        for (fields, error) in [
            (r#""icon":{"id":"not namespaced"}"#, "icon.id"),
            (
                r#""icon":{"id":"ruby:ruby","components":{"custom_name":"Gems"}}"#,
                "component \"custom_name\"",
            ),
            (r#""icon":"ruby:ruby","before":"Bad:tab""#, "before"),
            (r#""icon":"ruby:ruby","after":"minecraft:search""#, "after"),
            (r#""icon":"ruby:ruby","after":"ruby:missing""#, "undeclared"),
        ] {
            assert!(tab(fields).unwrap_err().contains(error), "{fields}");
        }
    }

    #[test]
    fn creative_tab_items_accept_component_stacks() {
        let tab = |json: &str| {
            let files: &[(&str, &[u8])] =
                &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())];
            hmod("tab-item-stacks", MANIFEST_TEXT, files)
        };
        let named = horizon_core::nbt::Tag::Compound(BTreeMap::from([(
            "minecraft:custom_name".into(),
            horizon_core::nbt::Tag::Compound(BTreeMap::from([(
                "text".into(),
                horizon_core::nbt::Tag::String("Gems".into()),
            )])),
        )]));
        let content = tab(
            r#"{"title":"Gems","icon":{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},"items":["ruby:ruby",{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},{"id":"minecraft:diamond"},{"id":"minecraft:diamond","components":{}},"ruby:ruby"]}"#,
        )
        .unwrap();
        let tab_info = &content.creative_tabs[0];
        assert_eq!(tab_info.icon_components.as_ref(), Some(&named));
        assert_eq!(
            tab_info.items,
            [
                CreativeTabItem {
                    id: "ruby:ruby".into(),
                    components: None,
                },
                CreativeTabItem {
                    id: "ruby:ruby".into(),
                    components: Some(named.clone()),
                },
                CreativeTabItem {
                    id: "minecraft:diamond".into(),
                    components: None,
                },
                CreativeTabItem {
                    id: "minecraft:diamond".into(),
                    components: None,
                },
                CreativeTabItem {
                    id: "ruby:ruby".into(),
                    components: None,
                },
            ]
        );
        assert_eq!(tab_info.items[1].components, tab_info.icon_components);

        for (json, error) in [
            (
                r#"{"title":"Gems","icon":"ruby:ruby","items":[{"id":"ruby:ruby","components":{"custom_name":"Gems"}}]}"#,
                "items[0]",
            ),
            (
                r#"{"title":"Gems","icon":"ruby:ruby","items":[{"id":"ruby:ruby","components":{"custom_name":"Gems"}}]}"#,
                "component \"custom_name\"",
            ),
            (
                r#"{"title":"Gems","icon":"ruby:ruby","items":["ruby:ruby",{"id":"not namespaced"}]}"#,
                "items[1].id",
            ),
            (
                r#"{"title":"Gems","icon":"ruby:ruby","items":["ruby"]}"#,
                "item ids",
            ),
        ] {
            assert!(tab(json).unwrap_err().contains(error), "{json}");
        }
    }

    #[test]
    fn creative_tab_ordering_rejects_a_cycle_within_a_package() {
        let files: &[(&str, &[u8])] = &[
            (
                "data/ruby/horizon/creative_tab/a.json",
                br#"{"title":"A","icon":"ruby:ruby","items":[],"before":"ruby:b"}"#,
            ),
            (
                "data/ruby/horizon/creative_tab/b.json",
                br#"{"title":"B","icon":"ruby:ruby","items":[],"before":"ruby:a"}"#,
            ),
        ];
        let error = hmod("tab-cycle", MANIFEST_TEXT, files).unwrap_err();
        assert!(error.contains("ordering cycle"), "{error}");
        assert!(
            error.contains("ruby:a") && error.contains("ruby:b"),
            "{error}"
        );
    }

    /// An archive entry is checked under the name every reader sees: one with `\`, a leading
    /// `/` or an empty part refuses the archive, even beside valid files, as the resource
    /// loader would read `data\minecraft\...` as `data/minecraft/...`.
    #[test]
    fn an_archive_entry_with_another_separator_is_refused() {
        use std::io::Write;

        let read = |name: &str, extra: &str| {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default();
            let entries: [(&str, &[u8]); 3] = [
                ("horizon-mod.toml", MANIFEST_TEXT.as_bytes()),
                ("data/ruby/horizon/block/ruby_block.json", BLOCK),
                (extra, b"{}"),
            ];
            for (entry, bytes) in entries {
                zip.start_file(entry, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
            let dir = scratch(name);
            let path = dir.join("m.hmod");
            std::fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();
            let manifest = Manifest::parse(MANIFEST_TEXT).unwrap();
            let package = Package::read(&path).map(|_| ());
            let content = Content::read(&path, &manifest).map(|_| ());
            std::fs::remove_dir_all(&dir).unwrap();
            (package, content)
        };
        let (package, content) = read(
            "plain-entry",
            "data/minecraft/tags/block/mineable/pickaxe.json",
        );
        assert!(
            package.is_ok() && content.is_ok(),
            "{package:?} {content:?}"
        );
        for bad in [
            "data\\minecraft\\tags\\block\\mineable\\pickaxe.json",
            "data/minecraft\\recipe/stone.json",
            "/data/ruby/a.json",
            "data//ruby/a.json",
        ] {
            let (package, content) = read("alias-entry", bad);
            for e in [package.unwrap_err(), content.unwrap_err()] {
                assert!(e.contains("invalid package path"), "{bad}: {e}");
            }
        }
    }

    #[test]
    fn adds_villager_work_blocks_but_nothing_else_of_horizon() {
        let farmer = br#"{"values": ["ruby:ruby_block"]}"#;
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/block/ruby_block.json", BLOCK),
            (
                "data/horizon/tags/block/villager_secondary_poi/farmer.json",
                farmer,
            ),
            ("data/horizon/tags/block/golem_heads.json", farmer),
        ];
        let content = hmod("villager-poi", MANIFEST_TEXT, files).unwrap();
        assert_eq!(content.files.len(), 3);
        for name in [
            "data/horizon/tags/block/other.json",
            "data/horizon/tags/item/golem_heads.json",
            "assets/horizon/tags/block/golem_heads.json",
            "data/horizon/tags/item/villager_secondary_poi/farmer.json",
            "data/horizon/recipe/stone.json",
            "assets/horizon/tags/block/villager_secondary_poi/farmer.json",
            "data/horizon/tags/block/villager_secondary_poi/nested/farmer.json",
            "data/horizon/tags/block/villager_secondary_poi/farmer.txt",
            "data/horizon/tags/block/villager_secondary_poi/farmer.json.",
            "data/horizon/tags/block/villager_secondary_poi/.json",
            "data/horizon/tags/block/villager_secondary_poi/far.mer.json",
        ] {
            let e = hmod("horizon-ns", MANIFEST_TEXT, &[(name, farmer)]).unwrap_err();
            // `farmer.json.` is already refused as a path part ending in a dot.
            let expected = if name.ends_with("farmer.json.") {
                "not a plain"
            } else {
                "own namespaces"
            };
            assert!(e.contains(expected), "{name}: {e}");
        }
        // A mod can't take the game's namespace as its id to step past the fence.
        let as_horizon = MANIFEST_TEXT.replacen("id = \"ruby\"", "id = \"horizon\"", 1);
        let e = hmod(
            "horizon-id",
            &as_horizon,
            &[("data/horizon/recipe/stone.json", b"{}")],
        )
        .unwrap_err();
        assert!(e.contains("no mod may claim"), "{e}");
    }

    #[test]
    fn refuses_content_outside_its_fence() {
        let refused = |name: &str, files: &[(&str, &[u8])]| {
            let e = hmod(name, MANIFEST_TEXT, files).unwrap_err();
            assert!(!e.is_empty());
            e
        };
        let e = refused("other-ns", &[("data/other/horizon/block/a.json", BLOCK)]);
        assert!(e.contains("own namespaces"), "{e}");
        refused(
            "vanilla-asset",
            &[("assets/minecraft/textures/block/stone.png", b"x")],
        );
        refused(
            "nested-item-definition",
            &[("assets/minecraft/items/sub/apple.json", b"{}")],
        );
        refused(
            "item-definition-wrong-ext",
            &[("assets/minecraft/items/apple.png", b"x")],
        );
        refused(
            "item-definition-uppercase",
            &[("assets/minecraft/items/Apple.json", b"{}")],
        );
        refused(
            "vanilla-recipe",
            &[("data/minecraft/recipe/stone.json", b"{}")],
        );
        refused("convention-recipe", &[("data/c/recipe/stone.json", b"{}")]);
        refused("convention-asset", &[("assets/c/lang/en_us.json", b"{}")]);
        let e = refused(
            "modded-template",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template": "ruby:other"}"#,
            )],
        );
        assert!(e.contains("not a vanilla block"), "{e}");
        refused(
            "light",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template": "minecraft:stone", "properties": {"light": 16}}"#,
            )],
        );
        refused(
            "unknown-key",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template": "minecraft:stone", "glow": true}"#,
            )],
        );
        let e = refused(
            "push-reaction",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template":"minecraft:stone","properties":{"push_reaction":"NORMAL"}}"#,
            )],
        );
        assert!(e.contains("push_reaction"), "{e}");
        let e = refused(
            "instrument",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template":"minecraft:stone","properties":{"instrument":"KAZOO"}}"#,
            )],
        );
        assert!(e.contains("instrument") && e.contains("KAZOO"), "{e}");
        refused("shape-reversed", &[("data/ruby/horizon/block/a.json", br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{"x":[[1,0,0,0,1,1]]}}}"#)]);
        refused("shape-malformed", &[("data/ruby/horizon/block/a.json", br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{"x":[[0,0,0,1,1]]}}}"#)]);
        refused(
            "shape-no-values",
            &[(
                "data/ruby/horizon/block/a.json",
                br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{}}}"#,
            )],
        );
        let e = refused(
            "clash",
            &[
                ("data/ruby/horizon/block/a.json", BLOCK),
                ("data/ruby/horizon/item/a.json", ITEM),
            ],
        );
        assert!(e.contains("also a block's item"), "{e}");
        refused("other-kind", &[("data/ruby/horizon/entity/a.json", b"{}")]);
        refused(
            "stack",
            &[(
                "data/ruby/horizon/item/a.json",
                br#"{"template": "minecraft:stick", "max_stack_size": 100}"#,
            )],
        );
        for (case, components, why) in [
            (
                "bare-component",
                r#"{"max_damage": 3}"#,
                "must be namespaced",
            ),
            (
                "uppercase-path",
                r#"{"minecraft:Foo": 3}"#,
                "must be namespaced and valid",
            ),
            (
                "uppercase-namespace",
                r#"{"Example:charge": 3}"#,
                "must be namespaced and valid",
            ),
            (
                "empty-namespace",
                r#"{":charge": 3}"#,
                "must be namespaced and valid",
            ),
            (
                "empty-path",
                r#"{"example:": 3}"#,
                "must be namespaced and valid",
            ),
            (
                "invalid-removal",
                r#"{"!example:Foo": {}}"#,
                "must be namespaced and valid",
            ),
            (
                "own-key",
                r#"{"minecraft:rarity": "epic"}"#,
                "set rarity instead",
            ),
            (
                "own-removal",
                r#"{"!minecraft:max_stack_size": {}}"#,
                "set max_stack_size",
            ),
            (
                "removal-value",
                r#"{"!minecraft:food": true}"#,
                "a removal's value is {}",
            ),
        ] {
            let item = format!(r#"{{"template": "minecraft:stick", "components": {components}}}"#);
            let e = refused(case, &[("data/ruby/horizon/item/a.json", item.as_bytes())]);
            assert!(e.contains(why), "{case}: {e}");
        }
        let glass = br#"{"template": "minecraft:glass", "item": false}"#;
        for (case, rest) in [
            ("bare-remainder", "bowl"),
            ("missing-remainder", "ruby:bowl"),
            ("other-mod-remainder", "jade:bowl"),
            ("itemless-remainder", "ruby:glass"),
            ("air-remainder", "minecraft:air"),
        ] {
            let item =
                format!(r#"{{"template": "minecraft:stick", "crafting_remainder": "{rest}"}}"#);
            let files: &[(&str, &[u8])] = &[
                ("data/ruby/horizon/item/a.json", item.as_bytes()),
                ("data/ruby/horizon/block/glass.json", glass),
            ];
            let e = refused(case, files);
            assert!(e.contains("crafting_remainder"), "{case}: {e}");
        }
        for (case, block, why) in [
            (
                "block-removal-value",
                r#"{"template": "minecraft:stone", "components": {"!minecraft:lore": []}}"#,
                "a removal's value is {}",
            ),
            (
                "block-stack-zero",
                r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": 0}}"#,
                "integer 1 to 99",
            ),
            (
                "block-stack-100",
                r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": 100}}"#,
                "integer 1 to 99",
            ),
            (
                "block-stack-string",
                r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": "16"}}"#,
                "integer 1 to 99",
            ),
            (
                "block-rarity",
                r#"{"template": "minecraft:stone", "components": {"minecraft:rarity": "bogus"}}"#,
                "common, uncommon",
            ),
            (
                "block-without-item",
                r#"{"template": "minecraft:glass", "item": false,
                    "components": {"minecraft:max_stack_size": 16}}"#,
                "item is false",
            ),
        ] {
            let e = refused(
                case,
                &[("data/ruby/horizon/block/a.json", block.as_bytes())],
            );
            assert!(e.contains(why), "{case}: {e}");
        }
    }

    #[test]
    fn listed_namespaces_hold_content() {
        let manifest = format!("{MANIFEST_TEXT}namespaces = [\"kaisyn\"]\n");
        let files: &[(&str, &[u8])] = &[
            ("data/kaisyn/worldgen/template_pool/a.json", b"{}"),
            ("data/kaisyn/structure/a.nbt", b"nbt"),
            ("assets/kaisyn/lang/en_us.json", b"{}"),
        ];
        let content = hmod("listed", &manifest, files).unwrap();
        assert_eq!(content.files.len(), 3);
        assert_eq!(content.namespaces, ["ruby", "kaisyn"]);
        // Files and code share the manifest-owned namespace fence.
        let decl: &[(&str, &[u8])] = &[("data/kaisyn/horizon/block/a.json", BLOCK)];
        let content = hmod("listed-decl", &manifest, decl).unwrap();
        assert_eq!(content.blocks[0].id, "kaisyn:a");
        let mut code = Content::declared("ruby");
        code.namespaces.push("kaisyn".into());
        code.declare(&content.blocks, &[]).unwrap();
        assert_eq!(code.blocks[0].id, "kaisyn:a");
        let mut foreign = content.blocks[0].clone();
        foreign.id = "unowned:a".into();
        let error = code.declare(&[foreign], &[]).unwrap_err();
        assert!(
            error.contains("unowned:a")
                && error.contains("owned namespaces")
                && error.contains("ruby")
                && error.contains("kaisyn"),
            "{error}"
        );
        // A namespace it does not list is still outside.
        let other: &[(&str, &[u8])] = &[("data/other/structure/a.nbt", b"nbt")];
        assert!(hmod("listed-other", &manifest, other).is_err());
    }

    #[test]
    fn mods_sharing_a_namespace_clash() {
        let t_and_t = ["t_and_t".to_owned(), "kaisyn".to_owned()];
        let kaisyn = ["kaisyn".to_owned()];
        let ruby = ["ruby".to_owned(), "gems".to_owned()];
        assert_eq!(
            clash(("t_and_t", &t_and_t), ("kaisyn", &kaisyn)).as_deref(),
            Some("mods t_and_t and kaisyn both use the namespace kaisyn; turn one of them off")
        );
        assert_eq!(clash(("t_and_t", &t_and_t), ("ruby", &ruby)), None);
    }

    #[test]
    fn paths_are_plain() {
        assert!(check_path("assets/ruby/textures/block/ruby_block.png").is_ok());
        assert!(check_path("data/ruby/loot_table/blocks/a.json").is_ok());
        for near in ["console.json", "com0.json", "lpt10.json", "nul_block.json"] {
            assert!(
                check_path(&format!("data/ruby/recipe/{near}")).is_ok(),
                "{near}"
            );
        }
        // 255 bytes is the longest file name the common file systems take.
        assert!(check_path(&format!("data/ruby/{}.json", "a".repeat(250))).is_ok());
        assert!(check_path(&format!("data/ruby/{}.json", "a".repeat(251))).is_err());
        for bad in [
            "data/ruby/recipe/nul.json",
            "data/ruby/recipe/com1.json",
            "assets/ruby/aux/a.png",
            "data/ruby/recipe/lpt9.tar.json",
            "assets/ruby",
            "assets/../x/y",
            "assets/ruby//a",
            "assets/Ruby/a",
            "assets/ruby/a b",
            "/assets/ruby/a",
            "other/ruby/a",
            "assets\\ruby\\a",
            "data/ruby/a.",
            "data/ruby./a",
            "assets/ruby/a./b",
        ] {
            assert!(check_path(bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod large_content_tests {
    use super::*;
    use crate::manifest::{Manifest, Package, Rules};

    fn manifest() -> Manifest {
        Manifest::parse_with(
            r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
            Rules::Current,
        )
        .unwrap()
    }

    fn write_marker(root: &Path) {
        let path = root.join("data/bigmod/horizon/item/marker.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, br#"{"template":"minecraft:paper"}"#).unwrap();
    }

    fn write_fillers(root: &Path, count: usize) {
        let dir = root.join("assets/bigmod/filler");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("{i}.txt")), b"").unwrap();
        }
    }

    fn make_folder(name: &str, fillers: usize) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-bigmod-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_marker(&dir);
        write_fillers(&dir, fillers);
        dir
    }

    #[test]
    #[ignore = "daily"]
    fn folder_content_over_65536_files_loads() {
        let dir = make_folder("folder-70k", 70_000);
        let content = Content::read(&dir, &manifest()).unwrap();
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "data/bigmod/horizon/item/marker.json")
        );
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "assets/bigmod/filler/69999.txt")
        );
        assert!(content.files.len() >= 70_001);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "daily"]
    fn hmod_content_over_65536_files_loads() {
        let dir = make_folder("hmod-70k", 70_000);
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for entry in walkdir(&dir) {
            let rel = entry
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            files.push((rel, std::fs::read(&entry).unwrap()));
        }
        let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
        let bytes = Package::write_files(
            manifest_text,
            &files
                .iter()
                .map(|(n, b)| (n.as_str(), b.as_slice()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let out = std::env::temp_dir().join(format!("horizon-bigmod-{}.hmod", std::process::id()));
        std::fs::write(&out, &bytes).unwrap();
        let pkg = Package::read(&out).unwrap();
        let content = Content::read(&out, &pkg.manifest).unwrap();
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "data/bigmod/horizon/item/marker.json")
        );
        assert_eq!(content.items.len(), 1);
        assert_eq!(content.items[0].id, "bigmod:marker");
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(out);
    }

    fn walkdir(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.extend(walkdir(&path));
            } else if meta.is_file() {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn content_file_limit_parse_fallbacks() {
        assert_eq!(parse_max_files(None), MAX_FILES);
        assert_eq!(parse_max_files(Some("200001")), 200001);
        assert_eq!(parse_max_files(Some("0")), MAX_FILES);
        assert_eq!(parse_max_files(Some("nope")), MAX_FILES);
    }

    /// Invoked in a separate process by `content_file_limit_boundary_is_enforced`
    /// with `HORIZON_MAX_CONTENT_FILES` set only for the child; reports each
    /// enforcement path's verdict on stderr as `PROBE folder=.. package=.. content=..`.
    #[test]
    fn content_file_limit_child_probe() {
        let Some(dir) = std::env::var_os("HORIZON_CONTENT_LIMIT_PROBE_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let fillers: usize = std::env::var("HORIZON_CONTENT_LIMIT_PROBE_FILLERS")
            .unwrap()
            .parse()
            .unwrap();
        write_marker(&dir);
        write_fillers(&dir, fillers);
        let verdict = |r: &Result<(), String>| if r.is_ok() { "ok" } else { "err" };
        let folder = Content::read(&dir, &manifest()).map(|_| ());
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for entry in walkdir(&dir) {
            let rel = entry
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            files.push((rel, std::fs::read(&entry).unwrap()));
        }
        // Build the zip directly: Package::write_files self-validates and would
        // refuse the over-cap archive before Package::read ever sees it.
        let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
        let bytes = {
            use std::io::Write;
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(crate::manifest::MANIFEST, options).unwrap();
            zip.write_all(manifest_text.as_bytes()).unwrap();
            for (name, data) in &files {
                zip.start_file(name.as_str(), options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let out = dir.with_extension("hmod");
        std::fs::write(&out, &bytes).unwrap();
        let fallback = manifest();
        let (package, content) = match Package::read(&out) {
            Ok(pkg) => {
                let content = Content::read(&out, &pkg.manifest).map(|_| ());
                (Ok(()), content)
            }
            Err(e) => (Err(e), Content::read(&out, &fallback).map(|_| ())),
        };
        eprintln!(
            "PROBE folder={} package={} content={}",
            verdict(&folder),
            verdict(&package),
            verdict(&content)
        );
        let _ = std::fs::remove_file(out);
    }

    #[test]
    #[ignore = "daily"]
    fn content_file_limit_boundary_is_enforced() {
        // Cap 2: marker + 1 filler is exactly the cap (accept); +2 fillers is
        // cap plus one (reject), through folder loading, archive loading and
        // package validation, each in a subprocess with its own env override.
        for (fillers, expected) in [(1usize, "ok"), (2, "err")] {
            let dir = make_folder("limit-boundary", 0);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "content::large_content_tests::content_file_limit_child_probe",
                    "--nocapture",
                ])
                .env(MAX_FILES_ENV, "2")
                .env("HORIZON_CONTENT_LIMIT_PROBE_DIR", &dir)
                .env("HORIZON_CONTENT_LIMIT_PROBE_FILLERS", fillers.to_string())
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.status.success(), "{text}");
            let probe = format!("PROBE folder={expected} package={expected} content={expected}");
            assert!(text.contains(&probe), "fillers={fillers}: {text}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn duplicate_and_invalid_paths_still_rejected() {
        let dir = make_folder("invalid", 0);
        std::fs::write(dir.join("assets/bigmod/BadName.txt"), b"").unwrap();
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("not a plain assets/ or data/ path") || err.contains("rename it"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_file_still_rejected() {
        let dir = make_folder("oversized", 0);
        let path = dir.join("assets/bigmod/big.bin");
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MAX_FILE + 1).unwrap();
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("is over"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn total_size_still_rejected() {
        // MAX_TOTAL is 512MiB; create files whose declared sizes exceed it by using sparse? set_len works.
        let dir = make_folder("total", 0);
        for i in 0..33 {
            let p = dir.join(format!("assets/bigmod/filler/{i}.bin"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let f = std::fs::File::create(&p).unwrap();
            f.set_len(16 * 1024 * 1024).unwrap(); // 16MiB each, 33 files = 528MiB
        }
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("content is over") || err.contains("is over"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "daily"]
    fn perf_scan_100k_files() {
        let dir = make_folder("perf-100k", 100_000);
        let start = std::time::Instant::now();
        let content = Content::read(&dir, &manifest()).unwrap();
        let elapsed = start.elapsed();
        eprintln!("scanned {} files in {:?}", content.files.len(), elapsed);
        assert!(content.files.len() >= 100_001);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod waterlogged_tests;

#[cfg(test)]
mod context_shape_tests {
    use super::*;
    #[test]
    fn context_shape_selectors_and_tables_are_validated() {
        for selector in ["item", "player", "living", "other"] {
            for channel in ["outline_context_shapes", "collision_context_shapes"] {
                let text = format!(
                    r#"{{"template":"minecraft:stone","{channel}":{{"{selector}":{{"default":[]}}}}}}"#
                );
                let _: BlockFile = serde_json::from_str(&text).unwrap();
            }
        }
        for selector in ["none", "Item", "minecraft:item", "entity"] {
            let text = format!(
                r#"{{"template":"minecraft:stone","collision_context_shapes":{{"{selector}":{{"default":[]}}}}}}"#
            );
            assert!(serde_json::from_str::<BlockFile>(&text).is_err());
        }
        let mut block = Block {
            template: "minecraft:stone".into(),
            ..Default::default()
        };
        let bad = BlockShapes(StateValues {
            property: String::new(),
            properties: vec![],
            values: BTreeMap::new(),
            default: Some(vec![[1., 0., 0., 0., 1., 1.]]),
        });
        block
            .outline_context_shapes
            .insert(ShapeEntityKind::Player, bad.clone());
        assert!(check_block(&block).is_err());
        block.outline_context_shapes.clear();
        block
            .collision_context_shapes
            .insert(ShapeEntityKind::Item, bad.clone());
        assert!(check_block(&block).is_err());
        block.collision_context_shapes.clear();
        block.interaction_shapes = Some(bad);
        assert!(check_block(&block).is_err());
    }

    #[test]
    fn block_file_parses_scaffolding_collision_flag() {
        let plain: BlockFile =
            serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
        assert!(!plain.scaffolding_collision);
        let scaffold: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:iron_block","scaffolding_collision":true}"#,
        )
        .unwrap();
        assert!(scaffold.scaffolding_collision);
    }

    #[test]
    fn block_file_use_block_description_prefix_defaults_true_and_requires_item() {
        let plain: BlockFile =
            serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
        assert!(plain.use_block_description_prefix);
        let own: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:iron_block","use_block_description_prefix":false}"#,
        )
        .unwrap();
        assert!(!own.use_block_description_prefix);
        let invalid = Block {
            id: "bridges:oak/log_bridge".into(),
            template: "minecraft:iron_block".into(),
            item: false,
            own_item_name: true,
            ..Default::default()
        };
        assert!(
            check_block(&invalid)
                .unwrap_err()
                .contains("no item to name")
        );
    }

    #[test]
    fn block_file_parses_and_validates_suspicious_stew_effects() {
        let plain: BlockFile = serde_json::from_str(r#"{"template":"minecraft:poppy"}"#).unwrap();
        assert!(plain.suspicious_stew_effects.is_empty());

        let flower: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:poppy","suspicious_stew_effects":[{"id":"minecraft:night_vision","duration":100},{"id":"glowing"}]}"#,
        )
        .unwrap();
        assert_eq!(
            flower.suspicious_stew_effects,
            vec![
                SuspiciousStewEffect {
                    id: "minecraft:night_vision".into(),
                    duration: 100,
                },
                SuspiciousStewEffect {
                    id: "glowing".into(),
                    duration: DEFAULT_SUSPICIOUS_STEW_DURATION,
                },
            ]
        );

        let mut block = Block {
            id: "test:bad_flower".into(),
            template: "minecraft:poppy".into(),
            suspicious_stew_effects: vec![SuspiciousStewEffect {
                id: "BAD:ID".into(),
                duration: 160,
            }],
            ..Default::default()
        };
        assert!(check_block(&block).is_err());

        block.suspicious_stew_effects = flower.suspicious_stew_effects;
        assert!(check_block(&block).is_ok());
        for duration in [0, -1] {
            block.suspicious_stew_effects[0].duration = duration;
            assert!(check_block(&block).unwrap_err().contains("duration"));
        }
    }
}

#[cfg(test)]
#[path = "fluid_wire_tests.rs"]
mod fluid_wire_tests;
