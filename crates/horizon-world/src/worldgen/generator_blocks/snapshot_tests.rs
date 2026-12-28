use super::*;
use crate::block_support::SupportType;
use horizon_core::geometry::Direction;

/// The tables a snapshot restores answer every state as the files do: the
/// shapes (their geometry and the shared empty and full-block identities),
/// the context shapes, the support faces and the block properties.
#[test]
fn a_snapshot_restores_the_tables_the_files_give() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        });
    let dir = root.join("worldgen/blocks");
    if !dir.join("block-properties.nbt").exists() || !root.join("facts.json").exists() {
        eprintln!("skipping: no worldgen block tables at {}", dir.display());
        return;
    }
    let registry: &'static BlockRegistry =
        Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let cache = std::env::temp_dir().join(format!(
        "horizon-worldgen-blocks-snapshot-{}",
        std::process::id()
    ));
    let mut fresh = super::super::read_tables(&dir, registry).unwrap();
    // A state taking its shapes from its block entity (a mod's: vanilla has none) decides the
    // collision registry's facts as the files give them.
    fresh.0.block_entity_shapes.insert(BlockStateId(1));
    assert!(
        read_from(&cache, &dir, registry).is_none(),
        "no snapshot yet"
    );
    write_to(
        &cache,
        &dir,
        registry,
        &Snapshot::capture(&fresh),
        &stamps(&dir).unwrap(),
    )
    .unwrap();
    let restored = read_from(&cache, &dir, registry).expect("the snapshot just written");
    let _ = std::fs::remove_dir_all(&cache);

    let same_collisions = |a: &CachedCollisionRegistry<'_>, b: &CachedCollisionRegistry<'_>| {
        assert_eq!(a.shapes.len(), b.shapes.len());
        let (empty, block) = (VoxelShape::empty(), VoxelShape::block());
        for (i, (x, y)) in a.shapes.iter().zip(b.shapes.iter()).enumerate() {
            assert_eq!(x.boxes(), y.boxes(), "shape {i}");
            assert_eq!(x.discrete_bounds(), y.discrete_bounds(), "shape {i}");
            assert_eq!(x.is_cube(), y.is_cube(), "shape {i}");
            assert_eq!(
                x.cube_coordinate_axes(),
                y.cube_coordinate_axes(),
                "shape {i}"
            );
            assert_eq!(
                x.same_identity(&empty),
                y.same_identity(&empty),
                "shape {i}"
            );
            assert_eq!(
                x.same_identity(&block),
                y.same_identity(&block),
                "shape {i}"
            );
        }
        assert_eq!(a.state_shapes, b.state_shapes);
        assert_eq!(a.grid_count, b.grid_count);
        assert_eq!(a.canonical_identities, b.canonical_identities);
        assert_eq!(a.contexts, b.contexts);
        assert_eq!(a.outline_edges, b.outline_edges);
        assert_eq!(a.scaffolding_collision, b.scaffolding_collision);
        assert_eq!(a.block_entity_shapes, b.block_entity_shapes);
    };
    same_collisions(&fresh.0, &restored.0);
    same_collisions(&fresh.2.cached.shapes, &restored.2.cached.shapes);
    for id in 0..registry.len() {
        let id = BlockStateId(id as u32);
        for direction in Direction::ALL {
            for support in [SupportType::Full, SupportType::Center, SupportType::Rigid] {
                assert_eq!(
                    fresh
                        .2
                        .cached
                        .is_face_sturdy(id, direction, support)
                        .unwrap(),
                    restored
                        .2
                        .cached
                        .is_face_sturdy(id, direction, support)
                        .unwrap(),
                );
            }
        }
    }
    assert_eq!(fresh.2.dynamic.len(), restored.2.dynamic.len());
    let (a, b) = (&fresh.1, &restored.1);
    assert_eq!(a.states, b.states);
    assert_eq!(a.occlusion_faces.states, b.occlusion_faces.states);
    assert!(a.definitions.keys().eq(b.definitions.keys()));
    for (name, d) in &a.definitions {
        assert_eq!(
            definition_bits(*d),
            definition_bits(b.definitions[name]),
            "{name}"
        );
    }
}
