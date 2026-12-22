//! Behaviour tables built once from the pinned client resources.
use super::{
    Behaviours, GameplayStateSource, HotTags,
    classes::{Class, ClassSet, Interface},
    states::{BlockId, PropKey, StateTable},
};
use crate::{
    collision::CachedCollisionRegistry,
    compression::invalid,
    fluid::{FluidBlockBindings, FluidKind, FluidState},
    registry::{BlockRegistry, BlockStateId, BlockTableFile},
    worldgen::tags::TagDefinitions,
};
pub(crate) use cache::keyed as keyed_snapshots;
use horizon_core::fast_hash::FxHashMap;
use horizon_core::geometry::{Aabb, Direction, ShapeOp, Vec3, VoxelShape};
use horizon_core::interned_table::{Interned, InternedBuilder, InternedTable};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};
#[path = "data/cache.rs"]
mod cache;
pub(super) use cache::set_dir as set_cache_dir;
pub use cache::shared as snapshots;

/// Per-state flags read from vanilla accessors over an empty level.
pub mod state_flags {
    pub const SOLID: u32 = 1;
    pub const AIR: u32 = 1 << 1;
    pub const CONDUCTOR: u32 = 1 << 2;
    pub const SIGNAL_SOURCE: u32 = 1 << 3;
    pub const ANALOG_OUTPUT: u32 = 1 << 4;
    pub const COLLISION_EMPTY: u32 = 1 << 5;
    pub const SUFFOCATING: u32 = 1 << 6;
    pub const REPLACEABLE: u32 = 1 << 7;
    pub const RANDOM_TICKS: u32 = 1 << 8;
    pub const SOLID_RENDER: u32 = 1 << 9;
    pub const LIQUID: u32 = 1 << 10;
    pub const BLOCK_ENTITY: u32 = 1 << 11;
    pub const IGNITED_BY_LAVA: u32 = 1 << 12;
    pub const CAN_OCCLUDE: u32 = 1 << 13;
    pub const FULL_COLLISION: u32 = 1 << 14;
    pub const SKYLIGHT_DOWN: u32 = 1 << 15;
    pub const REQUIRES_TOOL: u32 = 1 << 16;
    pub const SHAPE_OCCLUSION: u32 = 1 << 17;

    /// The gameplay export supplies these bits alongside the behaviour table's low seven.
    pub const GAMEPLAY: [(&str, u32); 11] = [
        ("replaceable", REPLACEABLE),
        ("random_ticks", RANDOM_TICKS),
        ("solid_render", SOLID_RENDER),
        ("liquid", LIQUID),
        ("block_entity", BLOCK_ENTITY),
        ("ignited_by_lava", IGNITED_BY_LAVA),
        ("can_occlude", CAN_OCCLUDE),
        ("full_collision", FULL_COLLISION),
        ("skylight_down", SKYLIGHT_DOWN),
        ("requires_tool", REQUIRES_TOOL),
        ("shape_occlusion", SHAPE_OCCLUSION),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushReaction {
    PushPull,
    Push,
    Popped,
    Immoveable,
    IgnoreEntity,
}

#[derive(Clone, Debug)]
pub struct StateFacts {
    pub flags: u32,
    /// isFaceSturdy bits: support type (FULL, CENTER, RIGID) * 6 + direction.
    pub sturdy: u32,
    /// getSignal / getDirectSignal over an empty level, 4 bits per direction.
    pub weak: u32,
    pub strong: u32,
    pub fluid: FluidState,
    pub emission: u8,
    pub dampening: u8,
    pub hardness: f32,
    /// Original properties reaction, retained when a reload removes an override.
    pub push: PushReaction,
    pub instrument: u8,
    /// Index into `Behaviours::shapes`, or -1 for an uncached (dynamic) shape.
    pub shape: i32,
}

impl Interned for StateFacts {
    type Key = (u32, u32, u32, u32, FluidState, [u8; 4], u32, i32);
    fn key(&self) -> Self::Key {
        // Every field is named, so a field added to the row is a compile error
        // here until it is part of the key.
        let Self {
            flags,
            sturdy,
            weak,
            strong,
            fluid,
            emission,
            dampening,
            hardness,
            push,
            instrument,
            shape,
        } = self;
        (
            *flags,
            *sturdy,
            *weak,
            *strong,
            *fluid,
            [*emission, *dampening, *push as u8, *instrument],
            hardness.to_bits(),
            *shape,
        )
    }
}

#[derive(Clone, Debug)]
pub struct SetType {
    pub name: Box<str>,
    pub can_open_by_hand: bool,
    pub can_open_by_wind_charge: bool,
    pub arrows: bool,
    /// true: MOBS sensitivity (living entities only); false: EVERYTHING.
    pub mobs_only: bool,
    pub door_open: Arc<str>,
    pub door_close: Arc<str>,
    pub trapdoor_open: Arc<str>,
    pub trapdoor_close: Arc<str>,
    pub plate_on: Arc<str>,
    pub plate_off: Arc<str>,
    pub button_on: Arc<str>,
    pub button_off: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct Sounds {
    pub volume: f32,
    pub pitch: f32,
    pub place: Arc<str>,
    pub break_: Arc<str>,
    pub fall: Arc<str>,
}

/// Precomputed queries over one cached collision shape.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShapeInfo {
    /// `Block.isFaceFull(shape, direction)` per direction bit.
    pub full_faces: u8,
    /// `!shape.getFaceShape(direction).isEmpty()` per direction bit.
    pub nonempty_faces: u8,
    /// WallBlock `isCovered(shape.getFaceShape(DOWN), test)` for the post (bit 0)
    /// and the north/east/south/west wall tests (bits 1..=4).
    pub wall_cover: u8,
}

pub(crate) fn analyse_shape(shape: &VoxelShape) -> io::Result<ShapeInfo> {
    let err = |e: horizon_core::geometry::ShapeError| invalid(e.to_string());
    let mut info = ShapeInfo::default();
    let block = VoxelShape::block();
    // The faces are not kept on the shape: only these facts are.
    for direction in Direction::ALL {
        let face = shape.face_shape_transient(direction).map_err(err)?;
        if !block.join_is_not_empty(&face, ShapeOp::XOR).map_err(err)? {
            info.full_faces |= 1 << direction as u8;
        }
        if !face.is_empty() {
            info.nonempty_faces |= 1 << direction as u8;
        }
    }
    let above = shape.face_shape_transient(Direction::Down).map_err(err)?;
    let px = |v: f64| v / 16.0;
    let tests = [
        (7.0, 7.0, 9.0, 9.0),
        (7.0, 0.0, 9.0, 9.0),
        (7.0, 7.0, 16.0, 9.0),
        (7.0, 7.0, 9.0, 16.0),
        (0.0, 7.0, 9.0, 9.0),
    ];
    for (bit, (x0, z0, x1, z1)) in tests.into_iter().enumerate() {
        let test = VoxelShape::from_box(Aabb::new(
            Vec3::new(px(x0), 0.0, px(z0)),
            Vec3::new(px(x1), 1.0, px(z1)),
        ))
        .map_err(err)?;
        if !test
            .join_is_not_empty(&above, ShapeOp::ONLY_FIRST)
            .map_err(err)?
        {
            info.wall_cover |= 1 << bit;
        }
    }
    Ok(info)
}

/// Fluid tags as masks over `FluidKind::mask`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FluidTags {
    pub water: u8,
    pub lava: u8,
    pub supports_frogspawn: u8,
    pub supports_lily_pad: u8,
    pub supports_sugar_cane_adjacently: u8,
    pub bubble_column_can_occupy: u8,
}

/// A set of blocks (a resolved block tag).
#[derive(Clone, Debug, Default)]
pub struct BlockSet(Vec<u64>);
impl BlockSet {
    pub fn with_capacity(blocks: usize) -> Self {
        Self(vec![0; blocks.div_ceil(64)])
    }
    pub fn insert(&mut self, block: BlockId) {
        let i = block.0 as usize;
        if i / 64 >= self.0.len() {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }
    pub fn contains(&self, block: BlockId) -> bool {
        let i = block.0 as usize;
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
}

#[derive(Clone, Debug)]
pub struct BlockData {
    pub class: Class,
    /// Recognised classes of the Java class chain, most derived first; ported
    /// overrides dispatch along it so `super` calls reach the next override.
    pub chain: Vec<Class>,
    pub classes: ClassSet,
    pub interfaces: u16,
    pub set_type: Option<Arc<SetType>>,
    pub gate_open: Option<Arc<str>>,
    pub gate_close: Option<Arc<str>>,
    pub open_sound: Option<Arc<str>>,
    pub close_sound: Option<Arc<str>>,
    pub ticks_to_stay_pressed: i32,
    pub max_weight: i32,
    /// Block-valued configuration: concrete (powder), fruit (stems), potted
    /// content, dead coral, stair base, candle (candle cakes), required nylium.
    pub link: Option<BlockId>,
    /// Second block link: attached stem (stems) or stem (attached stems).
    pub link2: Option<BlockId>,
    /// Support blocks (stems, plants); a content mod's connecting block's
    /// `connects_to` (a `PipeBlock` alone in its chain).
    pub support_tag: Option<Arc<BlockSet>>,
    pub support_tag2: Option<Arc<BlockSet>>,
    pub feature: Option<Arc<str>>,
    pub grow_probability: f64,
    pub growth_direction: Direction,
    /// Declared head/body pair for a custom growing-plant family.
    pub growing_plant_head: Option<BlockId>,
    pub growing_plant_body: Option<BlockId>,
    pub growing_plant_kelp: bool,
    pub schedule_fluid_ticks: bool,
    /// Declared boolean `waterlogged` property from a content mod: copies source water
    /// on default placement and schedules water ticks on default shape updates.
    pub declared_waterlogged: bool,
    pub weather: u8,
    pub ignite_odds: i32,
    pub burn_odds: i32,
    pub sounds: Arc<Sounds>,
    pub item: Arc<str>,
    pub dynamic_shape: bool,
    /// `BlockBehaviour.Properties.noLootTable()` (26.3: `BlockBehaviour.drops`
    /// is `Optional.empty()`): destroying or dropping the block asks for no
    /// loot table and drops nothing.
    pub no_loot: bool,
}
impl BlockData {
    pub fn is(&self, class: Class) -> bool {
        self.class == class || self.classes.contains(class)
    }
    pub fn implements(&self, interface: Interface) -> bool {
        self.interfaces & interface.mask() != 0
    }
}

/// Vanilla 26.3 blocks built with `BlockBehaviour.Properties.noLootTable()`:
/// their `BlockBehaviour.drops` is `Optional.empty()`, so `BlockBehaviour.getDrops`
/// returns an empty list without consulting the loot-table registry.
fn is_no_loot_block(name: &str) -> bool {
    matches!(
        name,
        "minecraft:air"
            | "minecraft:bedrock"
            | "minecraft:water"
            | "minecraft:lava"
            | "minecraft:piston_head"
            | "minecraft:moving_piston"
            | "minecraft:end_portal"
            | "minecraft:end_portal_frame"
            | "minecraft:command_block"
            | "minecraft:barrier"
            | "minecraft:light"
            | "minecraft:end_gateway"
            | "minecraft:repeating_command_block"
            | "minecraft:chain_command_block"
            | "minecraft:structure_void"
            | "minecraft:void_air"
            | "minecraft:cave_air"
            | "minecraft:bubble_column"
            | "minecraft:structure_block"
            | "minecraft:jigsaw"
            | "minecraft:test_block"
            | "minecraft:test_instance_block"
    )
}

/// Item-to-block placement bindings (BlockItem and its subclasses).
#[derive(Clone, Debug)]
pub struct ItemBinding {
    pub block: BlockId,
    pub wall_block: Option<BlockId>,
    /// StandingAndWallBlockItem.attachmentDirection (DOWN for torches/signs, UP for hanging signs).
    pub attachment: Option<Direction>,
    pub kind: ItemKind,
    /// GameMasterBlockItem (command/structure/jigsaw blocks): only placeable
    /// by players that can use game master blocks.
    pub game_master: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Block,
    DoubleHigh,
    StandingAndWall,
    Scaffolding,
    PlaceOnWater,
    HangingSign,
    SolidBucket,
    Other,
}

macro_rules! named_blocks {
    ($($field:ident = $name:literal,)*) => {
        /// Blocks referenced by identity in vanilla code (`Blocks.X`).
        #[derive(Clone, Copy, Debug)]
        pub struct Named { $(pub $field: BlockId,)* }
        impl Named {
            pub(super) fn resolve(table: &StateTable) -> io::Result<Self> {
                Ok(Self { $($field: table.block_by_name(concat!("minecraft:", $name)).ok_or_else(|| invalid(concat!("missing block ", $name)))?,)* })
            }
        }
    };
}
named_blocks! {
    air = "air",
    cave_air = "cave_air",
    void_air = "void_air",
    water = "water",
    lava = "lava",
    stone = "stone",
    cobblestone = "cobblestone",
    obsidian = "obsidian",
    basalt = "basalt",
    soul_soil = "soul_soil",
    wither_skeleton_skull = "wither_skeleton_skull",
    wither_skeleton_wall_skull = "wither_skeleton_wall_skull",
    blue_ice = "blue_ice",
    ice = "ice",
    frosted_ice = "frosted_ice",
    snow = "snow",
    snow_block = "snow_block",
    powder_snow = "powder_snow",
    dirt = "dirt",
    grass_block = "grass_block",
    mycelium = "mycelium",
    podzol = "podzol",
    farmland = "farmland",
    dirt_path = "dirt_path",
    mud = "mud",
    clay = "clay",
    sponge = "sponge",
    wet_sponge = "wet_sponge",
    fire = "fire",
    soul_fire = "soul_fire",
    redstone_wire = "redstone_wire",
    comparator = "comparator",
    repeater = "repeater",
    redstone_torch = "redstone_torch",
    redstone_wall_torch = "redstone_wall_torch",
    redstone_block = "redstone_block",
    redstone_lamp = "redstone_lamp",
    observer = "observer",
    piston = "piston",
    sticky_piston = "sticky_piston",
    piston_head = "piston_head",
    moving_piston = "moving_piston",
    tnt = "tnt",
    magma_block = "magma_block",
    soul_sand = "soul_sand",
    bubble_column = "bubble_column",
    kelp = "kelp",
    kelp_plant = "kelp_plant",
    seagrass = "seagrass",
    tall_seagrass = "tall_seagrass",
    cactus = "cactus",
    cactus_flower = "cactus_flower",
    sugar_cane = "sugar_cane",
    bamboo = "bamboo",
    bamboo_sapling = "bamboo_sapling",
    scaffolding = "scaffolding",
    melon = "melon",
    pumpkin = "pumpkin",
    carved_pumpkin = "carved_pumpkin",
    jack_o_lantern = "jack_o_lantern",
    barrier = "barrier",
    cake = "cake",
    flower_pot = "flower_pot",
    cauldron = "cauldron",
    water_cauldron = "water_cauldron",
    lava_cauldron = "lava_cauldron",
    powder_snow_cauldron = "powder_snow_cauldron",
    dragon_egg = "dragon_egg",
    tripwire = "tripwire",
    tripwire_hook = "tripwire_hook",
    slime_block = "slime_block",
    honey_block = "honey_block",
    hopper = "hopper",
    note_block = "note_block",
    chorus_plant = "chorus_plant",
    chorus_flower = "chorus_flower",
    end_stone = "end_stone",
    vine = "vine",
    lily_pad = "lily_pad",
    small_dripleaf = "small_dripleaf",
    big_dripleaf = "big_dripleaf",
    big_dripleaf_stem = "big_dripleaf_stem",
    pointed_dripstone = "pointed_dripstone",
    ladder = "ladder",
    sweet_berry_bush = "sweet_berry_bush",
    torchflower = "torchflower",
    pitcher_plant = "pitcher_plant",
    pitcher_crop = "pitcher_crop",
    short_grass = "short_grass",
    tall_grass = "tall_grass",
    fern = "fern",
    large_fern = "large_fern",
    dead_bush = "dead_bush",
    netherrack = "netherrack",
    soul_campfire = "soul_campfire",
    campfire = "campfire",
    light = "light",
    sculk_sensor = "sculk_sensor",
    calibrated_sculk_sensor = "calibrated_sculk_sensor",
    sculk_shrieker = "sculk_shrieker",
    sculk_catalyst = "sculk_catalyst",
    sculk = "sculk",
    sculk_vein = "sculk_vein",
    lectern = "lectern",
    target = "target",
    daylight_detector = "daylight_detector",
    lever = "lever",
    beehive = "beehive",
    bee_nest = "bee_nest",
    composter = "composter",
    respawn_anchor = "respawn_anchor",
    end_portal_frame = "end_portal_frame",
    crafter = "crafter",
    copper_bulb = "copper_bulb",
    glow_lichen = "glow_lichen",
    hanging_roots = "hanging_roots",
    mangrove_roots = "mangrove_roots",
    big_dripleaf_fallback = "big_dripleaf",
    nether_portal = "nether_portal",
    chain_command_block = "chain_command_block",
    frogspawn = "frogspawn",
    turtle_egg = "turtle_egg",
    sniffer_egg = "sniffer_egg",
    sea_pickle = "sea_pickle",
    coarse_dirt = "coarse_dirt",
    rooted_dirt = "rooted_dirt",
    crimson_nylium = "crimson_nylium",
    warped_nylium = "warped_nylium",
}

macro_rules! tags {
    ($($field:ident = $name:literal,)*) => {
        /// Block tags consulted by ported behaviour.
        #[derive(Clone, Debug, Default)]
        pub struct Tags { $(pub $field: Arc<BlockSet>,)* }
        impl Tags {
            pub(super) fn resolve(all: &HashMap<String, Arc<BlockSet>>) -> Self {
                Self { $($field: all.get(concat!("minecraft:", $name)).cloned().unwrap_or_default(),)* }
            }
        }
    };
}
tags! {
    leaves = "leaves",
    logs = "logs",
    prevents_nearby_leaf_decay = "prevents_nearby_leaf_decay",
    walls = "walls",
    fences = "fences",
    wooden_fences = "wooden_fences",
    fence_gates = "fence_gates",
    stairs = "stairs",
    slabs = "slabs",
    doors = "doors",
    trapdoors = "trapdoors",
    rails = "rails",
    beds = "beds",
    wall_post_override = "wall_post_override",
    wall_side_shape_override = "wall_side_shape_override",
    replaceable = "replaceable",
    dirt = "dirt",
    sand = "sand",
    ice = "ice",
    snow = "snow",
    soul_fire_base_blocks = "soul_fire_base_blocks",
    washed_away_by_fluids = "washed_away_by_fluids",
    blocks_fluid_flow = "blocks_fluid_flow",
    blocks_motion = "blocks_motion",
    unstable_bottom_center = "unstable_bottom_center",
    cannot_support_snow_layer = "cannot_support_snow_layer",
    support_override_snow_layer = "support_override_snow_layer",
    maintains_farmland = "maintains_farmland",
    supports_vegetation = "supports_vegetation",
    supports_crops = "supports_crops",
    supports_cactus = "supports_cactus",
    supports_sugar_cane = "supports_sugar_cane",
    supports_sugar_cane_adjacently = "supports_sugar_cane_adjacently",
    supports_bamboo = "supports_bamboo",
    supports_cocoa = "supports_cocoa",
    supports_azalea = "supports_azalea",
    supports_dry_vegetation = "supports_dry_vegetation",
    supports_nether_sprouts = "supports_nether_sprouts",
    supports_nether_wart = "supports_nether_wart",
    supports_wither_rose = "supports_wither_rose",
    supports_lily_pad = "supports_lily_pad",
    supports_frogspawn = "supports_frogspawn",
    supports_big_dripleaf = "supports_big_dripleaf",
    supports_small_dripleaf = "supports_small_dripleaf",
    supports_mangrove_propagule = "supports_mangrove_propagule",
    supports_hanging_mangrove_propagule = "supports_hanging_mangrove_propagule",
    supports_chorus_plant = "supports_chorus_plant",
    supports_chorus_flower = "supports_chorus_flower",
    support_override_cactus_flower = "support_override_cactus_flower",
    cannot_support_seagrass = "cannot_support_seagrass",
    cannot_support_kelp = "cannot_support_kelp",
    overrides_mushroom_light_requirement = "overrides_mushroom_light_requirement",
    enables_bubble_column_push_up = "enables_bubble_column_push_up",
    enables_bubble_column_drag_down = "enables_bubble_column_drag_down",
    shulker_boxes = "shulker_boxes",
    pale_oak_logs = "pale_oak_logs",
    convertible_to_mud = "convertible_to_mud",
    grows_crops = "grows_crops",
    candles = "candles",
    candle_cakes = "candle_cakes",
    campfires = "campfires",
    buttons = "buttons",
    pressure_plates = "pressure_plates",
    wool = "wool",
    crops = "crops",
    small_flowers = "small_flowers",
    flowers = "flowers",
    saplings = "saplings",
    anvil = "anvil",
    lanterns = "lanterns",
    climbable = "climbable",
    nylium = "nylium",
    mushroom_grow_block = "mushroom_grow_block",
    guarded_by_piglins = "guarded_by_piglins",
    copper = "copper",
    copper_chests = "copper_chests",
    copper_golem_statues = "copper_golem_statues",
    jukebox_containers = "jukebox_containers",
}

/// Property keys interned at load.
macro_rules! props {
    ($($field:ident = $name:literal,)*) => {
        #[derive(Clone, Copy, Debug)]
        pub struct Props { $(pub $field: PropKey,)* }
        impl Props {
            pub(super) fn resolve(table: &mut StateTable) -> Self {
                Self { $($field: table.key($name),)* }
            }
        }
    };
}
props! {
    waterlogged = "waterlogged",
    facing = "facing",
    half = "half",
    shape = "shape",
    open = "open",
    powered = "powered",
    hinge = "hinge",
    in_wall = "in_wall",
    axis = "axis",
    age = "age",
    level = "level",
    layers = "layers",
    snowy = "snowy",
    north = "north",
    south = "south",
    east = "east",
    west = "west",
    up = "up",
    down = "down",
    distance = "distance",
    persistent = "persistent",
    moisture = "moisture",
    face = "face",
    lit = "lit",
    power = "power",
    delay = "delay",
    locked = "locked",
    mode = "mode",
    triggered = "triggered",
    extended = "extended",
    kind = "type",
    part = "part",
    occupied = "occupied",
    hanging = "hanging",
    attached = "attached",
    candles = "candles",
    pickles = "pickles",
    eggs = "eggs",
    hatch = "hatch",
    note = "note",
    instrument = "instrument",
    bites = "bites",
    rotation = "rotation",
    stage = "stage",
    leaves = "leaves",
    bottom = "bottom",
    falling = "falling",
    drag = "drag",
    tilt = "tilt",
    attachment = "attachment",
    vertical_direction = "vertical_direction",
    thickness = "thickness",
    berries = "berries",
    flower_amount = "flower_amount",
    segment_amount = "segment_amount",
    charges = "charges",
    eye = "eye",
    has_bottle_0 = "has_bottle_0",
    disarmed = "disarmed",
    inverted = "inverted",
    enabled = "enabled",
    conditional = "conditional",
    short = "short",
    unstable = "unstable",
    tip = "tip",
    honey_level = "honey_level",
    bloom = "bloom",
    natural = "natural",
    creaking_heart_state = "creaking_heart_state",
    cracked = "cracked",
    has_book = "has_book",
    has_record = "has_record",
    playlist_mode = "playlist_mode",
    signal_fire = "signal_fire",
    orientation = "orientation",
    crafting = "crafting",
    side_chain = "side_chain",
    slot_0_occupied = "slot_0_occupied",
    slot_1_occupied = "slot_1_occupied",
    slot_2_occupied = "slot_2_occupied",
    slot_3_occupied = "slot_3_occupied",
    slot_4_occupied = "slot_4_occupied",
    slot_5_occupied = "slot_5_occupied",
    copper_golem_pose = "copper_golem_pose",
    sculk_sensor_phase = "sculk_sensor_phase",
    shrieking = "shrieking",
    can_summon = "can_summon",
    potent_sulfur_state = "potent_sulfur_state",
}

fn fail(message: &str) -> io::Error {
    invalid(message)
}

fn interned(cache: &mut FxHashMap<String, Arc<str>>, text: &str) -> Arc<str> {
    if let Some(hit) = cache.get(text) {
        return hit.clone();
    }
    let value: Arc<str> = Arc::from(text);
    cache.insert(text.to_owned(), value.clone());
    value
}

fn set_type(value: &Value, cache: &mut FxHashMap<String, Arc<str>>) -> Option<SetType> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
    Some(SetType {
        // 26.4's BlockSetType record has no name component (a blockSoundSet
        // key instead); nothing reads the name.
        name: value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        can_open_by_hand: value.get("canOpenByHand")?.as_bool()?,
        can_open_by_wind_charge: value.get("canOpenByWindCharge")?.as_bool()?,
        arrows: value.get("canButtonBeActivatedByArrows")?.as_bool()?,
        mobs_only: value.get("pressurePlateSensitivity")?.as_str()? == "MOBS",
        door_open: interned(cache, text("doorOpen")),
        door_close: interned(cache, text("doorClose")),
        trapdoor_open: interned(cache, text("trapdoorOpen")),
        trapdoor_close: interned(cache, text("trapdoorClose")),
        plate_on: interned(cache, text("pressurePlateClickOn")),
        plate_off: interned(cache, text("pressurePlateClickOff")),
        button_on: interned(cache, text("buttonClickOn")),
        button_off: interned(cache, text("buttonClickOff")),
    })
}

/// Build the block-state registry from the resources' `facts.json` (the
/// same source the native client uses): the cache folder's snapshot when it
/// matches the file and this build, the streamed JSON otherwise.
pub fn load_registry(root: &Path) -> io::Result<BlockRegistry> {
    Ok(load_registry_with_flags(root)?.0)
}

/// [`load_registry`] with each state's `(air, fluid)` columns.
pub fn load_registry_with_flags(root: &Path) -> io::Result<(BlockRegistry, Vec<(bool, bool)>)> {
    if let Some(cached) = cache::load_registry(root) {
        return Ok(cached);
    }
    // Read whole, then parsed from the slice: see `BlockRegistry::from_facts_json_bytes`.
    let loaded = BlockRegistry::from_facts_json_bytes(&fs::read(root.join("facts.json"))?)?;
    cache::store_registry(root, &loaded.0, &loaded.1);
    Ok(loaded)
}

/// A state's fluid as the behaviour exporter writes it: `FLUID.getId` in 26.4's registry, where
/// water and lava are one entry for all their levels, the amount and `FlowingFluid.isFalling`. A
/// source is full and not falling (`isFalling`: not a source, amount 8).
fn exported_fluid(id: i64, amount: u8, falling: bool) -> Option<FluidState> {
    let kind = FluidKind::from_registry_id(u8::try_from(id).ok()?, amount == 8 && !falling)?;
    Some(FluidState::new(kind, amount, falling))
}

pub(super) fn load(registry: &BlockRegistry, root: &Path) -> io::Result<Behaviours> {
    cached(registry, root, || load_uncached(registry, root))
}

/// [`load`] with `block-behaviours.json` already parsed by the caller.
pub(super) fn load_with_behaviour_json(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        build_with_behaviour_json(registry, root, behaviour)
    })
}

/// [`load`] with the client's typed gameplay projection. The snapshot is
/// still tried first: on a hit the projection is not needed.
pub(super) fn load_with_gameplay<G: GameplayStateSource>(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    gameplay_states: &[G],
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        build_with_gameplay(registry, root, behaviour, gameplay_states, None)
    })
}

/// [`load`] with the collision shapes already read by the caller: the game's
/// collision registry resolved `cached-collision.nbt` before this load.
pub(super) fn load_with_shapes(
    registry: &BlockRegistry,
    root: &Path,
    shapes: &CachedCollisionRegistry<'_>,
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        let behaviour = crate::json_file::read(&root.join("block-behaviours.json"))?;
        build_with_behaviour_json_and_shapes(registry, root, &behaviour, Some(shapes))
    })
}

/// [`load_with_gameplay`] with the collision shapes already read by the caller.
pub(super) fn load_with_gameplay_and_shapes<G: GameplayStateSource>(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    gameplay_states: &[G],
    shapes: &CachedCollisionRegistry<'_>,
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        build_with_gameplay(registry, root, behaviour, gameplay_states, Some(shapes))
    })
}

/// The snapshot when it matches, else `build` and refresh the snapshot.
fn cached(
    registry: &BlockRegistry,
    root: &Path,
    build: impl FnOnce() -> io::Result<Behaviours>,
) -> io::Result<Behaviours> {
    if let Some(behaviours) = cache::load(registry, root) {
        return Ok(behaviours);
    }
    let behaviours = build()?;
    cache::store(registry, root, &behaviours);
    Ok(behaviours)
}

fn load_uncached(registry: &BlockRegistry, root: &Path) -> io::Result<Behaviours> {
    let behaviour = crate::json_file::read(&root.join("block-behaviours.json"))?;
    build_with_behaviour_json(registry, root, &behaviour)
}

fn build_with_behaviour_json(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
) -> io::Result<Behaviours> {
    build_with_behaviour_json_and_shapes(registry, root, behaviour, None)
}

fn build_with_behaviour_json_and_shapes(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    shapes: Option<&CachedCollisionRegistry<'_>>,
) -> io::Result<Behaviours> {
    crate::gameplay_facts::with_states(root, false, |states| {
        build_with_gameplay(registry, root, behaviour, states, shapes)
    })
}

/// A fingerprint of a shape's boxes (order-independent): shapes `same_identity` joins
/// fingerprint alike, and lookalikes only share a bucket to be told apart there, so the
/// dedup in `build_with_gameplay` assigns ids exactly as the linear scan did.
fn shape_fingerprint(shape: &VoxelShape) -> u64 {
    use horizon_core::geometry::Axis;
    let mut boxes: Vec<u64> = shape
        .boxes()
        .iter()
        .map(|b| {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for axis in [Axis::X, Axis::Y, Axis::Z] {
                for value in [b.min(axis), b.max(axis)] {
                    hash ^= value.to_bits();
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
            hash
        })
        .collect();
    boxes.sort_unstable();
    let mut hash = (boxes.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for value in boxes {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn build_with_gameplay<G: GameplayStateSource>(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    gameplay_states: &[G],
    shared_shapes: Option<&CachedCollisionRegistry<'_>>,
) -> io::Result<Behaviours> {
    let mut table = StateTable::new(registry)?;
    let props = Props::resolve(&mut table);
    let named = Named::resolve(&table)?;
    let blocks_json = behaviour["blocks"]
        .as_array()
        .ok_or_else(|| fail("missing behaviour blocks"))?;
    let states_json = behaviour["states"]
        .as_array()
        .ok_or_else(|| fail("missing behaviour states"))?;
    if blocks_json.len() != table.block_count()
        || states_json.len() != table.state_count()
        || gameplay_states.len() != table.state_count()
    {
        return Err(fail("behaviour exports do not match the block registry"));
    }
    // Fluid registry order fixes the fluid tick type IDs.
    let fluids: Vec<&str> = behaviour["fluids"]
        .as_array()
        .ok_or_else(|| fail("missing fluid registry"))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if fluids
        .iter()
        .copied()
        .ne(FluidKind::REGISTRY.iter().map(|k| k.name()))
    {
        return Err(fail("fluid registry order differs from Horizon's"));
    }

    let fluid_state_definitions = crate::fluid_definitions::load(behaviour, &fluids)?;

    // Tags.
    let bundle: Value = crate::json_file::read(&root.join("block-tags.json"))?;
    let mut definitions = TagDefinitions::default();
    for (name, text) in bundle
        .as_object()
        .ok_or_else(|| fail("invalid block tag bundle"))?
    {
        definitions
            .apply_json(
                name,
                "vanilla",
                text.as_str()
                    .ok_or_else(|| fail("invalid block tag text"))?,
            )
            .map_err(|e| invalid(e.to_string()))?;
    }
    let built = definitions
        .build(|name, _| table.block_by_name(name).map(|_| name.to_owned()))
        .map_err(|e| invalid(e.to_string()))?;
    let mut all_tags = HashMap::with_capacity(built.tags.len());
    for (name, members) in built.tags {
        let mut set = BlockSet::with_capacity(table.block_count());
        for member in &members {
            if let Some(block) = table.block_by_name(member) {
                set.insert(block);
            }
        }
        all_tags.insert(name, Arc::new(set));
    }
    let tags = Tags::resolve(&all_tags);
    let hot_tags = HotTags::resolve(&all_tags);
    let tag = |name: &str| -> Option<Arc<BlockSet>> {
        all_tags
            .get(name.strip_prefix('#').unwrap_or(name))
            .cloned()
    };

    // Collision shapes: the game's own registry when it already resolved
    // them, else this root's table.
    let loaded;
    let cached = match shared_shapes {
        Some(shapes) => shapes,
        None => {
            let collision_file =
                BlockTableFile::open(&root.join("cached-collision.nbt"), registry)?;
            loaded = CachedCollisionRegistry::from_table(collision_file.table("collision")?)?;
            &loaded
        }
    };
    let mut shapes: Vec<VoxelShape> = Vec::new();
    let mut shape_ids = Vec::with_capacity(table.state_count());
    // `cached_shape` returns a reference into the collision table, so every
    // state using one entry yields the same pointer, and a clone of that
    // entry keeps its identity. Memoize the dedup result per entry pointer
    // so repeats skip even the fingerprint; a first-seen entry still takes
    // the fingerprint bucket scan below, which assigns ids exactly as the
    // linear scan did.
    let mut by_entry: FxHashMap<usize, usize> = FxHashMap::default();
    let mut by_fingerprint: HashMap<u64, Vec<usize>> = HashMap::new();
    for id in 0..table.state_count() {
        let Some(shape) = cached.cached_shape(BlockStateId(id as u32))? else {
            shape_ids.push(-1);
            continue;
        };
        let entry = shape as *const VoxelShape as usize;
        let index = match by_entry.get(&entry) {
            Some(&index) => index,
            None => {
                let fingerprint = shape_fingerprint(shape);
                let index = match by_fingerprint.get(&fingerprint).and_then(|candidates| {
                    candidates
                        .iter()
                        .copied()
                        .find(|&index| shapes[index].same_identity(shape))
                }) {
                    Some(index) => index,
                    None => {
                        let index = shapes.len();
                        shapes.push(shape.clone());
                        by_fingerprint.entry(fingerprint).or_default().push(index);
                        index
                    }
                };
                by_entry.insert(entry, index);
                index
            }
        };
        shape_ids.push(index as i32);
    }

    let shape_info = shapes
        .iter()
        .map(analyse_shape)
        .collect::<io::Result<Vec<_>>>()?;

    // Fluid tags.
    let fluid_tags = load_fluid_tags(root)?;

    // Item tags, read like the fluid ones from the prepared data (nested tag
    // files included). A root without them (synthetic fixtures) leaves every
    // tag empty instead of failing the load.
    let mut item_definitions = TagDefinitions::default();
    let item_dir = root.join("data/minecraft/tags/item");
    if item_dir.is_dir() {
        let mut pending = vec![(item_dir.clone(), PathBuf::new())];
        while let Some((dir, relative)) = pending.pop() {
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    let Some(file_name) = path.file_name() else {
                        continue;
                    };
                    let mut nested = relative.clone();
                    nested.push(file_name);
                    pending.push((path, nested));
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let mut id = relative.clone();
                id.push(stem);
                // Join with `/`: identifiers reject the platform separator
                // (`\` on Windows) that `to_string_lossy` would produce for
                // nested tags like `enchantable/weapon`.
                let name = id
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                item_definitions
                    .apply_json(
                        &format!("minecraft:{name}"),
                        "vanilla",
                        &fs::read_to_string(&path)?,
                    )
                    .map_err(|e| invalid(e.to_string()))?;
            }
        }
    }
    let item_built = item_definitions
        .build(|name, _| Some(name.to_owned()))
        .map_err(|e| invalid(e.to_string()))?;
    let item_tags: HashMap<String, HashSet<String>> = item_built
        .tags
        .into_iter()
        .map(|(name, members)| (name, members.into_iter().collect()))
        .collect();

    // Per-state facts.
    let mut facts = InternedBuilder::with_capacity(table.state_count());
    for (id, (exported, game)) in states_json.iter().zip(gameplay_states).enumerate() {
        let row = exported
            .as_array()
            .ok_or_else(|| fail("invalid behaviour state row"))?;
        let int = |i: usize| row.get(i).and_then(Value::as_i64).unwrap_or(0);
        let flags = (int(1) as u32 & 0x7f) | game.gameplay_flags();
        let fluid = exported_fluid(
            int(2),
            int(3) as u8,
            row.get(4).and_then(Value::as_bool).unwrap_or(false),
        )
        .ok_or_else(|| fail("invalid exported fluid"))?;
        let fluid = registry
            .state(BlockStateId(id as u32))
            .map(crate::fluid::mod_fluid_of_block)
            .transpose()?
            .flatten()
            .unwrap_or(fluid);
        let push = match game.text("push") {
            "PUSH" => PushReaction::Push,
            "POPPED" => PushReaction::Popped,
            "IMMOVEABLE" => PushReaction::Immoveable,
            "IGNORE_ENTITY" => PushReaction::IgnoreEntity,
            _ => PushReaction::PushPull,
        };
        facts.push(StateFacts {
            flags,
            sturdy: int(0) as u32,
            weak: int(5) as u32,
            strong: int(6) as u32,
            fluid,
            emission: game.unsigned("emission") as u8,
            dampening: game.unsigned("dampening") as u8,
            hardness: game.number("hardness") as f32,
            push,
            instrument: instrument_index(row.get(8).and_then(Value::as_str).unwrap_or("HARP")),
            shape: shape_ids[id],
        });
    }

    // Per-block data.
    let fire = &behaviour["fire"];
    let odds = |key: &str, name: &str| -> i32 {
        fire.get(key)
            .and_then(|m| m.get(name))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32
    };
    let mut strings = FxHashMap::with_capacity_and_hasher(
        table.block_count().saturating_mul(2),
        Default::default(),
    );
    let mut blocks = Vec::with_capacity(table.block_count());
    for (index, json) in blocks_json.iter().enumerate() {
        let block = BlockId(index as u16);
        let name = json["name"]
            .as_str()
            .ok_or_else(|| fail("block without name"))?;
        if name != &*table.info(block).name {
            return Err(fail("behaviour block order differs from registry"));
        }
        let mut classes = ClassSet::default();
        let mut chain = Vec::new();
        for java in json["class"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(c) = Class::from_java(java) {
                classes.insert(c);
                chain.push(c);
            }
        }
        let class = chain.first().copied().unwrap_or(Class::Block);
        let mut interfaces = 0;
        for java in json["interfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(i) = Interface::from_java(java) {
                interfaces |= i.mask();
            }
        }
        let fields = &json["fields"];
        let field = |key: &str| fields.get(key);
        let block_field = |key: &str| {
            field(key)
                .and_then(Value::as_str)
                .and_then(|n| table.block_by_name(n))
        };
        let wood = field("type").filter(|t| t.get("setType").is_some());
        let set_type = match wood {
            Some(wood) => set_type(&wood["setType"], &mut strings),
            None => field("type").and_then(|t| set_type(t, &mut strings)),
        }
        .map(Arc::new);
        let text = |value: Option<&Value>, strings: &mut FxHashMap<String, Arc<str>>| {
            value.and_then(Value::as_str).map(|s| interned(strings, s))
        };
        let gate_open = text(wood.and_then(|w| w.get("fenceGateOpen")), &mut strings);
        let gate_close = text(wood.and_then(|w| w.get("fenceGateClose")), &mut strings);
        let open_sound = text(field("openSound"), &mut strings);
        let close_sound = text(field("closeSound"), &mut strings);
        let link = [
            "concrete",
            "fruit",
            "potted",
            "deadBlock",
            "base",
            "candleBlock",
            "requiredBlock",
            "baseBlock",
        ]
        .into_iter()
        .find_map(block_field)
        .or_else(|| {
            let state = field("blockToGrowOn")?.get("state")?.as_u64()?;
            (state < table.state_count() as u64).then(|| table.block(BlockStateId(state as u32)))
        });
        let link2 = ["attachedStem", "stem"].into_iter().find_map(block_field);
        let support_tag = ["stemSupportBlocks", "supportBlocks", "connectsTo"]
            .into_iter()
            .find_map(|k| field(k).and_then(Value::as_str))
            .and_then(tag);
        let support_tag2 = field("fruitSupportBlocks")
            .and_then(Value::as_str)
            .and_then(tag);
        let feature = field("feature")
            .and_then(Value::as_str)
            .or_else(|| {
                field("treeGrower")
                    .and_then(|g| g.get("name"))
                    .and_then(Value::as_str)
            })
            .map(|s| interned(&mut strings, s));
        let growth_direction = match field("growthDirection").and_then(Value::as_str) {
            Some("DOWN" | "down") => Direction::Down,
            _ => Direction::Up,
        };
        let growing_plant_head = block_field("growingPlantHead");
        let growing_plant_body = block_field("growingPlantBody");
        let growing_plant_kelp = field("growingPlantKelp")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default = table.default_state(block);
        let sound = &gameplay_states[default.0 as usize];
        let sounds = Arc::new(Sounds {
            volume: sound.sound_number("volume") as f32,
            pitch: sound.sound_number("pitch") as f32,
            place: interned(&mut strings, sound.sound_id("place")),
            break_: interned(&mut strings, sound.sound_id("break")),
            fall: interned(&mut strings, sound.sound_id("fall")),
        });
        blocks.push(BlockData {
            class,
            chain,
            classes,
            interfaces,
            set_type,
            gate_open,
            gate_close,
            open_sound,
            close_sound,
            ticks_to_stay_pressed: field("ticksToStayPressed")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            max_weight: field("maxWeight").and_then(Value::as_i64).unwrap_or(0) as i32,
            link,
            link2,
            support_tag,
            support_tag2,
            feature,
            grow_probability: field("growPerTickProbability")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            growth_direction,
            growing_plant_head,
            growing_plant_body,
            growing_plant_kelp,
            schedule_fluid_ticks: field("scheduleFluidTicks")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            declared_waterlogged: field("declaredWaterlogged")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            // `WeatheringCopper.getAge`: copper golem statues name the field
            // `weatheringState`.
            weather: match field("weatherState")
                .or_else(|| field("weatheringState"))
                .and_then(Value::as_str)
            {
                Some("EXPOSED") => 1,
                Some("WEATHERED") => 2,
                Some("OXIDIZED") => 3,
                _ => 0,
            },
            ignite_odds: odds("igniteOdds", name),
            burn_odds: odds("burnOdds", name),
            sounds,
            item: interned(
                &mut strings,
                json["item"].as_str().unwrap_or("minecraft:air"),
            ),
            dynamic_shape: json["dynamic_shape"].as_bool().unwrap_or(false),
            no_loot: is_no_loot_block(name),
        });
    }

    // Item bindings.
    let item_bindings = behaviour["items"]
        .as_object()
        .ok_or_else(|| fail("missing item bindings"))?;
    let mut items = HashMap::with_capacity(item_bindings.len());
    for (item, binding) in item_bindings {
        let fields = &binding["fields"];
        let Some(block) = fields
            .get("block")
            .and_then(Value::as_str)
            .and_then(|n| table.block_by_name(n))
        else {
            continue;
        };
        let classes: Vec<&str> = binding["class"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let has = |name: &str| classes.contains(&name);
        let kind = if has("HangingSignItem") {
            ItemKind::HangingSign
        } else if has("StandingAndWallBlockItem") {
            ItemKind::StandingAndWall
        } else if has("DoubleHighBlockItem") {
            ItemKind::DoubleHigh
        } else if has("ScaffoldingBlockItem") {
            ItemKind::Scaffolding
        } else if has("PlaceOnWaterBlockItem") {
            ItemKind::PlaceOnWater
        } else if has("SolidBucketItem") {
            ItemKind::SolidBucket
        } else if has("BlockItem") {
            ItemKind::Block
        } else {
            ItemKind::Other
        };
        items.insert(
            item.clone(),
            ItemBinding {
                block,
                wall_block: fields
                    .get("wallBlock")
                    .and_then(Value::as_str)
                    .and_then(|n| table.block_by_name(n)),
                attachment: match fields.get("attachmentDirection").and_then(Value::as_str) {
                    Some("UP") => Some(Direction::Up),
                    Some("DOWN") => Some(Direction::Down),
                    _ => None,
                },
                kind,
                game_master: has("GameMasterBlockItem"),
            },
        );
    }

    let potted_by_content = potted_by_content(&blocks, &table);
    let liquid_blocks = FluidBlockBindings::new(registry)?;
    let facts = facts.finish();
    let resolved_push = facts
        .iter()
        .map(|fact| super::piston_reactions::CachedReaction::new(fact.push))
        .collect();
    let mut dynamic = HashMap::new();
    for (id, fact) in facts.iter().enumerate() {
        if fact.shape < 0 {
            let state = BlockStateId(id as u32);
            if let Some(support) =
                crate::dynamic_support::DynamicSupport::from_state(registry.state(state).unwrap())?
            {
                dynamic.insert(state, support);
            }
        }
    }
    Ok(Behaviours {
        table,
        props,
        named,
        tags,
        all_tags,
        hot_tags,
        facts,
        resolved_push,
        shapes,
        shape_info,
        fluid_tags,
        fluid_definitions: fluid_state_definitions,
        blocks,
        items,
        item_tags,
        potted_by_content,
        liquid_blocks,
        dynamic,
        occlusion_cache: Default::default(),
        growth: Default::default(),
        block_maps: Default::default(),
    })
}

fn load_fluid_tags(root: &Path) -> io::Result<FluidTags> {
    let resolved = crate::tag_layers::load(root, "fluid", |_| true)?;
    let fluid_mask = |name: &str| -> u8 {
        resolved
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|fluid| FluidKind::from_name(fluid).and_then(FluidKind::vanilla_index))
            .fold(0, |mask, kind| mask | 1 << kind)
    };
    Ok(FluidTags {
        water: fluid_mask("minecraft:water"),
        lava: fluid_mask("minecraft:lava"),
        supports_frogspawn: fluid_mask("minecraft:supports_frogspawn"),
        supports_lily_pad: fluid_mask("minecraft:supports_lily_pad"),
        supports_sugar_cane_adjacently: fluid_mask("minecraft:supports_sugar_cane_adjacently"),
        bubble_column_can_occupy: fluid_mask("minecraft:bubble_column_can_occupy"),
    })
}

pub(super) fn potted_by_content(
    blocks: &[BlockData],
    table: &StateTable,
) -> HashMap<BlockId, BlockId> {
    let air = table.block_by_name("minecraft:air");
    let mut map = HashMap::new();
    for (index, block) in blocks.iter().enumerate() {
        if block.is(Class::FlowerPot)
            && let Some(potted) = block.link
            && Some(potted) != air
        {
            map.insert(potted, BlockId(index as u16));
        }
    }
    map
}

/// `NoteBlockInstrument` serialized names in declaration order.
pub const INSTRUMENTS: [&str; 27] = [
    "harp",
    "basedrum",
    "snare",
    "hat",
    "bass",
    "flute",
    "bell",
    "guitar",
    "chime",
    "xylophone",
    "iron_xylophone",
    "cow_bell",
    "didgeridoo",
    "bit",
    "banjo",
    "pling",
    "trumpet",
    "trumpet_exposed",
    "trumpet_oxidized",
    "trumpet_weathered",
    "zombie",
    "skeleton",
    "creeper",
    "dragon",
    "wither_skeleton",
    "piglin",
    "custom_head",
];
/// `NoteBlockInstrument.worksAboveNoteBlock` (mob heads and custom heads).
pub fn instrument_works_above(index: u8) -> bool {
    index >= 20
}
fn instrument_index(name: &str) -> u8 {
    INSTRUMENTS
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
        .map_or(0, |i| i as u8)
}

impl GameplayStateSource for Value {
    fn flag(&self, name: &str) -> bool {
        self.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
    fn unsigned(&self, name: &str) -> u64 {
        self.get(name).and_then(Value::as_u64).unwrap_or(0)
    }
    fn number(&self, name: &str) -> f64 {
        self.get(name).and_then(Value::as_f64).unwrap_or(0.0)
    }
    fn text(&self, name: &str) -> &str {
        self.get(name).and_then(Value::as_str).unwrap_or("")
    }
    fn sound_number(&self, name: &str) -> f64 {
        self.get("sound")
            .and_then(|s| s.get(name))
            .and_then(Value::as_f64)
            .unwrap_or(1.0)
    }
    fn sound_id(&self, name: &str) -> &str {
        self.get("sound")
            .and_then(|s| s.get(name))
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 26.4's water (fluid id 1) and lava (2) at their levels: `water[level=0]` is a full source,
    /// `level=3` flows with amount 5, `level=8` falls with amount 8 (`LiquidBlock.getFluidState`,
    /// `FlowingFluid.isFalling`).
    #[test]
    fn exported_fluids_split_sources_from_flowing_levels() {
        let kind = |id, amount, falling| {
            let state = exported_fluid(id, amount, falling).unwrap();
            (state.kind(), state.amount(), state.falling())
        };
        assert_eq!(kind(0, 0, false), (FluidKind::Empty, 0, false));
        assert_eq!(kind(1, 8, false), (FluidKind::Water, 8, false));
        assert_eq!(kind(1, 5, false), (FluidKind::FlowingWater, 5, false));
        assert_eq!(kind(1, 8, true), (FluidKind::FlowingWater, 8, true));
        assert_eq!(kind(2, 8, false), (FluidKind::Lava, 8, false));
        assert_eq!(kind(2, 2, false), (FluidKind::FlowingLava, 2, false));
        assert_eq!(exported_fluid(3, 8, false), None);
    }
}

#[cfg(test)]
mod fluid_tag_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

    #[test]
    fn gameplay_fluid_tags_read_every_namespace_nested_paths_and_skip_malformed_files() {
        let root = std::env::temp_dir().join(format!(
            "horizon-gameplay-fluid-tags-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/tags/fluid/nested")).unwrap();
        fs::create_dir_all(root.join("data/minecraft/tags/fluid/empty_subdir")).unwrap();
        fs::create_dir_all(root.join("data/c/tags/fluid")).unwrap();
        fs::create_dir_all(root.join("data/mymod/tags/fluid/deep")).unwrap();

        fs::write(
            root.join("data/minecraft/tags/fluid/water.json"),
            r##"{"values":["#c:water","#minecraft:nested/extra"]}"##,
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/tags/fluid/nested/extra.json"),
            r#"{"values":["minecraft:flowing_water"]}"#,
        )
        .unwrap();
        fs::write(
            root.join("data/c/tags/fluid/water.json"),
            r##"{"values":["#mymod:deep/cool"]}"##,
        )
        .unwrap();
        fs::write(
            root.join("data/mymod/tags/fluid/deep/cool.json"),
            r#"{"values":["minecraft:water","mymod:custom_fluid"]}"#,
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/tags/fluid/lava.json"),
            r#"{"values":["minecraft:lava","minecraft:flowing_lava"]}"#,
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/tags/fluid/supports_lily_pad.json"),
            r##"{"values":["#c:water"]}"##,
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/tags/fluid/broken.json"),
            "{not valid json",
        )
        .unwrap();

        let tags = load_fluid_tags(&root).unwrap();
        let _ = fs::remove_dir_all(&root);

        // Vanilla FluidKind bit positions: FlowingWater = 1, Water = 2, FlowingLava = 3, Lava = 4.
        assert_eq!(tags.water, (1 << 1) | (1 << 2));
        assert_eq!(tags.lava, (1 << 3) | (1 << 4));
        assert_eq!(tags.supports_lily_pad, 1 << 2);
        assert_eq!(tags.supports_frogspawn, 0);
    }

    #[test]
    fn cache_source_paths_include_fluid_tags_from_all_namespaces_and_nested_folders() {
        let root = std::env::temp_dir().join(format!(
            "horizon-cache-fluid-paths-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/tags/fluid/nested")).unwrap();
        fs::create_dir_all(root.join("data/c/tags/fluid")).unwrap();
        fs::create_dir_all(root.join("data/mymod/tags/fluid/deep")).unwrap();
        let vanilla = root.join("data/minecraft/tags/fluid/water.json");
        let nested = root.join("data/minecraft/tags/fluid/nested/extra.json");
        let convention = root.join("data/c/tags/fluid/water.json");
        let mod_deep = root.join("data/mymod/tags/fluid/deep/cool.json");
        for path in [&vanilla, &nested, &convention, &mod_deep] {
            fs::write(path, "{}").unwrap();
        }
        let paths = super::cache::source_paths(&root).unwrap();
        let _ = fs::remove_dir_all(&root);
        for expected in [&vanilla, &nested, &convention, &mod_deep] {
            assert!(paths.contains(expected), "missing {}", expected.display());
        }
        assert!(
            !paths.contains(&root.join("data/minecraft/tags/fluid/nested")),
            "directories must not be hashed as source files"
        );
    }
}
