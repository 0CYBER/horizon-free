//! Load-time content declarations. These are drafts: the game admits a namespace atomically
//! using the same checks as content JSON files. Registry-dependent validity is not promised
//! by these records; no engine state is written by constructing or editing them.
use crate::{ArmPose, NoteInstrument};
use std::collections::BTreeMap;

/// BlockProperties in a load-time content declaration.
#[derive(Clone, Debug, PartialEq, Default)]
// exhaustive: declaration drafts mirror the closed content schema and support record construction.
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockProperties {
    /// Destroy time in seconds of hand mining (-1: unbreakable).
    pub hardness: Option<f32>,
    /// Explosion resistance; unset inherits the template.
    pub explosion_resistance: Option<f32>,
    /// Light emitted, 0 to 15.
    pub light: Option<u8>,
    /// `true`: the block's parts answer `light_emission`, the light a cell emits by where it is
    /// (`IBlockExtension.hasDynamicLightEmission`); `light` is a cell's without an answer.
    pub dynamic_light: Option<bool>,
    /// Whether drops require the appropriate tool.
    pub requires_tool: Option<bool>,
    /// Surface friction; unset inherits the template.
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
    pub push_reaction: Option<PushReaction>,
    /// `false`: the block occludes nothing, so its neighbours' faces are drawn and light passes
    /// it (`BlockBehaviour.Properties.noOcclusion`); unset or `true`: as its template.
    pub occludes: Option<bool>,
    /// `false`: the breaking crack (`destroy_stage_0..9`) is not drawn on the block, as for a
    /// block broken by use; unset or `true`, it is drawn. Only the overlay: the break and the
    /// destroy-progress packets are vanilla's.
    pub destroy_overlay: Option<bool>,
    /// Vanilla's `NoteBlockInstrument`, or the template's when unset. Ordinary instruments are
    /// read from below a note block; head instruments are read from above.
    pub instrument: Option<NoteInstrument>,
    /// Whether lava can ignite this block (`BlockBehaviour.Properties.ignitedByLava`); unset
    /// inherits the template. The per-position `ignited_by_lava` hook still answers first.
    pub ignited_by_lava: Option<bool>,
    /// Whether this block can be replaced by placement and worldgen features
    /// (`BlockBehaviour.Properties.replaceable`); unset inherits the template.
    pub replaceable: Option<bool>,
    /// `true`: hide faces against another state of the same block (`same_block`); `false`:
    /// disable same-block face skipping (`never`); unset inherits the template's render rule.
    pub skip_same_block_faces: Option<bool>,
    /// Whether this block conducts redstone power (`BlockBehaviour.Properties.isRedstoneConductor`);
    /// unset inherits the template.
    pub redstone_conductor: Option<bool>,
}

/// PushReaction in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum PushReaction {
    /// Declaration option.
    PushPull,
    /// Declaration option.
    Push,
    /// Declaration option.
    Popped,
    /// Declaration option.
    Immoveable,
    /// Declaration option.
    IgnoreEntity,
}

/// RenderShape in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum RenderShape {
    /// Declaration option.
    Model,
    /// Declaration option.
    EntityblockAnimated,
    /// Declaration option.
    Invisible,
}

/// RandomTicks in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum RandomTicks {
    /// Every state (`true`), or none (`false`, for a template that ticks).
    All(bool),
    /// The states whose own state property `property` is one of `values`.
    States {
        /// State property name.
        property: String,
        /// Accepted state values.
        values: Vec<String>,
    },
}

/// BlockShapes in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: declaration drafts mirror the closed content schema and support record construction.
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockShapes {
    /// State property names selecting a shape, in tuple order.
    pub properties: Vec<String>,
    /// Comma-separated property-value tuples mapped to boxes in block units (one block is 1).
    pub values: BTreeMap<String, Vec<[f64; 6]>>,
    /// Boxes used when no tuple matches.
    pub default: Option<Vec<[f64; 6]>>,
}

/// Per-state light emission, overriding `BlockProperties::light`.
#[derive(Clone, Debug, PartialEq, Default)]
// exhaustive: declaration drafts mirror the closed content schema.
#[derive(horizon_mod_api_macros::Wire)]
pub struct StateLight {
    /// State property names selecting emission, in tuple order.
    pub properties: Vec<String>,
    /// Comma-separated property-value tuples mapped to emission from 0 to 15.
    pub values: BTreeMap<String, u8>,
    /// Emission for unmatched states; without it every state must match a tuple.
    pub default: Option<u8>,
}

/// Entity category selecting a load-time shape override.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// exhaustive: entity categories are the closed content schema vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum ShapeEntityKind {
    /// Dropped items.
    Item,
    /// Players.
    Player,
    /// Other living entities.
    Living,
    /// Non-living entities.
    Other,
}

/// A vanilla block's shape for one entity class in a [`VanillaBlockShapes`] declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum VanillaShape {
    /// Each state's own vanilla shape of the same channel (its collision shape, or its
    /// outline), intersected with this box in block units: `[minX,minY,minZ,maxX,maxY,maxZ]`.
    /// `[0,0,0,1,1,1]` cuts off whatever rises above or reaches outside the block's cell.
    Clip([f64; 6]),
    /// Boxes by state, the table a mod block's `BlockShapes` takes, selected by the vanilla
    /// block's own state properties.
    Table(BlockShapes),
}

/// Entity-context shapes for vanilla blocks: what `outline_context_shapes` and
/// `collision_context_shapes` are on a mod's own [`Block`], for blocks the mod does not own.
/// An unvalidated draft; content admission checks it as it checks a
/// `data/<id>/horizon/vanilla_block_shapes/<name>.json` file.
#[derive(Clone, Debug, PartialEq, Default)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct VanillaBlockShapes {
    /// Vanilla block identifiers, `minecraft:<path>`, each declared once.
    pub blocks: Vec<String>,
    /// Outline overrides for actual entity queries; omitted kinds keep vanilla's outline.
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
    /// Collision overrides for actual entity queries; omitted kinds keep vanilla's collision.
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
}

impl VanillaBlockShapes {
    /// Start an unvalidated declaration for these vanilla blocks; content admission checks them.
    pub fn new<I, S>(blocks: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            blocks: blocks.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }
}

/// BlockStateProperty in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockStateProperty {
    /// `false` and `true`, in vanilla's spelling.
    Boolean,
    /// A list of values, in the order the state space is built in.
    Enum {
        /// Allowed values in state order.
        values: Vec<String>,
    },
}

/// One effect entry in a block's `suspicious_stew_effects` (`SuspiciousStewEffects.Entry`).
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: declaration drafts mirror the closed content schema and support record construction.
#[derive(horizon_mod_api_macros::Wire)]
pub struct SuspiciousStewEffect {
    /// Mob effect identifier (e.g. `minecraft:night_vision` or `<mod>:<effect>`).
    pub id: String,
    /// Positive duration in ticks (`SuspiciousStewEffect::DEFAULT_DURATION` is `160`).
    pub duration: i32,
}

impl SuspiciousStewEffect {
    /// Vanilla's default suspicious stew effect duration in ticks (`SuspiciousStewEffects.DEFAULT_DURATION`).
    pub const DEFAULT_DURATION: i32 = 160;

    /// Construct a suspicious stew effect entry with an explicit duration in ticks.
    pub fn new(id: impl Into<String>, duration: i32) -> Self {
        Self {
            id: id.into(),
            duration,
        }
    }
}

/// An unvalidated draft; `Content::declare` validates it at load.
/// Refused drafts are reported by the content admission path as
/// `native blocks and items of <namespace>: <reason>`, without admitting part of that namespace.
/// `Default` and [`Block::new`] leave out what a content file leaves out: every field is empty
/// except `item` and `use_block_description_prefix`, true, as in a file.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Block {
    /// `<mod id>:<path>`.
    pub id: String,
    /// The vanilla block it copies, `minecraft:<path>`.
    pub template: String,
    /// properties.
    pub properties: BlockProperties,
    /// Per-state emission, taking precedence over `properties.light`.
    /// Defaults to `None`, leaving uniform or template light unchanged.
    pub state_light: Option<StateLight>,
    /// shapes.
    pub shapes: Option<BlockShapes>,
    /// collision shapes.
    pub collision_shapes: Option<BlockShapes>,
    /// Outline overrides for actual entity queries; omitted kinds use the default.
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    /// Collision overrides for actual entity queries; omitted kinds use the default.
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    /// Ray-face override, without replacing the outline hit point or creating a hit.
    pub interaction_shapes: Option<BlockShapes>,
    /// State properties of its own, which its template does not have.
    pub state_properties: BTreeMap<String, BlockStateProperty>,
    /// State properties overlaid on the template default.
    pub default_state: BTreeMap<String, String>,
    /// Also add a block item with the same id; true unless set false, as in a file.
    pub item: bool,
    /// Name the block's item by the block's translation key (`block.<namespace>.<path>`),
    /// true unless set false, as in a file (`Item.Properties.useBlockDescriptionPrefix`).
    /// When false, the item uses its own key (`item.<namespace>.<path>`). Needs `item` true;
    /// a `minecraft:item_name` in `components` wins either way.
    pub use_block_description_prefix: bool,
    /// The sound event a fence gate plays opening, instead of its wood's
    /// (`WoodType.fenceGateOpen`); needs a `*_fence_gate` template.
    pub open_sound: Option<String>,
    /// The sound event a fence gate plays closing (`WoodType.fenceGateClose`).
    pub close_sound: Option<String>,
    /// The item this block is, for pick-block and `Block.asItem`, when
    /// it is not a block item of its own: an item of this mod (a bare name is
    /// this mod's) or a vanilla one (`minecraft:<path>`), checked to exist when
    /// the content loads. Needs `item` false.
    pub block_item: Option<String>,
    /// The item pick-block takes from this block (`getCloneItemStack`), when it is not
    /// the block's item: a mature crop picks its seed. An item of this mod (a bare name is
    /// this mod's) or a vanilla one (`minecraft:<path>`), checked to exist when the content
    /// loads. Absent is the block's item.
    pub pick_item: Option<String>,
    /// Its item's component patch: `Some(tag)` sets a component, `None` removes it.
    /// Component names do not include the removal prefix `!`; repeated IDs are refused.
    pub components: Vec<(String, Option<crate::Tag>)>,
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
    /// The block this item's wall placement uses (`StandingAndWallBlockItem.wallBlock`):
    /// a distinct block of this mod with `item` false and no item overrides. A bare name
    /// is this mod's. Signs need their matching wall form and inherit the template's if unset.
    pub wall_block: Option<String>,
    /// Direction from the primary block to its support: `"down"` for a floor (default),
    /// `"up"` for a ceiling. Requires `wall_block`; signs use their template's direction.
    pub attachment_direction: Option<String>,
    /// A sign's new text colour (`SignBlockEntity.createDefaultSignText`): a `DyeColor` name,
    /// black when unset. Applies to a sign when it is placed, front and back.
    pub sign_text_color: Option<String>,
    /// Whether a new sign's text glows, false when unset.
    pub sign_text_glow: Option<bool>,
    /// The block farmland turns into: one of this mod's (a bare name is this mod's) or a
    /// vanilla one (`minecraft:<path>`); the template's base when unset.
    pub base_block: Option<String>,
    /// Whether this block uses scaffolding-style collision (stand on top when above and not
    /// descending; climb up and descend through like vanilla scaffolding).
    pub scaffolding_collision: bool,
    /// Whether its block entity publishes its outline and collision ([`crate::BlockEntityShapes`],
    /// `BlockEntityRef::set_shapes`); the declared shapes stand until it does. A block entity type
    /// must own the block, or the mod is refused at load.
    pub shapes_from_block_entity: bool,
    /// Suspicious stew effects supplied by this block (`SuspiciousEffectHolder`), in list order.
    /// Used by brown mooshroom feeding, client interaction prediction, and creative inventory
    /// suspicious stew variants.
    pub suspicious_stew_effects: Vec<SuspiciousStewEffect>,
}

/// Rarity in a load-time content declaration.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: these variants are the closed content declaration vocabulary.
#[derive(horizon_mod_api_macros::Wire)]
pub enum Rarity {
    /// Declaration option.
    Common,
    /// Declaration option.
    Uncommon,
    /// Declaration option.
    Rare,
    /// Declaration option.
    Epic,
}

/// An unvalidated draft; `Content::declare` validates it at load.
/// Refused drafts are reported by the content admission path as
/// `native blocks and items of <namespace>: <reason>`, without admitting part of that namespace.
#[derive(Clone, Debug, PartialEq, Default)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Item {
    /// Identifier in the declaring mod's namespace.
    pub id: String,
    /// The vanilla item it copies, `minecraft:<path>`.
    pub template: String,
    /// Maximum stack size, validated as 1 to 99 at admission.
    pub max_stack_size: Option<u8>,
    /// Rarity overriding the template's.
    pub rarity: Option<Rarity>,
    /// A component patch over the template: `Some(tag)` sets, `None` removes.
    /// Component names are namespaced identifiers, without a removal prefix `!`; repeated IDs are refused.
    pub components: Vec<(String, Option<crate::Tag>)>,
    /// What it leaves in the crafting grid (`Item.Properties.craftRemainder`):
    /// a vanilla item (`minecraft:<path>`) or one of the mod's own (a bare name is the mod's).
    pub crafting_remainder: Option<String>,
    /// The block placed by this item, if any: one of this mod's (a bare name is this mod's)
    /// or a vanilla one (`minecraft:<path>`).
    pub block: Option<String>,
    /// The arm pose a humanoid takes holding it, in place of vanilla's (`ArmPose`).
    pub arm_pose: Option<ArmPose>,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            id: String::new(),
            template: String::new(),
            properties: BlockProperties::default(),
            state_light: None,
            shapes: None,
            collision_shapes: None,
            outline_context_shapes: BTreeMap::new(),
            collision_context_shapes: BTreeMap::new(),
            interaction_shapes: None,
            state_properties: BTreeMap::new(),
            default_state: BTreeMap::new(),
            item: true,
            use_block_description_prefix: true,
            open_sound: None,
            close_sound: None,
            block_item: None,
            pick_item: None,
            components: Vec::new(),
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
        }
    }
}
impl Block {
    /// Whether to add a block item with the same identifier; a block has one unless told not to.
    pub fn with_item(mut self, item: bool) -> Self {
        self.item = item;
        self
    }
    /// Start an unvalidated declaration request; content admission checks both identifiers.
    pub fn new(id: impl Into<String>, template: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            template: template.into(),
            ..Self::default()
        }
    }
}
impl Item {
    /// Start an unvalidated declaration request; content admission checks both identifiers.
    pub fn new(id: impl Into<String>, template: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            template: template.into(),
            ..Self::default()
        }
    }
}
