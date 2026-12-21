use super::*;
use crate::game::api_values::install_parts;
use horizon_world::registry::{BlockRegistry, BlockStateId};
use mod_api::{
    DatapackFieldKind, DatapackValue, FeatureError, Hooks, ModEntry, Registrar, RegistrationContext,
};

/// `{"type": "test:pillar", "height": h, "lean": l}`: a column of `block`, h high, standing on
/// the heightmap's surface at the origin, written only where the world has air; it leans by
/// one draw of the random when `lean` (default `true`) is set.
struct Pillar {
    block: BlockKey,
}
fn pillar_config() -> Vec<DatapackField> {
    vec![
        DatapackField::required("height", DatapackFieldKind::Int { min: 1, max: 16 }),
        DatapackField::with_default("lean", DatapackFieldKind::Bool, DatapackValue::Bool(true)),
    ]
}
impl FeatureType for Pillar {
    fn place(
        &self,
        context: &mut dyn FeatureContext,
        [x, _, z]: [i32; 3],
    ) -> Result<bool, FeatureError> {
        let Some(DatapackValue::Int(height)) = context.config().get("height").cloned() else {
            return Ok(false);
        };
        let lean = matches!(
            context.config().get("lean"),
            Some(DatapackValue::Bool(true))
        );
        let Some(ground) = context.height(HeightmapType::WorldSurfaceWg, x, z) else {
            return Ok(false);
        };
        if context.sea_level().is_none_or(|sea| ground <= sea)
            || context.noise_biome_is([x >> 2, ground >> 2, z >> 2], "test:plateau") != Some(true)
        {
            return Ok(false);
        }
        let state = context.state(self.block);
        let lean = if lean {
            context.random().next_int_bound(2)
        } else {
            0
        };
        let mut placed = false;
        for dy in 0..height as i32 {
            let pos = [x + lean, ground + dy, z];
            if context.block(pos).is_some_and(|s| context.is_air(s)) {
                let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
                placed |= context.set_block(pos, state, flags);
            }
        }
        Ok(placed)
    }
}

/// The engine's side of placement: air everywhere except a stone at (1, 65, 0), a surface at 64,
/// and every write recorded.
struct World {
    registry: &'static BlockRegistry,
    air: BlockStateId,
    stone: BlockStateId,
    biome: Option<&'static str>,
    seed: Option<i64>,
    dimension: Option<&'static str>,
    writes: Vec<([i32; 3], BlockStateId)>,
    /// Each write's flags, in order.
    flags: Vec<i32>,
    /// The face-support and vine-attachment questions the mod asked, in order.
    sturdy_asks: Vec<([i32; 3], horizon_core::geometry::Direction, FaceSupport)>,
    attach_asks: Vec<([i32; 3], horizon_core::geometry::Direction)>,
    /// The occlusion questions the mod asked, in order.
    occlude_asks: Vec<[i32; 3]>,
}
impl World {
    fn new(registry: &'static BlockRegistry) -> Self {
        Self {
            registry,
            air: registry.default_state("minecraft:air").unwrap(),
            stone: registry.default_state("minecraft:stone").unwrap(),
            biome: None,
            seed: Some(0),
            dimension: Some("minecraft:overworld"),
            writes: Vec::new(),
            flags: Vec::new(),
            sturdy_asks: Vec::new(),
            attach_asks: Vec::new(),
            occlude_asks: Vec::new(),
        }
    }
    fn with_biome(mut self, biome: &'static str) -> Self {
        self.biome = Some(biome);
        self
    }
}
impl ModFeatureWorld for World {
    fn can_occlude(&mut self, position: [i32; 3]) -> Option<bool> {
        self.occlude_asks.push(position);
        Some(position[1] == 70)
    }
    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: horizon_core::geometry::Direction,
        support: FaceSupport,
    ) -> Option<bool> {
        use horizon_core::geometry::Direction;
        self.sturdy_asks.push((position, direction, support));
        Some(matches!(
            (direction, support),
            (Direction::North, FaceSupport::Full) | (Direction::Up, FaceSupport::Center)
        ))
    }
    fn can_attach_to(
        &mut self,
        position: [i32; 3],
        direction: horizon_core::geometry::Direction,
    ) -> Option<bool> {
        self.attach_asks.push((position, direction));
        Some(direction == horizon_core::geometry::Direction::West)
    }
    fn registry(&self) -> Option<&BlockRegistry> {
        Some(self.registry)
    }
    fn block(&mut self, position: [i32; 3]) -> Option<BlockStateId> {
        Some(if position == [1, 65, 0] {
            self.stone
        } else {
            self.air
        })
    }
    fn block_in_tag(&mut self, _: [i32; 3], _: &str) -> Option<bool> {
        None
    }
    fn biome(&mut self, _: [i32; 3]) -> Option<&str> {
        self.biome
    }
    fn sea_level(&mut self) -> Option<i32> {
        Some(63)
    }
    fn noise_biome_is(&mut self, [x, y, z]: [i32; 3], id: &str) -> Option<bool> {
        Some(id == "test:plateau" && x >= 0 && y == 16 && z == 0)
    }
    fn ensure_can_write(&mut self, _: [i32; 3]) -> bool {
        true
    }
    fn set_block(&mut self, position: [i32; 3], state: BlockStateId, flags: i32) -> bool {
        self.writes.push((position, state));
        self.flags.push(flags);
        true
    }
    fn height(
        &mut self,
        _: horizon_world::heightmap::HeightmapType,
        _: i32,
        _: i32,
    ) -> Option<i32> {
        Some(64)
    }
    fn seed(&mut self) -> Option<i64> {
        self.seed
    }
    fn dimension(&mut self) -> Option<&str> {
        self.dimension
    }
    fn min_y(&mut self) -> Option<i32> {
        Some(-64)
    }
    fn max_y(&mut self) -> Option<i32> {
        Some(319)
    }
}

/// A random whose bounded draws are always `next`.
struct Fixed(i32);
impl ModFeatureRandom for Fixed {
    fn next_int(&mut self) -> i32 {
        self.0
    }
    fn next_int_bound(&mut self, _: i32) -> i32 {
        self.0
    }
    fn next_long(&mut self) -> i64 {
        0
    }
    fn next_float(&mut self) -> f32 {
        0.0
    }
    fn next_double(&mut self) -> f64 {
        0.0
    }
    fn next_boolean(&mut self) -> bool {
        false
    }
    fn next_gaussian(&mut self) -> f64 {
        0.0
    }
}

/// Air and stone, before the game has bound the mods' block snapshot to them.
fn unbound_registry() -> &'static BlockRegistry {
    let facts = serde_json::json!({
        "states": [
            ["air", true, false, "", {"id":"minecraft:air","properties":{}}],
            ["stone", false, false, "", {"id":"minecraft:stone","properties":{}}]
        ],
        "defaults":{"minecraft:air":0,"minecraft:stone":1}
    });
    Box::leak(Box::new(
        BlockRegistry::from_facts_json(facts.to_string().as_bytes()).unwrap(),
    ))
}

/// Air and stone, resolved for the mods as the game resolves a world's blocks.
fn registry() -> &'static BlockRegistry {
    let registry = unbound_registry();
    crate::game::api_values::resolve_block_definitions(registry).unwrap();
    registry
}

/// The `test:pillar` type as the engine sees it, without a mod's registration.
fn pillar_adapter() -> TypeAdapter {
    TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:pillar",
        },
        config: pillar_config().into(),
        feature_type: Arc::new(Pillar {
            block: mod_api::__private::block_key("minecraft:stone").unwrap(),
        }),
    }
}

/// The engine finds the mod's type under its namespaced id; the decoded feature places the
/// mod's block where the mod said, in the engine's state ids, through the engine's world and
/// random.
#[test]
fn a_registered_feature_type_decodes_and_places_through_the_engine_world() {
    struct Registers;
    #[mod_api::__subscriptions]
    impl Hooks for Registers {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let block = r.block_key("minecraft:stone");
            r.register_feature_type("pillar", pillar_config(), Pillar { block });
        }
    }
    install_parts(&[ModEntry::new("test", Box::new(Registers))]).unwrap();
    let registry = registry();
    let types = installed_feature_types();
    let pillar = types["test:pillar"]
        .decode(r#"{"type":"test:pillar","height":3}"#)
        .unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        pillar.place(&mut world, &mut Fixed(1), [0, 70, 0]),
        Ok(true)
    );
    // Leaning by the draw (x + 1), from the surface up; (1, 65, 0) is stone already.
    let stone = world.stone;
    assert_eq!(world.writes, [([1, 64, 0], stone), ([1, 66, 0], stone)]);
    assert_eq!(
        pillar.place(&mut world, &mut Fixed(1), [-1, 70, 0]),
        Ok(false)
    );
    assert_eq!(world.writes.len(), 2);
    assert_eq!(world.flags, [3, 3]);
}

/// The game reads a feature's config against the type's schema: a field the JSON leaves out
/// takes its default, and a value out of its field's bounds, a key the schema lacks or a
/// missing required field leaves the feature undecoded, naming the field.
#[test]
fn a_features_config_is_decoded_against_the_types_schema() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let pillar = pillar_adapter();
    // `lean` defaults to true: the column leans by the draw.
    let leaning = pillar
        .decode(r#"{"type":"test:pillar","height":1}"#)
        .unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        leaning.place(&mut world, &mut Fixed(1), [4, 70, 0]),
        Ok(true)
    );
    assert_eq!(world.writes, [([5, 64, 0], world.stone)]);
    let upright = pillar
        .decode(r#"{"type":"test:pillar","height":1,"lean":false}"#)
        .unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        upright.place(&mut world, &mut Fixed(1), [4, 70, 0]),
        Ok(true)
    );
    assert_eq!(world.writes, [([4, 64, 0], world.stone)]);

    let refused = |json: &str| pillar.decode(json).err().unwrap_or_default();
    let too_tall = refused(r#"{"type":"test:pillar","height":99}"#);
    assert!(
        too_tall.contains("OutOfRange") && too_tall.contains("height"),
        "{too_tall}"
    );
    let unknown = refused(r#"{"type":"test:pillar","height":2,"width":2}"#);
    assert!(
        unknown.contains("UnknownField") && unknown.contains("width"),
        "{unknown}"
    );
    let missing = refused(r#"{"type":"test:pillar"}"#);
    assert!(
        missing.contains("MissingField") && missing.contains("height"),
        "{missing}"
    );
}

/// A feature decoded before the game has bound its mod block snapshot to the world's registry
/// (as worldgen data can load first) fails a placement made while it is unbound, rather than
/// placing nothing silently, and places normally once the registry is bound.
#[test]
fn a_feature_decoded_before_the_block_snapshot_is_bound_places_once_it_is() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    // The mod's block keys come from registration, before any world's registry exists; another
    // registry's resolution stands in for that here.
    registry();
    let adapter = pillar_adapter();
    let registry = unbound_registry();
    let pillar = adapter
        .decode(r#"{"type":"test:pillar","height":1,"lean":false}"#)
        .unwrap();
    let mut world = World::new(registry);
    let unbound = pillar.place(&mut world, &mut Fixed(0), [0, 70, 0]);
    assert!(
        unbound.as_ref().is_err_and(|e| e.contains("not bound")),
        "{unbound:?}"
    );
    assert!(world.writes.is_empty());

    crate::game::api_values::resolve_block_definitions(registry).unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        pillar.place(&mut world, &mut Fixed(0), [0, 70, 0]),
        Ok(true)
    );
    assert_eq!(world.writes, [([0, 64, 0], world.stone)]);
}

/// `{"type": "breaker:boulder"}`: its `place` panics, saying which mod call the thread was in.
struct Breaks;
impl FeatureType for Breaks {
    fn place(&self, _: &mut dyn FeatureContext, _: [i32; 3]) -> Result<bool, FeatureError> {
        let call = mod_api::content::crash::current_native_call().expect("inside a mod call");
        panic!(
            "{} {} {}",
            call.id,
            call.hook,
            call.part.unwrap_or_default()
        )
    }
}

/// A panic in the mod's `place` is not caught: it leaves the adapter as a panic, for the game's
/// crash path, while the thread is marked as inside that mod's call of that type. The mark ends
/// with the call.
#[test]
fn a_panic_in_a_mod_feature_propagates_naming_the_mod_and_type() {
    drop(mod_platform::content::crash::enter_native_mod(
        mod_api::content::crash::ModCall {
            id: "test",
            hook: "setup",
            part: None,
        },
    ));
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let breaks = TypeAdapter {
        owner: Owner {
            mod_id: "breaker",
            id: "breaker:boulder",
        },
        config: Arc::new([]),
        feature_type: Arc::new(Breaks),
    };
    let broken = breaks.decode(r#"{"type":"breaker:boulder"}"#).unwrap();
    let mut world = World::new(registry);
    let placed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        broken.place(&mut world, &mut Fixed(0), [0, 0, 0])
    }));
    let payload = placed.expect_err("place panics");
    assert_eq!(
        payload.downcast_ref::<String>().map(String::as_str),
        Some("breaker place breaker:boulder")
    );
    assert!(mod_api::content::crash::current_native_call().is_none());
}

/// `{"type": "test:flags"}`: two stones above the origin, the lower written with `CLIENTS`
/// alone, the upper with `INVISIBLE | SKIP_BLOCK_ENTITY_SIDE_EFFECTS`, as some vanilla features
/// write.
struct Flagged {
    block: BlockKey,
}
impl FeatureType for Flagged {
    fn place(
        &self,
        context: &mut dyn FeatureContext,
        [x, y, z]: [i32; 3],
    ) -> Result<bool, FeatureError> {
        let state = context.state(self.block);
        let lower = context.set_block([x, y, z], state, BlockUpdateFlags::CLIENTS);
        let hidden = BlockUpdateFlags::INVISIBLE | BlockUpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS;
        let upper = context.set_block([x, y + 1, z], state, hidden);
        Ok(lower && upper)
    }
}

/// A feature's block writes reach the world with the flags the feature chose, not only
/// `NEIGHBORS | CLIENTS`: vanilla's 2 and 260 both write.
#[test]
fn a_features_block_writes_keep_their_flags() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let flagged = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:flags",
        },
        config: Arc::new([]),
        feature_type: Arc::new(Flagged {
            block: mod_api::__private::block_key("minecraft:stone").unwrap(),
        }),
    };
    let feature = flagged.decode(r#"{"type":"test:flags"}"#).unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [2, 70, 3]),
        Ok(true)
    );
    let stone = world.stone;
    assert_eq!(world.writes, [([2, 70, 3], stone), ([2, 71, 3], stone)]);
    assert_eq!(world.flags, [2, 260]);
}

/// `{"type": "test:probe"}`: asks the context what the block at the origin supports and keeps
/// the answers.
struct Probe {
    answers: Arc<std::sync::Mutex<Vec<Option<bool>>>>,
}
impl FeatureType for Probe {
    fn place(&self, context: &mut dyn FeatureContext, pos: [i32; 3]) -> Result<bool, FeatureError> {
        use mod_api::{BlockFace, SupportType};
        let answers = vec![
            context.is_face_sturdy(pos, BlockFace::North, SupportType::Full),
            context.is_face_sturdy(pos, BlockFace::South, SupportType::Full),
            context.is_face_sturdy(pos, BlockFace::Up, SupportType::Center),
            context.is_face_sturdy(pos, BlockFace::Up, SupportType::Rigid),
            context.can_attach_to(pos, BlockFace::West),
            context.can_attach_to(pos, BlockFace::East),
        ];
        *self.answers.lock().unwrap() = answers;
        Ok(true)
    }
}

/// A mod feature's face-support and vine-attachment questions reach the engine's world with the
/// right directions and support kinds, and its answers come back; the rigid support is not
/// backed during worldgen, so it is never asked and answers `None`.
#[test]
fn a_features_face_sturdy_and_attach_questions_reach_the_world() {
    use horizon_core::geometry::Direction;
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:probe",
        },
        config: Arc::new([]),
        feature_type: Arc::new(Probe {
            answers: answers.clone(),
        }),
    };
    let feature = probe.decode(r#"{"type":"test:probe"}"#).unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [4, 70, 5]),
        Ok(true)
    );
    assert_eq!(
        *answers.lock().unwrap(),
        [
            Some(true),
            Some(false),
            Some(true),
            None,
            Some(true),
            Some(false)
        ]
    );
    let at = [4, 70, 5];
    assert_eq!(
        world.sturdy_asks,
        [
            (at, Direction::North, FaceSupport::Full),
            (at, Direction::South, FaceSupport::Full),
            (at, Direction::Up, FaceSupport::Center),
        ]
    );
    assert_eq!(
        world.attach_asks,
        [(at, Direction::West), (at, Direction::East)]
    );
}

/// `{"type": "test:occlude"}`: asks whether the block at the origin and the one above occlude.
struct OccludeProbe {
    answers: Arc<std::sync::Mutex<Vec<Option<bool>>>>,
}
impl FeatureType for OccludeProbe {
    fn place(&self, context: &mut dyn FeatureContext, pos: [i32; 3]) -> Result<bool, FeatureError> {
        let answers = vec![
            context.can_occlude(pos),
            context.can_occlude([pos[0], pos[1] + 1, pos[2]]),
        ];
        *self.answers.lock().unwrap() = answers;
        Ok(true)
    }
}

/// A mod features question reaches the engines world with the position asked,
/// and its answer comes back.
#[test]
fn a_features_can_occlude_question_reaches_the_world() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:occlude",
        },
        config: Arc::new([]),
        feature_type: Arc::new(OccludeProbe {
            answers: answers.clone(),
        }),
    };
    let feature = probe.decode(r#"{"type":"test:occlude"}"#).unwrap();
    let mut world = World::new(registry);
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [4, 70, 5]),
        Ok(true)
    );
    assert_eq!(*answers.lock().unwrap(), [Some(true), Some(false)]);
    assert_eq!(world.occlude_asks, [[4, 70, 5], [4, 71, 5]]);
}

/// Each type a mod may not register is refused at startup, naming the mod.
#[test]
fn invalid_feature_types_refuse_registration() {
    struct Invalid;
    #[mod_api::__subscriptions]
    impl Hooks for Invalid {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let block = r.block_key("minecraft:stone");
            r.register_feature_type("pillar", pillar_config(), Pillar { block });
            r.register_feature_type("pillar", pillar_config(), Pillar { block });
            r.register_feature_type("other:pillar", pillar_config(), Pillar { block });
            r.register_feature_type("Pillar", pillar_config(), Pillar { block });
            let inverted = vec![DatapackField::required(
                "height",
                DatapackFieldKind::Int { min: 9, max: 1 },
            )];
            r.register_feature_type("inverted", inverted, Pillar { block });
        }
    }
    let errors = install_parts(&[ModEntry::new("test", Box::new(Invalid))]).unwrap_err();
    let expected = [
        "test registered feature type test:pillar twice",
        "test declares \"other:pillar\" in unowned namespace \"other\"",
        "test declares invalid identifier \"test:Pillar\"",
        "test registered feature type test:inverted with an invalid config schema",
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:?}");
    for (error, expected) in errors.iter().zip(expected) {
        assert!(error.contains(expected), "{error}");
    }
}

/// A schema field named `type` is refused at startup: feature JSON's `"type"` names the
/// feature type, so the field could never be read from a feature's config.
#[test]
fn a_schema_field_named_type_is_refused_at_registration() {
    struct Typed;
    #[mod_api::__subscriptions]
    impl Hooks for Typed {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let block = r.block_key("minecraft:stone");
            let mut config = pillar_config();
            config.push(DatapackField::with_default(
                "type",
                DatapackFieldKind::Bool,
                DatapackValue::Bool(false),
            ));
            r.register_feature_type("typed", config, Pillar { block });
        }
    }
    let errors = install_parts(&[ModEntry::new("test", Box::new(Typed))]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]
            .contains("test registered feature type test:typed with a config field named \"type\""),
        "{}",
        errors[0]
    );
}

/// A wasm mod's registrar has only the operations that cross to wasm; its registration of a
/// feature type stops loading, naming the type.
#[test]
#[should_panic(expected = "feature type \"boulder\": a wasm mod cannot register a feature type")]
fn a_wasm_mods_feature_type_is_refused_by_name() {
    struct Guest;
    impl mod_api::FeaturesRegistrar for Guest {}
    mod_api::FeaturesRegistrar::add_feature_type(
        &mut Guest,
        "boulder",
        Vec::new(),
        Arc::new(Breaks),
    );
}

/// A feature type that queries `context.biome(origin)` and places stone only when the queried
/// biome key matches its expected key; records every `BiomeKey` it observed.
struct BiomePlacer {
    expected: std::sync::Mutex<Option<BiomeKey>>,
    seen: std::sync::Mutex<Vec<Option<BiomeKey>>>,
    block: BlockKey,
}
impl FeatureType for BiomePlacer {
    fn place(
        &self,
        context: &mut dyn FeatureContext,
        origin: [i32; 3],
    ) -> Result<bool, FeatureError> {
        let biome = context.biome(origin);
        self.seen.lock().unwrap().push(biome);
        if biome.is_some() && biome == *self.expected.lock().unwrap() {
            let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
            let state = context.state(self.block);
            return Ok(context.set_block(origin, state, flags));
        }
        Ok(false)
    }
}

/// `FeatureContext::biome` resolves the engine biome through the worker's published biome-key
/// snapshot, returning keys from the active snapshot generation and `None` when either the
/// world or the snapshot has no answer.
#[test]
fn a_feature_queries_the_published_biome_key_snapshot_and_places_by_biome() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let placer = Arc::new(BiomePlacer {
        expected: std::sync::Mutex::new(None),
        seen: std::sync::Mutex::new(Vec::new()),
        block: mod_api::__private::block_key("minecraft:stone").unwrap(),
    });
    let adapter = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:biome_placer",
        },
        config: Arc::new([]),
        feature_type: placer.clone(),
    };
    let feature = adapter.decode(r#"{"type":"test:biome_placer"}"#).unwrap();

    // No biome-key snapshot published yet: biome() answers None and places nothing.
    let mut world = World::new(registry).with_biome("minecraft:plains");
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [2, 64, 3]),
        Ok(false)
    );
    assert!(world.writes.is_empty());
    assert_eq!(placer.seen.lock().unwrap().pop(), Some(None));

    // Generation 1 snapshot published: plains matches plains key; desert does not; None stays None.
    let gen1 = Arc::new(mod_api::__private::BiomeKeys::new(
        1,
        ["minecraft:plains", "minecraft:desert"],
    ));
    let plains_gen1 = gen1.key("minecraft:plains").unwrap();
    let desert_gen1 = gen1.key("minecraft:desert").unwrap();
    super::super::native_worldgen::publish_biome_keys(registry, Some(gen1));
    *placer.expected.lock().unwrap() = Some(plains_gen1);

    let mut plains_world = World::new(registry).with_biome("minecraft:plains");
    assert_eq!(
        feature.place(&mut plains_world, &mut Fixed(0), [2, 64, 3]),
        Ok(true)
    );
    assert_eq!(plains_world.writes, [([2, 64, 3], plains_world.stone)]);
    assert_eq!(placer.seen.lock().unwrap().pop(), Some(Some(plains_gen1)));

    let mut desert_world = World::new(registry).with_biome("minecraft:desert");
    assert_eq!(
        feature.place(&mut desert_world, &mut Fixed(0), [2, 64, 3]),
        Ok(false)
    );
    assert!(desert_world.writes.is_empty());
    assert_eq!(placer.seen.lock().unwrap().pop(), Some(Some(desert_gen1)));

    let mut unavailable_world = World::new(registry);
    assert_eq!(
        feature.place(&mut unavailable_world, &mut Fixed(0), [2, 64, 3]),
        Ok(false)
    );
    assert_eq!(placer.seen.lock().unwrap().pop(), Some(None));

    // Generation 2 snapshot (e.g. after reload): biome() returns the new generation's key,
    // which no longer equals the old generation's key.
    let gen2 = Arc::new(mod_api::__private::BiomeKeys::new(
        2,
        ["minecraft:plains", "minecraft:desert"],
    ));
    let plains_gen2 = gen2.key("minecraft:plains").unwrap();
    assert_ne!(plains_gen1, plains_gen2);
    super::super::native_worldgen::publish_biome_keys(registry, Some(gen2));

    let mut reloaded_world = World::new(registry).with_biome("minecraft:plains");
    assert_eq!(
        feature.place(&mut reloaded_world, &mut Fixed(0), [2, 64, 3]),
        Ok(false)
    );
    assert_eq!(placer.seen.lock().unwrap().pop(), Some(Some(plains_gen2)));
}

#[test]
fn feature_context_forwards_seed_and_dimension() {
    use std::sync::Mutex;

    struct Recorder(Arc<Mutex<Vec<(Option<i64>, Option<String>)>>>);
    impl FeatureType for Recorder {
        fn place(
            &self,
            context: &mut dyn FeatureContext,
            _: [i32; 3],
        ) -> Result<bool, FeatureError> {
            let seed = context.seed();
            let dimension = context.dimension().map(str::to_owned);
            self.0.lock().unwrap().push((seed, dimension));
            Ok(true)
        }
    }

    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry = registry();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let adapter = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:recorder",
        },
        config: Arc::new([]),
        feature_type: Arc::new(Recorder(seen.clone())),
    };
    let feature = adapter.decode(r#"{"type":"test:recorder"}"#).unwrap();

    let mut world = World::new(registry);
    world.seed = Some(42);
    world.dimension = Some("minecraft:the_nether");
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [0, 64, 0]),
        Ok(true)
    );

    world.seed = None;
    world.dimension = None;
    assert_eq!(
        feature.place(&mut world, &mut Fixed(0), [0, 64, 0]),
        Ok(true)
    );

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (Some(42), Some("minecraft:the_nether".to_owned())),
            (None, None),
        ]
    );
}
