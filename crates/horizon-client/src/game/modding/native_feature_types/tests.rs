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
    failed: bool,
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
            failed: false,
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
    fn failed(&self) -> bool {
        self.failed
    }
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
pub(in crate::game) struct Fixed(pub(in crate::game) i32);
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
pub(in crate::game) fn registry() -> &'static BlockRegistry {
    let registry = unbound_registry();
    crate::game::api_values::resolve_block_definitions(registry).unwrap();
    registry
}

/// The `test:pillar` type as the engine sees it, without a mod's registration.
fn pillar_adapter() -> TypeAdapter {
    TypeAdapter {
        disabled: Arc::default(),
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

#[test]
fn refusal_is_not_a_fault_but_an_explicit_callback_error_disables_the_type() {
    struct Choice;
    impl FeatureType for Choice {
        fn place(
            &self,
            _: &mut dyn FeatureContext,
            [x, ..]: [i32; 3],
        ) -> Result<bool, FeatureError> {
            match x {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(FeatureError::new(std::io::Error::other("bad height"))),
            }
        }
    }
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let mut world = World::new(registry());
    let choice = TypeAdapter {
        owner: Owner {
            mod_id: "example",
            id: "example:choice",
        },
        disabled: Arc::default(),
        config: Arc::from([]),
        feature_type: Arc::new(Choice),
    };
    let feature = choice.decode(r#"{"type":"example:choice"}"#).unwrap();
    let place = |world: &mut World, x| feature.place(world, &mut Fixed(0), [x, 0, 0]);
    assert_eq!(place(&mut world, 0), Ok(false));
    assert_eq!(place(&mut world, 1), Ok(true));
    world.failed = true;
    assert_eq!(place(&mut world, 2).unwrap_err(), "bad height");
    world.failed = false;
    assert_eq!(place(&mut world, 1), Ok(true));
    let reason = place(&mut world, 2).unwrap_err();
    assert!(reason.contains("Mod example feature type example:choice"));
    assert!(reason.contains("bad height"));
    assert!(place(&mut world, 1).unwrap_err().contains("disabled"));
}

#[test]
fn an_engine_panic_is_not_a_callback_fault() {
    struct Read;
    impl FeatureType for Read {
        fn place(
            &self,
            context: &mut dyn FeatureContext,
            _: [i32; 3],
        ) -> Result<bool, FeatureError> {
            Ok(context.random().next_int_bound(4) == 1)
        }
    }
    struct BrokenRandom;
    impl ModFeatureRandom for BrokenRandom {
        fn next_int_bound(&mut self, _: i32) -> i32 {
            // The crash hook decides whether to write the report here, before unwinding.
            std::panic::panic_any((
                "engine random",
                mod_api::content::crash::in_recovery_scope(),
            ))
        }
        fn next_int(&mut self) -> i32 {
            unreachable!()
        }
        fn next_long(&mut self) -> i64 {
            unreachable!()
        }
        fn next_float(&mut self) -> f32 {
            unreachable!()
        }
        fn next_double(&mut self) -> f64 {
            unreachable!()
        }
        fn next_boolean(&mut self) -> bool {
            unreachable!()
        }
        fn next_gaussian(&mut self) -> f64 {
            unreachable!()
        }
    }
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let mut world = World::new(registry());
    let feature = TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:read",
        },
        disabled: Arc::default(),
        config: Arc::from([]),
        feature_type: Arc::new(Read),
    }
    .decode(r#"{"type":"test:read"}"#)
    .unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        feature.place(&mut world, &mut BrokenRandom, [0; 3])
    }));
    assert_eq!(
        panic.unwrap_err().downcast_ref::<(&str, bool)>(),
        Some(&("engine random", false))
    );
    assert_eq!(feature.place(&mut world, &mut Fixed(1), [0; 3]), Ok(true));
}

fn faulty_feature(callback: impl FeatureType, disabled: Arc<AtomicBool>) -> Arc<dyn ModFeature> {
    TypeAdapter {
        owner: Owner {
            mod_id: "test",
            id: "test:faulty",
        },
        disabled,
        config: Arc::from([]),
        feature_type: Arc::new(callback),
    }
    .decode(r#"{"type":"test:faulty"}"#)
    .unwrap()
}

#[test]
fn a_successful_context_read_during_unwind_keeps_the_mod_panic_contained() {
    struct ReadOnDrop<'a>(&'a mut dyn FeatureContext, &'a AtomicBool);
    impl Drop for ReadOnDrop<'_> {
        fn drop(&mut self) {
            self.1.store(
                self.0.seed() == Some(0) && mod_api::content::crash::in_recovery_scope(),
                Ordering::Relaxed,
            );
        }
    }
    struct Broken(Arc<AtomicBool>);
    impl FeatureType for Broken {
        fn place(
            &self,
            context: &mut dyn FeatureContext,
            _: [i32; 3],
        ) -> Result<bool, FeatureError> {
            let _cleanup = ReadOnDrop(context, &self.0);
            panic!("broken placement")
        }
    }
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let mut world = World::new(registry());
    let read = Arc::<AtomicBool>::default();
    let feature = faulty_feature(Broken(read.clone()), Arc::default());
    let mut place = || {
        feature
            .place(&mut world, &mut Fixed(0), [0; 3])
            .unwrap_err()
    };
    assert!(place().contains("broken placement"));
    assert!(read.load(Ordering::Relaxed));
    assert!(place().ends_with("disabled for this session"));
}

#[test]
fn a_panicking_payload_is_dropped_under_recovery_after_disabling_its_feature() {
    #[derive(Clone)]
    struct Broken {
        disabled: Arc<AtomicBool>,
        recovered: Arc<AtomicBool>,
    }
    struct Payload(Broken);
    impl Drop for Payload {
        fn drop(&mut self) {
            self.0.recovered.store(
                self.0.disabled.load(Ordering::Acquire)
                    && mod_api::content::crash::in_recovery_scope(),
                Ordering::Relaxed,
            );
            panic!("payload cleanup")
        }
    }
    impl FeatureType for Broken {
        fn place(&self, _: &mut dyn FeatureContext, _: [i32; 3]) -> Result<bool, FeatureError> {
            std::panic::panic_any(Payload(self.clone()))
        }
    }
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let mut world = World::new(registry());
    let recovered = Arc::<AtomicBool>::default();
    let disabled = Arc::<AtomicBool>::default();
    let feature = faulty_feature(
        Broken {
            disabled: disabled.clone(),
            recovered: recovered.clone(),
        },
        disabled,
    );
    let mut place = || {
        feature
            .place(&mut world, &mut Fixed(0), [0; 3])
            .unwrap_err()
    };
    assert!(place().contains("non-string payload"));
    assert!(recovered.load(Ordering::Relaxed));
    assert!(place().ends_with("disabled for this session"));
}

/// A caught panic disables every configuration of the broken type, including those decoded
/// later and called on another worker. A different registration can still place.
#[test]
fn a_panic_in_a_mod_feature_disables_only_its_type_across_workers() {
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
        disabled: Arc::default(),
        owner: Owner {
            mod_id: "breaker",
            id: "breaker:boulder",
        },
        config: Arc::new([]),
        feature_type: Arc::new(Breaks),
    };
    let broken = breaks.decode(r#"{"type":"breaker:boulder"}"#).unwrap();
    let mut world = World::new(registry);
    let other = breaks.decode(r#"{"type":"breaker:boulder"}"#).unwrap();
    let error = broken
        .place(&mut world, &mut Fixed(0), [0, 0, 0])
        .unwrap_err();
    assert!(
        error.contains("Mod breaker feature type breaker:boulder"),
        "{error}"
    );
    assert!(error.contains("breaker place breaker:boulder"), "{error}");
    assert!(mod_api::content::crash::current_native_call().is_none());
    let later = breaks.decode(r#"{"type":"breaker:boulder"}"#).unwrap();
    std::thread::spawn(move || {
        for feature in [broken, other, later] {
            let error = feature
                .place(&mut world, &mut Fixed(0), [0, 0, 0])
                .unwrap_err();
            assert_eq!(
                error,
                "Mod breaker feature type breaker:boulder disabled for this session"
            );
        }
    })
    .join()
    .unwrap();
    let pillar = pillar_adapter()
        .decode(r#"{"type":"test:pillar","height":2}"#)
        .unwrap();
    let mut world = World::new(registry);
    assert_eq!(pillar.place(&mut world, &mut Fixed(0), [0, 0, 0]), Ok(true));
    assert_eq!(
        world.writes,
        [([0, 64, 0], world.stone), ([0, 65, 0], world.stone)]
    );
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
        disabled: Arc::default(),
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
        disabled: Arc::default(),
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
        disabled: Arc::default(),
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

#[test]
#[ignore = "daily"]
fn full_chunk_feature_entities_commit_to_saves_and_tracking_clients_only_on_success() {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
    use horizon_client::{chunk::Chunk, save};
    use horizon_core::{nbt::Tag, position::BlockPos};

    // The executable freezes the feature registry at startup.
    if run_fresh_cases(
        "game::native_feature_types::tests::full_chunk_feature_entities_commit_to_saves_and_tracking_clients_only_on_success",
        "HORIZON_ATOMIC_FEATURE_CHILD",
        &["live"],
    ) {
        return;
    }
    struct PlaceChest(BlockKey);
    impl FeatureType for PlaceChest {
        fn place(&self, ctx: &mut dyn FeatureContext, at: [i32; 3]) -> Result<bool, FeatureError> {
            let chest = ctx.state(self.0);
            let flags =
                BlockUpdateFlags::INVISIBLE | BlockUpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS;
            assert!(ctx.ensure_can_write(at));
            for refused in [[32, 64, 4], [4, 320, 4]] {
                assert!(!ctx.ensure_can_write(refused));
                assert!(!ctx.set_block(refused, chest, flags));
                assert!(!ctx.block_entity(refused, Compound::new()));
            }
            let changed = ctx.set_block(at, chest, flags);
            assert_eq!(ctx.block(at), Some(chest));
            assert!(!ctx.set_block(at, chest, flags), "already staged");
            assert!(!ctx.block_entity([at[0], at[1] + 1, at[2]], Compound::new()));
            let name = if changed { "Cache" } else { "Second" };
            let nbt = Compound::from([("CustomName".into(), Tag::String(name.into()))]);
            assert!(ctx.block_entity(at, nbt));
            match at[0] {
                1 => Ok(false),
                2 => Err(FeatureError::new(std::io::Error::other("after chest"))),
                3 => panic!("after chest"),
                _ => Ok(true),
            }
        }
    }
    struct Registers;
    #[mod_api::__subscriptions]
    impl Hooks for Registers {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let chest = r.block_key("minecraft:chest");
            for name in ["cache", "broken", "panics"] {
                r.register_feature_type(name, vec![], PlaceChest(chest));
            }
        }
    }
    let mods: mod_api::Mods = vec![ModEntry::new("test", Box::new(Registers))].into();
    mod_platform::__private::install(mods.clone());
    install_parts(&mods).unwrap();
    with_game(|game| {
        install();
        game.options.dedicated = Some(Vec::new());
        game.install_live_features();
        for x in -1..=1 {
            for z in -1..=1 {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        let registry = &game.pack.assets.registry.clone();
        let place = |game: &mut crate::game::Game<'_>, name: &str, x| {
            let json = format!(r#"{{"type":"test:{name}"}}"#);
            game.with_level(|b, level, ticks| {
                b.place_inline_feature(level, ticks, &json, BlockPos::new(x, 64, 4))
            })
            .unwrap()
            .0
        };
        game.world.modified.clear();
        game.world.dirty_sections.clear();
        game.world.block_log = Some(Vec::new());
        for (name, x) in [
            ("cache", 1),
            ("broken", 2),
            ("panics", 3),
            ("broken", 5),
            ("panics", 6),
        ] {
            assert!(!place(game, name, x));
            assert_eq!(
                game.world.block(x, 64, 4),
                registry.default_state("minecraft:air").unwrap()
            );
            assert!(!game.world.block_entities.contains_key(&(x, 64, 4)));
            assert!(game.world.modified.is_empty());
            assert!(game.world.dirty_sections.is_empty());
            assert!(game.world.block_log.as_ref().unwrap().is_empty());
            assert!(game.level_events.is_empty());
        }
        let at = (4, 64, 4);
        for name in ["Cache", "Second"] {
            game.world.modified.clear();
            game.world.block_log.as_mut().unwrap().clear();
            assert!(place(game, "cache", 4));
            game.process_level_events().unwrap();
            assert_eq!(
                game.world.block(4, 64, 4),
                registry.default_state("minecraft:chest").unwrap()
            );
            assert_eq!(game.world.block_name(at), Some(&Tag::String(name.into())));
            assert!(game.world.modified.contains(&(0, 0)));
            // Even the second placement, which only updates NBT, reaches tracking clients.
            assert!(game.world.block_log.as_ref().unwrap().contains(&at));
            let resident = game.world.chunks.get(&(0, 0)).unwrap();
            let snapshot = game.with_entities([resident]).remove(0);
            let encoded = save::encode(&snapshot, registry, game.res.biomes());
            let Tag::List(tags) = encoded.tag.get("block_entities").unwrap() else {
                panic!("missing entities")
            };
            assert!(tags.iter().any(|tag| tag.get("CustomName")
                == Some(&Tag::String(name.into()))
                && tag.get("x") == Some(&Tag::Int(4))
                && tag.get("z") == Some(&Tag::Int(4))));
            let decoded = save::decode(&encoded, registry, game.res.biomes()).unwrap();
            assert!(decoded.block_entities.iter().any(|(key, _)| *key == at));
        }
    });
}

#[test]
fn a_feature_entity_uses_the_block_type_and_cannot_redirect_its_coordinates() {
    use horizon_core::nbt::Tag;
    let pos = [-7, 60, 3];
    let payload = Compound::from([
        ("CustomName".into(), Tag::String("Cache".into())),
        ("x".into(), Tag::Int(17)),
    ]);
    assert!(feature_entity("minecraft:stone", pos, payload.clone()).is_none());
    let saved = Tag::Compound(feature_entity("minecraft:chest", pos, payload).unwrap());
    assert_eq!(
        saved.get("id"),
        Some(&Tag::String("minecraft:chest".into()))
    );
    assert_eq!(saved.get("CustomName"), Some(&Tag::String("Cache".into())));
    assert_eq!(saved.get("x"), Some(&Tag::Int(-7)));
    for bad in [Tag::String("minecraft:barrel".into()), Tag::Int(4)] {
        assert!(
            feature_entity("minecraft:chest", pos, Compound::from([("id".into(), bad)])).is_none()
        );
    }
    assert!(
        feature_entity(
            "minecraft:chest",
            pos,
            Compound::from([("invalid".into(), Tag::End)])
        )
        .is_none()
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
        disabled: Arc::default(),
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
        disabled: Arc::default(),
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
