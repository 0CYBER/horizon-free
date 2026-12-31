// Included in content.rs to preserve its existing module scope.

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
