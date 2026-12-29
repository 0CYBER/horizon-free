//! The survival table asks a block's parts before its own rule: `can_survive` of the
//! candidate, and `mayPlaceOn` of the plant whose ground rule the table holds (#17943).
use super::{
    BlockSurvivalRegistry, SurvivalDefinitions, SurvivalError, SurvivalRule, SurvivalWorld,
};
use crate::{
    block_collision::{BlockCollisionRegistry, DynamicCollisionWorld, ShulkerCollisionState},
    block_properties::BlockPropertiesRegistry,
    block_support::BlockSupportRegistry,
    collision::CachedCollisionRegistry,
    dynamic_support::DynamicSupportWorld,
    fluid::FluidState,
    native_worldgen_hooks::{self, NativeWorldgenHooks},
    registry::{BlockRegistry, BlockStateId, StateSet},
};
use horizon_core::{geometry::VoxelShape, nbt::Tag};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

/// The table's blocks in id order: air, the two grounds the vegetation tag holds and
/// the crops tag does not, the crop and the plant the two rules belong to, a mod
/// plant no rule in the table covers, the mushroom, its light-overriding ground, the
/// pickle whose three rules ask a part about the ground, the soul fire that shares
/// the vegetation rule without asking its ground, and a mod lantern the table has no
/// rule for either and whose template asks no ground, followed by the column plants.
const NAMES: [&str; 16] = [
    "minecraft:air",
    "minecraft:grass_block",
    "minecraft:sand",
    "minecraft:farmland",
    "minecraft:wheat",
    "minecraft:short_grass",
    "mymod:crystal",
    "minecraft:brown_mushroom",
    "minecraft:mycelium",
    "minecraft:sea_pickle",
    "minecraft:soul_fire",
    "mymod:lantern",
    "minecraft:cactus",
    "minecraft:sugar_cane",
    "minecraft:bamboo",
    "minecraft:bamboo_sapling",
];
const AIR: BlockStateId = BlockStateId(0);
const GRASS: BlockStateId = BlockStateId(1);
const SAND: BlockStateId = BlockStateId(2);
const FARMLAND: BlockStateId = BlockStateId(3);
const WHEAT: BlockStateId = BlockStateId(4);
const SHORT_GRASS: BlockStateId = BlockStateId(5);
const CRYSTAL: BlockStateId = BlockStateId(6);
const MUSHROOM: BlockStateId = BlockStateId(7);
const MYCELIUM: BlockStateId = BlockStateId(8);
const SEA_PICKLE: BlockStateId = BlockStateId(9);
const SOUL_FIRE: BlockStateId = BlockStateId(10);
const LANTERN: BlockStateId = BlockStateId(11);
const CACTUS: BlockStateId = BlockStateId(12);
const CANE: BlockStateId = BlockStateId(13);
const BAMBOO: BlockStateId = BlockStateId(14);
const SAPLING: BlockStateId = BlockStateId(15);
/// Where a plant stands and where the ground under it is: somewhere no other test of
/// this binary reads, so an answer set here reaches no other test's query.
const PLANT: [i32; 3] = [7, 70, 7];
const GROUND: [i32; 3] = [7, 69, 7];

/// The blocks, defaulted and stateless, as the game's registry describes them.
fn registry() -> &'static BlockRegistry {
    let states = NAMES
        .iter()
        .map(|name| Tag::String((*name).into()))
        .collect::<Vec<_>>();
    let defaults = NAMES
        .iter()
        .enumerate()
        .map(|(id, name)| (*name, Tag::Int(id as i32)));
    Box::leak(Box::new(
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states)),
            ("defaults", Tag::compound(defaults)),
        ]))
        .unwrap(),
    ))
}

/// A collision table of one empty shape for every state, and — with `kind` — the
/// support table that carries the same table under its own kind.
fn shapes_tag(registry: &BlockRegistry, kind: Option<&str>) -> Tag {
    let states = (0..registry.len())
        .map(|id| {
            registry
                .state(BlockStateId(id as u32))
                .expect("registry index is in bounds")
                .to_nbt()
        })
        .collect::<Vec<_>>();
    let empty = Tag::compound([
        ("x", Tag::LongArray(vec![0])),
        ("y", Tag::LongArray(vec![0])),
        ("z", Tag::LongArray(vec![0])),
        ("occupied", Tag::ByteArray(Vec::new())),
        ("cube", Tag::Byte(0)),
        ("cube_axes", Tag::Byte(0)),
        ("discrete_min", Tag::IntArray(vec![0; 3])),
        ("discrete_max", Tag::IntArray(vec![0; 3])),
    ]);
    let mut tag = Tag::compound([
        ("DataVersion", Tag::Int(crate::DATA_VERSION)),
        ("states", Tag::List(states)),
        ("shapes", Tag::List(vec![empty])),
        ("cached_shapes", Tag::IntArray(vec![0; registry.len()])),
    ]);
    if let Some(kind) = kind
        && let Tag::Compound(entries) = &mut tag
    {
        entries.insert("Kind".into(), Tag::String(kind.into()));
    }
    tag
}

/// No block here is solid, liquid or replaceable. A cactus has clear surroundings.
fn properties_tag(occlusion: Tag, names: &[&str]) -> Tag {
    let blocks = names.iter().map(|name| (*name, Tag::Byte(0)));
    Tag::compound([
        ("DataVersion", Tag::Int(crate::DATA_VERSION)),
        (
            "states",
            occlusion
                .get("states")
                .expect("the shapes carry their state identities")
                .clone(),
        ),
        ("blocks", Tag::compound(blocks)),
        ("occlusion", occlusion),
    ])
}

/// The tags the table's rules bind: the vegetation ground short grass stands on, the
/// crops' farmland, the ground a mushroom needs no light on, and the base blocks soul
/// fire keeps, which shares the vegetation rule without asking a ground.
fn tags() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        (
            "minecraft:supports_vegetation".to_owned(),
            vec!["minecraft:grass_block".to_owned()],
        ),
        (
            "minecraft:supports_crops".to_owned(),
            vec!["minecraft:farmland".to_owned()],
        ),
        (
            "minecraft:overrides_mushroom_light_requirement".to_owned(),
            vec!["minecraft:mycelium".to_owned()],
        ),
        (
            "minecraft:soul_fire_base_blocks".to_owned(),
            vec!["minecraft:sand".to_owned()],
        ),
    ])
}

/// Ground rules for the test plants and soul fire. The two mod blocks have no rule.
fn definitions() -> SurvivalDefinitions {
    SurvivalDefinitions {
        rules: BTreeMap::from([
            (
                "minecraft:short_grass".to_owned(),
                SurvivalRule::TagBelow("minecraft:supports_vegetation".to_owned()),
            ),
            ("minecraft:wheat".to_owned(), SurvivalRule::Crop),
            ("minecraft:cactus".to_owned(), SurvivalRule::Cactus),
            ("minecraft:sugar_cane".to_owned(), SurvivalRule::SugarCane),
            ("minecraft:bamboo".to_owned(), SurvivalRule::SupportsBamboo),
            (
                "minecraft:bamboo_sapling".to_owned(),
                SurvivalRule::SupportsBamboo,
            ),
            (
                "minecraft:brown_mushroom".to_owned(),
                SurvivalRule::Mushroom,
            ),
            ("minecraft:sea_pickle".to_owned(), SurvivalRule::SeaPickle),
            (
                "minecraft:soul_fire".to_owned(),
                SurvivalRule::TagBelow("minecraft:soul_fire_base_blocks".to_owned()),
            ),
        ]),
        ..Default::default()
    }
}

/// The states whose own templates ask the ground they stand on, as the behaviours'
/// class chains name them: the plants of this table, the mod plant among them, and not
/// soul fire's block nor the mod lantern, whose templates ask no ground.
fn asks_their_ground() -> StateSet {
    StateSet::from([WHEAT, SHORT_GRASS, CRYSTAL, MUSHROOM, SEA_PICKLE])
}

/// The survival table of `registry` over the empty tables these rules never read
/// further.
fn table(
    registry: &'static BlockRegistry,
    names: &[&str],
    definitions: &SurvivalDefinitions,
    tags: &BTreeMap<String, Vec<String>>,
    asks_their_ground: StateSet,
) -> BlockSurvivalRegistry<'static> {
    let collisions = CachedCollisionRegistry::from_nbt(&shapes_tag(registry, None), registry)
        .expect("collision table");
    let properties = BlockPropertiesRegistry::from_nbt(
        &properties_tag(shapes_tag(registry, None), names),
        &collisions,
    )
    .expect("property table");
    let properties: &'static BlockPropertiesRegistry<'static> = Box::leak(Box::new(properties));
    let support =
        BlockSupportRegistry::from_nbt(&shapes_tag(registry, Some("block_support")), registry)
            .expect("support table");
    BlockSurvivalRegistry::new(
        registry,
        properties,
        std::sync::Arc::new(support),
        std::sync::Arc::new(
            BlockCollisionRegistry::new(std::sync::Arc::new(collisions))
                .expect("collision registry"),
        ),
        definitions,
        tags,
        &BTreeMap::new(),
        asks_their_ground,
    )
    .expect("survival table")
}

/// The table under test over [`NAMES`].
fn survival(tags: &BTreeMap<String, Vec<String>>) -> BlockSurvivalRegistry<'static> {
    table(
        registry(),
        &NAMES,
        &definitions(),
        tags,
        asks_their_ground(),
    )
}

/// The half plants in id order: air, the grass both their tags hold, sand they do not,
/// and the lower and upper halves of small dripleaf and of a double plant.
const HALVES: [(&str, Option<&str>); 7] = [
    ("minecraft:air", None),
    ("minecraft:grass_block", None),
    ("minecraft:sand", None),
    ("minecraft:small_dripleaf", Some("lower")),
    ("minecraft:small_dripleaf", Some("upper")),
    ("minecraft:tall_grass", Some("lower")),
    ("minecraft:tall_grass", Some("upper")),
];
/// The same blocks once each, for the table keyed by name.
const HALF_NAMES: [&str; 5] = [
    "minecraft:air",
    "minecraft:grass_block",
    "minecraft:sand",
    "minecraft:small_dripleaf",
    "minecraft:tall_grass",
];
const DRIPLEAF_LOWER: BlockStateId = BlockStateId(3);
const DRIPLEAF_UPPER: BlockStateId = BlockStateId(4);
const TALL_LOWER: BlockStateId = BlockStateId(5);
const TALL_UPPER: BlockStateId = BlockStateId(6);

/// The registry of [`HALVES`], each state carrying the `half` its template reads.
fn halves_registry() -> &'static BlockRegistry {
    let states = HALVES
        .iter()
        .map(|(name, half)| {
            let properties = half.map(|half| {
                (
                    "properties",
                    Tag::compound([("half", Tag::String(half.into()))]),
                )
            });
            Tag::compound(
                [("id", Tag::String((*name).into()))]
                    .into_iter()
                    .chain(properties),
            )
        })
        .collect::<Vec<_>>();
    let defaults = HALVES
        .iter()
        .enumerate()
        .map(|(id, (name, _))| (*name, Tag::Int(id as i32)));
    Box::leak(Box::new(
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states)),
            ("defaults", Tag::compound(defaults)),
        ]))
        .expect("half plant registry"),
    ))
}

/// The table under test for the two half plants: both tags hold grass, and no state of
/// this registry asks its ground through the behaviour tables, which these two rules do
/// not read.
fn halves() -> BlockSurvivalRegistry<'static> {
    let definitions = SurvivalDefinitions {
        rules: BTreeMap::from([
            (
                "minecraft:small_dripleaf".to_owned(),
                SurvivalRule::SmallDripleaf,
            ),
            ("minecraft:tall_grass".to_owned(), SurvivalRule::DoublePlant),
        ]),
        ..Default::default()
    };
    let tags = BTreeMap::from([
        (
            "minecraft:supports_small_dripleaf".to_owned(),
            vec!["minecraft:grass_block".to_owned()],
        ),
        (
            "minecraft:supports_vegetation".to_owned(),
            vec!["minecraft:grass_block".to_owned()],
        ),
    ]);
    table(
        halves_registry(),
        &HALF_NAMES,
        &definitions,
        &tags,
        StateSet::new(),
    )
}

/// A level of named blocks under daylight and no fluids: `Rule::Crop` reads the light
/// at the plant, which daylight gives it.
struct TestWorld {
    blocks: BTreeMap<[i32; 3], BlockStateId>,
    light: i32,
    /// Every block read, in order, as the parity harnesses log them.
    reads: Vec<[i32; 3]>,
}
impl TestWorld {
    /// A world with the plant at [`PLANT`] and its ground at [`GROUND`].
    fn new(plant: BlockStateId, ground: BlockStateId) -> Self {
        Self {
            blocks: BTreeMap::from([(PLANT, plant), (GROUND, ground)]),
            light: 15,
            reads: Vec::new(),
        }
    }
    /// The same world under `light` everywhere, as a cave or a lit room has.
    fn with_light(mut self, light: i32) -> Self {
        self.light = light;
        self
    }
}
impl DynamicSupportWorld for TestWorld {
    type Error = io::Error;
    fn shulker_is_closed(&mut self, _: [i32; 3]) -> io::Result<Option<bool>> {
        Ok(None)
    }
    fn moving_piston_shape(&mut self, _: [i32; 3]) -> io::Result<Option<VoxelShape>> {
        Ok(None)
    }
}
impl DynamicCollisionWorld for TestWorld {
    fn shulker_collision_state(
        &mut self,
        _: [i32; 3],
    ) -> io::Result<Option<ShulkerCollisionState>> {
        Ok(None)
    }
}
impl SurvivalWorld for TestWorld {
    fn block_state(&mut self, position: [i32; 3]) -> io::Result<BlockStateId> {
        self.reads.push(position);
        Ok(*self.blocks.get(&position).unwrap_or(&AIR))
    }
    fn fluid_state(&mut self, _: [i32; 3]) -> io::Result<FluidState> {
        Ok(FluidState::EMPTY)
    }
    fn raw_brightness(&mut self, _: [i32; 3], _: i32) -> io::Result<i32> {
        Ok(self.light)
    }
}

/// The table's own answer for the plant at [`PLANT`].
fn survives(
    survival: &BlockSurvivalRegistry<'_>,
    world: &mut TestWorld,
    plant: BlockStateId,
) -> bool {
    survival
        .can_survive(world, plant, PLANT)
        .expect("the table answers for this plant")
}

/// What the installed hooks answer while one test asks: the state (and, for
/// `may_place_on`, the ground state) and the position that answer belongs to. A query
/// from any other test in this binary — they run on many threads at once — matches no
/// switch and gets no answer at all.
#[derive(Clone, Copy)]
struct Asked {
    state: BlockStateId,
    ground: Option<BlockStateId>,
    at: [i32; 3],
    answer: Option<bool>,
}
static SURVIVES: Mutex<Option<Asked>> = Mutex::new(None);
static PLACE_ON: Mutex<Option<Asked>> = Mutex::new(None);
static SUSTAINS: Mutex<Option<Asked>> = Mutex::new(None);
/// How many times a switch was consulted and matched.
static ASKS: AtomicUsize = AtomicUsize::new(0);
/// Held by a test that turns a switch on for its whole run, so no two ever do.
static SERIAL: Mutex<()> = Mutex::new(());

/// The answer one switch holds for this query, if it is the query it names.
fn asked(
    switch: &Mutex<Option<Asked>>,
    state: BlockStateId,
    ground: Option<BlockStateId>,
    at: [i32; 3],
) -> Option<Option<bool>> {
    let asked = (*switch.lock().unwrap_or_else(PoisonError::into_inner))?;
    if asked.state != state || asked.ground != ground || asked.at != at {
        return None;
    }
    ASKS.fetch_add(1, Ordering::SeqCst);
    Some(asked.answer)
}
fn hook_can_survive(state: BlockStateId, position: [i32; 3], survives: &mut Option<bool>) {
    if let Some(answer) = asked(&SURVIVES, state, None, position) {
        *survives = answer;
    }
}
fn hook_may_place_on(
    state: BlockStateId,
    ground: BlockStateId,
    ground_position: [i32; 3],
    may: &mut Option<bool>,
) {
    if let Some(answer) = asked(&PLACE_ON, state, Some(ground), ground_position) {
        *may = answer;
    }
}
fn hook_can_sustain_plant(
    state: BlockStateId,
    ground: BlockStateId,
    ground_position: [i32; 3],
    sustains: &mut Option<bool>,
) {
    if let Some(answer) = asked(&SUSTAINS, state, Some(ground), ground_position) {
        *sustains = answer;
    }
}

/// Installs the callbacks once for this test binary; every other test's query matches
/// no switch, so it sees the answers it would see with no hooks installed.
fn install_hooks() {
    static INSTALL: OnceLock<()> = OnceLock::new();
    INSTALL.get_or_init(|| {
        let installed = native_worldgen_hooks::install(NativeWorldgenHooks {
            alter_ground: |_, _| {},
            on_tree_grow: |_, _| None,
            mirror: |_, _, _, table| table,
            rotate: |_, _, _, table| table,
            can_survive: hook_can_survive,
            may_place_on: hook_may_place_on,
            can_sustain_plant: hook_can_sustain_plant,
            feature: |place| place(),
        });
        assert!(
            installed.is_ok(),
            "this test installs the worldgen hooks first"
        );
    });
}

fn set(switch: &Mutex<Option<Asked>>, answer: Option<Asked>) {
    *switch.lock().unwrap_or_else(PoisonError::into_inner) = answer;
}

/// Runs `f` with one switch set, then clears it, so the rest of the binary keeps the
/// answers it would get without these hooks.
fn answers<R>(switch: &Mutex<Option<Asked>>, ask: Asked, f: impl FnOnce() -> R) -> R {
    set(switch, Some(ask));
    let result = f();
    set(switch, None);
    result
}

/// Runs `f` with the soil's switch and the plant's set together, then clears both: the
/// pair the table asks in that order.
fn answers_both<R>(soil: Option<Asked>, plant: Option<Asked>, f: impl FnOnce() -> R) -> R {
    set(&SUSTAINS, soil);
    set(&PLACE_ON, plant);
    let result = f();
    set(&SUSTAINS, None);
    set(&PLACE_ON, None);
    result
}

/// The table asks a part's `canSurvive` before its own rule, so the part's answer
/// replaces it — for a vanilla plant whose rule the table holds, and for a mod block
/// the table has no rule for at all, which the rule alone reports `Unsupported`.
#[test]
fn the_table_asks_a_blocks_can_survive_before_its_rule() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // The rule alone: short grass stands on grass, not on sand.
    assert!(survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, GRASS),
        SHORT_GRASS
    ));
    assert!(!survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    ));

    // A part's no replaces the rule's yes, and a part's yes its no.
    let refuse = Asked {
        state: SHORT_GRASS,
        ground: None,
        at: PLANT,
        answer: Some(false),
    };
    assert!(!answers(&SURVIVES, refuse, || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, GRASS),
        SHORT_GRASS
    )));
    let allow = Asked {
        state: SHORT_GRASS,
        ground: None,
        at: PLANT,
        answer: Some(true),
    };
    assert!(answers(&SURVIVES, allow, || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    )));

    // A block the table holds no rule for is answered by its parts alone: the ask
    // comes before the rule the table does not have.
    let mut world = TestWorld::new(CRYSTAL, SAND);
    assert!(matches!(
        survival.can_survive(&mut world, CRYSTAL, PLANT),
        Err(SurvivalError::Unsupported(state)) if state == CRYSTAL
    ));
    let allow = Asked {
        state: CRYSTAL,
        ground: None,
        at: PLANT,
        answer: Some(true),
    };
    assert!(answers(&SURVIVES, allow, || survives(
        &survival,
        &mut TestWorld::new(CRYSTAL, SAND),
        CRYSTAL
    )));
    let refuse = Asked {
        state: CRYSTAL,
        ground: None,
        at: PLANT,
        answer: Some(false),
    };
    assert!(!answers(&SURVIVES, refuse, || survives(
        &survival,
        &mut TestWorld::new(CRYSTAL, SAND),
        CRYSTAL
    )));

    // A part asked whose answer stays empty leaves the rule's answer, and it was asked.
    let before = ASKS.load(Ordering::SeqCst);
    let silent = Asked {
        state: SHORT_GRASS,
        ground: None,
        at: PLANT,
        answer: None,
    };
    assert!(answers(&SURVIVES, silent, || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, GRASS),
        SHORT_GRASS
    )));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before + 1,
        "the table asked the parts"
    );
}

/// The plant's own ground rule asks the parts of the plant's block about the ground
/// under it, with the ground's own position, and their answer replaces the table's
/// tag — in the crop rule and in the vegetation one, which the vanilla states that
/// own those branches read.
#[test]
fn the_plant_rule_asks_parts_about_the_ground() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // The table alone: wheat and short grass stand on their tag's ground, not on sand.
    assert!(survives(
        &survival,
        &mut TestWorld::new(WHEAT, FARMLAND),
        WHEAT
    ));
    assert!(!survives(
        &survival,
        &mut TestWorld::new(WHEAT, SAND),
        WHEAT
    ));
    assert!(!survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    ));

    // A part's yes on ground outside the tag replaces the crop rule...
    let allow = Asked {
        state: WHEAT,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers(&PLACE_ON, allow, || survives(
        &survival,
        &mut TestWorld::new(WHEAT, SAND),
        WHEAT
    )));
    // ... and the vegetation rule, which the answer names by the plant it stands for.
    let allow = Asked {
        state: SHORT_GRASS,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers(&PLACE_ON, allow, || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    )));
    // A part's no on ground inside the tag replaces it the other way.
    let refuse = Asked {
        state: WHEAT,
        ground: Some(FARMLAND),
        at: GROUND,
        answer: Some(false),
    };
    assert!(!answers(&PLACE_ON, refuse, || survives(
        &survival,
        &mut TestWorld::new(WHEAT, FARMLAND),
        WHEAT
    )));

    // A part asked whose answer stays empty leaves the tag's answer, and it was asked.
    let before = ASKS.load(Ordering::SeqCst);
    let silent = Asked {
        state: WHEAT,
        ground: Some(SAND),
        at: GROUND,
        answer: None,
    };
    assert!(!answers(&PLACE_ON, silent, || survives(
        &survival,
        &mut TestWorld::new(WHEAT, SAND),
        WHEAT
    )));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before + 1,
        "the table asked the parts"
    );
}

/// A block the table has no rule for is answered by the ground question its template's
/// `canSurvive` would ask, the soil's parts and then the plant's: a mod plant whose ground
/// rule alone answers no longer gets `Unsupported` (#17943).
#[test]
fn a_rule_less_block_asks_its_parts_about_the_ground() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // Neither the soil nor the plant answers: the table still has no rule for the block.
    let mut world = TestWorld::new(CRYSTAL, SAND);
    assert!(matches!(
        survival.can_survive(&mut world, CRYSTAL, PLANT),
        Err(SurvivalError::Unsupported(state)) if state == CRYSTAL
    ));

    // The plant's own ground rule answers, on the ground under it.
    let allow = Asked {
        state: CRYSTAL,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers_both(None, Some(allow), || survives(
        &survival,
        &mut TestWorld::new(CRYSTAL, SAND),
        CRYSTAL
    )));
    let refuse = Asked {
        state: CRYSTAL,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(false),
    };
    assert!(!answers_both(None, Some(refuse), || survives(
        &survival,
        &mut TestWorld::new(CRYSTAL, SAND),
        CRYSTAL
    )));

    // So does the soil's, asked first.
    let soil = Asked {
        state: CRYSTAL,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers_both(Some(soil), None, || survives(
        &survival,
        &mut TestWorld::new(CRYSTAL, SAND),
        CRYSTAL
    )));
}

/// The soil's answer comes before the plant's, as the live game's `may_place_on` asks them
/// (`level/survive.rs`): a soil that refuses wins over a plant that allows, and only a
/// silent soil leaves the plant's answer.
#[test]
fn the_soils_answer_comes_before_the_plants() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // The table alone: short grass stands on grass, not on sand.
    assert!(survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, GRASS),
        SHORT_GRASS
    ));
    assert!(!survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    ));

    // A soil that refuses and a plant that allows: the soil is the answer.
    let soil_refuses = Asked {
        state: SHORT_GRASS,
        ground: Some(GRASS),
        at: GROUND,
        answer: Some(false),
    };
    let plant_allows = Asked {
        state: SHORT_GRASS,
        ground: Some(GRASS),
        at: GROUND,
        answer: Some(true),
    };
    assert!(!answers_both(
        Some(soil_refuses),
        Some(plant_allows),
        || survives(
            &survival,
            &mut TestWorld::new(SHORT_GRASS, GRASS),
            SHORT_GRASS
        )
    ));

    // A silent soil leaves the plant's yes on ground outside the tag.
    let plant_allows = Asked {
        state: SHORT_GRASS,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers_both(None, Some(plant_allows), || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, SAND),
        SHORT_GRASS
    )));

    // And a soil that allows wins over a plant that refuses.
    let soil_allows = Asked {
        state: SHORT_GRASS,
        ground: Some(GRASS),
        at: GROUND,
        answer: Some(true),
    };
    let plant_refuses = Asked {
        state: SHORT_GRASS,
        ground: Some(GRASS),
        at: GROUND,
        answer: Some(false),
    };
    assert!(answers_both(Some(soil_allows), Some(plant_refuses), || {
        survives(
            &survival,
            &mut TestWorld::new(SHORT_GRASS, GRASS),
            SHORT_GRASS,
        )
    }));
}

/// Unlike `VegetationBlock`, these rules ask only the soil, not `mayPlaceOn`.
#[test]
fn special_plant_soil_answers_replace_the_worldgen_ground_rule() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let mut tags = tags();
    for tag in ["supports_cactus", "supports_sugar_cane", "supports_bamboo"] {
        tags.insert(format!("minecraft:{tag}"), vec!["minecraft:sand".into()]);
    }
    tags.insert(
        "minecraft:supports_sugar_cane_adjacently".into(),
        vec!["minecraft:grass_block".into()],
    );
    let survival = survival(&tags);
    for plant in [CACTUS, CANE, BAMBOO, SAPLING, MUSHROOM] {
        let ask = Asked {
            state: plant,
            ground: Some(CRYSTAL),
            at: GROUND,
            answer: Some(true),
        };
        let mut world = TestWorld::new(plant, CRYSTAL);
        assert!(!survives(&survival, &mut world, plant));
        world.reads.clear();
        assert!(answers(&SUSTAINS, ask, || survives(
            &survival, &mut world, plant
        )));
        assert_eq!(world.reads.iter().filter(|&&pos| pos == GROUND).count(), 1);
        assert!(!answers(&PLACE_ON, ask, || survives(
            &survival, &mut world, plant
        )));
    }
    for plant in [CACTUS, CANE, BAMBOO, SAPLING] {
        let mut world = TestWorld::new(plant, SAND);
        if plant == CANE {
            assert!(!survives(&survival, &mut world, plant));
            world.blocks.insert([8, 69, 7], GRASS);
        }
        assert!(survives(&survival, &mut world, plant));
        let deny = Asked {
            state: plant,
            ground: Some(SAND),
            at: GROUND,
            answer: Some(false),
        };
        assert!(!answers(&SUSTAINS, deny, || survives(
            &survival, &mut world, plant
        )));
    }
}

/// 26.4 `MushroomBlock.canSurvive`: absent a soil answer, empty shapes
/// never support a mushroom, even when the light requirement is overridden.
#[test]
fn a_mushroom_stands_on_center_support_at_any_light() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    let allow = Asked {
        state: MUSHROOM,
        ground: Some(MYCELIUM),
        at: GROUND,
        answer: Some(true),
    };
    let before = ASKS.load(Ordering::SeqCst);
    let mut world = TestWorld::new(MUSHROOM, MYCELIUM);
    assert!(!answers_both(None, Some(allow), || survives(
        &survival, &mut world, MUSHROOM
    )));
    assert_eq!(world.reads, [GROUND], "only the ground below is read");
    assert!(!survives(
        &survival,
        &mut TestWorld::new(MUSHROOM, SAND).with_light(0),
        MUSHROOM
    ));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before,
        "a mushroom does not ask the plant's may_place_on"
    );
}

/// A sea pickle asks the parts about its ground before its own support rule: a plant that
/// refuses is refused on support the table would otherwise hold, and one that allows stands
/// where the table's empty shapes would not.
#[test]
fn a_pickle_asks_the_parts_before_its_support() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // The table alone: every shape in it is empty, so the pickle stands nowhere.
    assert!(!survives(
        &survival,
        &mut TestWorld::new(SEA_PICKLE, SAND),
        SEA_PICKLE
    ));

    let allow = Asked {
        state: SEA_PICKLE,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers_both(None, Some(allow), || survives(
        &survival,
        &mut TestWorld::new(SEA_PICKLE, SAND),
        SEA_PICKLE
    )));
    let refuse = Asked {
        state: SEA_PICKLE,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(false),
    };
    assert!(!answers_both(None, Some(refuse), || survives(
        &survival,
        &mut TestWorld::new(SEA_PICKLE, SAND),
        SEA_PICKLE
    )));
    // The soil's answer is asked first here too.
    let soil = Asked {
        state: SEA_PICKLE,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    assert!(answers_both(Some(soil), None, || survives(
        &survival,
        &mut TestWorld::new(SEA_PICKLE, SAND),
        SEA_PICKLE
    )));
}

/// A block whose template asks no ground reaches no ground part even with no rule in the
/// table: the mod block the table does not cover is unsupported whatever stands under it,
/// as a modded torch must be (#17943).
#[test]
fn a_rule_less_block_whose_template_asks_no_ground_asks_no_part() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    let allow = Asked {
        state: LANTERN,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(true),
    };
    let before = ASKS.load(Ordering::SeqCst);
    let mut world = TestWorld::new(LANTERN, SAND);
    assert!(matches!(
        answers_both(Some(allow), Some(allow), || survival.can_survive(
            &mut world,
            LANTERN,
            PLANT
        )),
        Err(SurvivalError::Unsupported(state)) if state == LANTERN
    ));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before,
        "a template that asks no ground asks no part"
    );
}

/// Soul fire shares the vegetation rule but asks no ground: the tag the table holds for
/// it decides alone, while a plant of the same rule still asks its parts (#17943).
#[test]
fn soul_fire_keeps_its_tag_where_a_plant_of_its_rule_asks_the_ground() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);

    // The table alone: soul fire stands on its base blocks, not on grass.
    assert!(survives(
        &survival,
        &mut TestWorld::new(SOUL_FIRE, SAND),
        SOUL_FIRE
    ));
    assert!(!survives(
        &survival,
        &mut TestWorld::new(SOUL_FIRE, GRASS),
        SOUL_FIRE
    ));

    // The parts refuse, and neither is asked: the tag answers.
    let refuse = Asked {
        state: SOUL_FIRE,
        ground: Some(SAND),
        at: GROUND,
        answer: Some(false),
    };
    let before = ASKS.load(Ordering::SeqCst);
    assert!(answers_both(Some(refuse), Some(refuse), || survives(
        &survival,
        &mut TestWorld::new(SOUL_FIRE, SAND),
        SOUL_FIRE
    )));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before,
        "soul fire asks no ground part"
    );

    // Short grass, the same rule in a template that asks its ground, is refused by a
    // part that refuses ground the tag holds.
    let refuse = Asked {
        state: SHORT_GRASS,
        ground: Some(GRASS),
        at: GROUND,
        answer: Some(false),
    };
    assert!(!answers(&PLACE_ON, refuse, || survives(
        &survival,
        &mut TestWorld::new(SHORT_GRASS, GRASS),
        SHORT_GRASS
    )));
}

/// The lower halves of small dripleaf and of a double plant ask the ground their templates
/// ask before the tags the table holds for them decide; the upper halves keep their check
/// on the half below and ask nothing, as the live game has them (`level/survive.rs`).
#[test]
fn the_lower_halves_of_the_half_plants_ask_the_ground_before_their_tags() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let survival = halves();
    let lower = [DRIPLEAF_LOWER, TALL_LOWER];

    // The table alone: the lower halves stand on the grass both tags hold, not on sand.
    for plant in lower {
        assert!(survives(
            &survival,
            &mut TestWorld::new(plant, GRASS),
            plant
        ));
        assert!(!survives(
            &survival,
            &mut TestWorld::new(plant, SAND),
            plant
        ));
    }

    // A ground part's yes stands either of them where no tag holds the ground...
    for plant in lower {
        let allow = Asked {
            state: plant,
            ground: Some(SAND),
            at: GROUND,
            answer: Some(true),
        };
        assert!(answers(&PLACE_ON, allow, || survives(
            &survival,
            &mut TestWorld::new(plant, SAND),
            plant
        )));
    }
    // ... its no refuses them ground the tags hold ...
    for plant in lower {
        let refuse = Asked {
            state: plant,
            ground: Some(GRASS),
            at: GROUND,
            answer: Some(false),
        };
        assert!(!answers(&PLACE_ON, refuse, || survives(
            &survival,
            &mut TestWorld::new(plant, GRASS),
            plant
        )));
    }
    // ... and the soil's answer is asked first here too.
    for plant in lower {
        let soil = Asked {
            state: plant,
            ground: Some(SAND),
            at: GROUND,
            answer: Some(true),
        };
        assert!(answers_both(Some(soil), None, || survives(
            &survival,
            &mut TestWorld::new(plant, SAND),
            plant
        )));
    }

    // The upper halves stand on their lower half and ask no part, which refuses here.
    let before = ASKS.load(Ordering::SeqCst);
    let refuse = Asked {
        state: TALL_UPPER,
        ground: Some(TALL_LOWER),
        at: GROUND,
        answer: Some(false),
    };
    assert!(answers_both(Some(refuse), Some(refuse), || survives(
        &survival,
        &mut TestWorld::new(TALL_UPPER, TALL_LOWER),
        TALL_UPPER
    )));
    let refuse = Asked {
        state: DRIPLEAF_UPPER,
        ground: Some(DRIPLEAF_LOWER),
        at: GROUND,
        answer: Some(false),
    };
    assert!(answers(&PLACE_ON, refuse, || survives(
        &survival,
        &mut TestWorld::new(DRIPLEAF_UPPER, DRIPLEAF_LOWER),
        DRIPLEAF_UPPER
    )));
    assert_eq!(
        ASKS.load(Ordering::SeqCst),
        before,
        "the upper halves ask no part"
    );
}

/// Each plant rule reads its ground once, as vanilla's `canSurvive` does before it asks
/// `mayPlaceOn`, and hands that state to the parts: the parity harnesses compare every
/// level read, and a second read of the ground broke four of them.
#[test]
fn the_plant_rules_read_their_ground_once() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install_hooks();
    let tags = tags();
    let survival = survival(&tags);
    for (plant, ground, light) in [
        (WHEAT, FARMLAND, 15),
        (SHORT_GRASS, GRASS, 15),
        (SOUL_FIRE, SAND, 15),
        (MUSHROOM, GRASS, 0),
        (SEA_PICKLE, GRASS, 15),
        (CRYSTAL, GRASS, 15),
    ] {
        let mut world = TestWorld::new(plant, ground).with_light(light);
        // The mod plant no part answers for is unsupported, after its one read.
        let _ = survival.can_survive(&mut world, plant, PLANT);
        assert_eq!(world.reads, [GROUND], "{plant:?} reads its ground once");
    }
    let survival = halves();
    for plant in [DRIPLEAF_LOWER, TALL_LOWER] {
        let mut world = TestWorld::new(plant, GRASS);
        assert!(survives(&survival, &mut world, plant));
        assert_eq!(world.reads, [GROUND], "{plant:?} reads its ground once");
    }
}
