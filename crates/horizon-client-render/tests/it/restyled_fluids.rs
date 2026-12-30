//! A mod's `FluidModel` for vanilla's water and lava, through the real load and mesher: the
//! sprites and tint it names replace vanilla's, and lava drawn with water's sprites goes with the
//! translucent quads. Needs prepared resources. The one test here that registers fluid models.
use horizon_assets::resource_source::ResourceRoot;
use horizon_client_render::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y},
    fluid_models,
    mesher::{MeshTables, Mesher, SectionMesh},
    models,
};
use horizon_mod_package::content::FluidModel;

fn lava_and_water() -> (SectionMesh, Vec<u16>) {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client/26.4.1")
        });
    let assets = Assets::load(&root).unwrap();
    let facts = BlockFacts::load(&root, &assets.registry).unwrap();
    let biomes = Biomes::load(&ResourceRoot::directory(root.clone())).unwrap();
    let render = assets
        .reload(&ResourceRoot::directory(root.clone()))
        .unwrap();
    let visibility = models::load_visibility(&root, &assets.registry).unwrap();
    let tables = MeshTables::new(&assets, &render, &facts, visibility.clone(), None).unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for (x, block) in [(3, "minecraft:lava"), (11, "minecraft:water")] {
        let state = assets.registry.default_state(block).unwrap().0;
        chunk.set(x, MIN_Y + 4, 8, state);
    }
    let region = [[Some(&chunk); 3]; 3];
    let mesh = Mesher {
        nether_shading: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: false,
        looks: false,
        assets: &assets,
        render: &render,
        tables: &tables,
        biomes: &biomes,
        visibility,
        zoom: horizon_core::biome::BiomeZoom::new(0),
        blend_radius: 0,
        smooth_lighting: false,
        cutout_leaves: true,
        opaque_ice: false,
        translucent_layers: &[],
        leaf_culling: horizon_client_render::graphics::LeafCullingMode::Off,
        hidden_states: &[],
        part_tables: &Default::default(),
        model_data: &[],
    }
    .mesh(&region, 0);
    let layers = [
        "water_still",
        "water_flow",
        "water_overlay",
        "lava_still",
        "lava_flow",
    ]
    .map(|name| render.sprite_layers[&format!("minecraft:block/{name}")] as u16);
    (mesh, layers.to_vec())
}

#[test]
#[ignore = "daily"]
fn a_model_restyles_vanillas_lava_and_water() {
    // Without a mod: lava is solid with its own sprite.
    fluid_models::register(vec![]);
    let (vanilla, layers) = lava_and_water();
    let lava_still = layers[3];
    assert!(vanilla.solid.iter().any(|v| v.layer == lava_still));
    let water = &layers[..3];
    assert!(vanilla.translucent.iter().all(|v| water.contains(&v.layer)));
    let water_quads = vanilla.translucent.len();

    fluid_models::register(vec![
        FluidModel {
            fluid: "minecraft:lava".into(),
            still: Some("minecraft:block/water_still".into()),
            flowing: Some("minecraft:block/water_flow".into()),
            tint: Some(0xFF_0000),
            ..FluidModel::default()
        },
        FluidModel {
            fluid: "minecraft:water".into(),
            tint: Some(0x00_FF00),
            ..FluidModel::default()
        },
    ]);
    let (restyled, _) = lava_and_water();
    fluid_models::register(vec![]);
    assert!(restyled.solid.is_empty(), "lava left the solid quads");
    assert!(restyled.translucent.len() > water_quads);
    assert!(
        restyled
            .translucent
            .iter()
            .all(|v| water.contains(&v.layer))
    );
    // Packed colours hold red in the low byte. Lava's top is red, water's green, both at full
    // shade, each looked for only where that fluid stands.
    let top = |x: f32, tint: u32| {
        restyled
            .translucent
            .iter()
            .any(|v| (x - 0.01..x + 1.01).contains(&v.pos[0]) && v.color & 0xFF_FFFF == tint)
    };
    assert!(top(3.0, 0x00_00FF), "lava is not drawn with its tint");
    assert!(top(11.0, 0x00_FF00), "water is not drawn with its tint");
}
