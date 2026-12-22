use super::{BlockCollisionRegistry, BlockFacts, HashMap, ParticleLevel, World};

pub(super) fn with_empty_particle_level(test: impl FnOnce(&ParticleLevel<'_>)) {
    use {
        horizon_core::nbt::Tag,
        horizon_world::{
            DATA_VERSION,
            collision::CachedCollisionRegistry,
            registry::{BlockRegistry, BlockStateId},
        },
    };
    let states = || Tag::List(vec![Tag::String("minecraft:air".into())]);
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", states()),
        ("defaults", Tag::compound([("minecraft:air", Tag::Int(0))])),
    ]))
    .unwrap();
    let cached = CachedCollisionRegistry::from_nbt(
        &Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("states", states()),
            ("shapes", Tag::List(vec![])),
            ("cached_shapes", Tag::IntArray(vec![-1])),
        ]),
        &registry,
    )
    .unwrap();
    let collision = BlockCollisionRegistry::new(std::sync::Arc::new(cached)).unwrap();
    let facts = BlockFacts {
        states: Default::default(),
        contacts: Default::default(),
        air: BlockStateId(0),
        woods: HashMap::new(),
        sign_texts: HashMap::new(),
        experience: Default::default(),
    };
    let world = World::new(BlockStateId(0), 0);
    test(&ParticleLevel {
        world: &world,
        facts: &facts,
        collision: &collision,
        player: None,
        cached_chunk: std::cell::Cell::new(None),
    });
}
