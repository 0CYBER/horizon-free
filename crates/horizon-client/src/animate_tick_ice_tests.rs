use super::*;
use horizon_world::chunk::BlockState as StateSpec;

/// 26.4.1's `IceBlock`, `IceCrystalBlock` and `IcicleBlock` `animateTick`: ice over water and under
/// air creaks when it is ice for eight blocks on all four sides, an ice crystal chimes over packed
/// ice, and a hanging icicle sheds snow dust. The odds are `nextInt(10000)`, `nextInt(250)` and
/// `nextFloat() <= 0.02`.
#[test]
#[ignore = "daily"]
fn ice_creaks_ice_crystals_chime_and_icicles_shed_snow() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let assets = crate::assets::Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let facts = BlockFacts::load(&root, registry).unwrap();
    let collision = crate::collisions::load(&root, registry).unwrap();
    let tables = AnimateTables::load(&root, registry).unwrap();
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .unwrap();
    let state = |name: &str| registry.default_state(name).unwrap();
    let seed = |hits: &dyn Fn(&mut LegacyRandom) -> bool| {
        (0..)
            .find(|&seed| hits(&mut LegacyRandom::new(seed)))
            .unwrap()
    };
    // What the block at 0 64 0 plays and spawns once, over `below` and with `others` around it.
    let run = |block, below, others: &[([i32; 3], BlockStateId)], seed| {
        let mut world = World::new(facts.air, 0);
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            let chunk = crate::chunk::Chunk::empty(x, z);
            world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
        for n in -8..=8 {
            world.set(n, 64, 0, state("minecraft:ice")).unwrap();
            world.set(0, 64, n, state("minecraft:ice")).unwrap();
        }
        world.set(0, 64, 0, block).unwrap();
        world.set(0, 63, 0, below).unwrap();
        for &([x, y, z], other) in others {
            world.set(x, y, z, other).unwrap();
        }
        let ctx = AnimateContext {
            enchant_power: &EnchantPower::default(),
            world: &world,
            facts: &facts,
            collision: &collision,
            biomes: &biomes,
            registry,
            raining_at: &|_| false,
            height_no_leaves: &|_| 0,
            firefly_bush_sounds: false,
            creaking_active: false,
            sky_darken: 0,
            marker: None,
            model_offset: &|_, _, _| None,
            gateway_particles: &|_, _| 0,
            thundering: false,
            ultrawarm: false,
        };
        let mut engine = ParticleEngine::new(
            &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
            &Default::default(),
            &Default::default(),
        );
        engine.seed_randoms(seed, 9, 0);
        engine.created_requests = Some(Vec::new());
        engine.camera = [0.5, 65.0, 0.5];
        block_animate_tick(&tables, &mut engine, &ctx, block, [0, 64, 0], [0, 64, 0]);
        let dust: Vec<_> = (engine.created_requests.take().unwrap().into_iter())
            .map(|(options, at, _)| (options.ty, at))
            .collect();
        (engine.sounds, dust)
    };
    let heard = |name| (vec![(name, [0.0, 64.0, 0.0], 1.0, 1.0, false)], vec![]);
    let silent = (vec![], vec![]);

    let (water, stone) = (state("minecraft:water"), state("minecraft:stone"));
    let creak = seed(&|r| r.next_int_bound(10000).unwrap() == 0);
    for ice in [
        "minecraft:ice",
        "minecraft:frosted_ice",
        "minecraft:brittle_ice",
    ] {
        let creaks = run(state(ice), water, &[], creak);
        assert_eq!(creaks, heard("minecraft:block.ice.ambient"), "{ice}");
    }
    let ice = state("minecraft:ice");
    assert_eq!(run(ice, stone, &[], creak), silent, "not over water");
    let covered = [([0, 65, 0], stone)];
    assert_eq!(run(ice, water, &covered, creak), silent, "not under air");
    let shore = [([0, 64, -8], stone)];
    assert_eq!(run(ice, water, &shore, creak), silent, "ice for 7 blocks");
    assert_eq!(run(ice, water, &[], creak + 1), silent, "the odds");

    let crystal = state("minecraft:ice_crystal");
    let chime = seed(&|r| r.next_int_bound(250).unwrap() == 0);
    let packed = state("minecraft:packed_ice");
    let chimes = run(crystal, packed, &[], chime);
    assert_eq!(chimes, heard("minecraft:block.ice_crystal.ambient"));
    assert_eq!(run(crystal, stone, &[], chime), silent);

    let icicle = |direction: &str| {
        let mut spec: StateSpec = registry.state(state("minecraft:icicle")).unwrap().clone();
        for (key, value) in [("vertical_direction", direction), ("thickness", "tip")] {
            spec.properties.insert(key.into(), value.into());
        }
        registry.resolve(&spec).unwrap()
    };
    let shed = seed(&|r| r.next_float() <= 0.02);
    let (sounds, dust) = run(icicle("down"), facts.air, &[], shed);
    assert!(sounds.is_empty());
    assert_eq!(dust, [(T::FallingDust, [0.5, 64.25, 0.5])]);
    assert_eq!(run(icicle("up"), facts.air, &[], shed), silent, "upward");
}
