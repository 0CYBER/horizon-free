//! Face sprite pickers (`register_face_sprite_pickers`) on a synthetic world: two cube blocks
//! drawing one sprite, no prepared game resources.
use super::mod_sprites::FacePickers;
use super::*;
use crate::assets::{Properties, SpritePixels};
use horizon_world::registry::BlockRegistry;
use mod_api::__private::parts_installation::block_key;
use mod_api::__private::render_registrations::RegisteredPicker;
use mod_api::{
    BlockAndTintGetter, BlockMetadata, BlockState as ModState, BlockStateError, BlockStateRecord,
    FaceSpritePicker, FaceSpritePickerRegistry, FaceSpritePickers, PickedFace, SpritePick,
    StateConstraint,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const CASING: u32 = 1;
const OTHER: u32 = 2;
/// The layer the test gives the sheet of joined tiles no model names.
const SHEET: u16 = 9;
const CASING_SPRITE: &str = "fixture:block/casing";
const SHEET_SPRITE: &str = "fixture:block/casing_connected";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Metadata that reads nothing: the pickers below compare states only.
struct NoMetadata;
impl BlockMetadata for NoMetadata {
    fn name(&self, _: mod_api::BlockKey) -> Result<&str, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn property(&self, _: BlockStateRecord, _: &str) -> Result<Option<&str>, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn visit_properties(
        &self,
        _: BlockStateRecord,
        _: &mut dyn FnMut(&str, &str),
    ) -> Result<(), BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn with(
        &self,
        _: BlockStateRecord,
        _: &str,
        _: &str,
    ) -> Result<BlockStateRecord, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn of(
        &self,
        _: mod_api::BlockKey,
        _: &[StateConstraint],
    ) -> Result<BlockStateRecord, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
}

struct World {
    _scratch: Scratch,
    assets: Assets,
    render: RenderAssets,
    tables: MeshTables,
    biomes: Biomes,
    /// The layer of the casing's own sprite.
    casing: u16,
    /// The layer of the pack's connected-texture tile ([`world_with`]), if any.
    ctm_tile: Option<u16>,
}

/// Air, `fixture:casing` and `fixture:other`: both blocks full cubes drawing `CASING_SPRITE` on
/// every side.
fn world() -> World {
    world_with(false)
}

/// [`world`], with a pack's connected-texture rule that draws every face of a casing with a tile
/// of its own when `ctm`: the layer [`World::ctm_tile`].
fn world_with(ctm: bool) -> World {
    let path = std::env::temp_dir().join(format!(
        "face-sprites-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let write = |name: &str, value: serde_json::Value| {
        let file = path.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, value.to_string()).unwrap();
    };
    let registry = json!({"defaults":{"minecraft:air":0,"fixture:casing":1,"fixture:other":2},"states":[
        ["air",true,false,"","minecraft:air"],
        ["casing",false,false,"","fixture:casing"],
        ["other",false,false,"","fixture:other"]
    ]});
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        BlockRegistry::from_facts_json(registry.to_string().as_bytes()).unwrap(),
    ));
    let faces: serde_json::Map<String, serde_json::Value> =
        ["down", "up", "north", "south", "west", "east"]
            .into_iter()
            .map(|side| (side.to_string(), json!({"texture":"#all"})))
            .collect();
    write(
        "assets/fixture/models/block/cube.json",
        json!({
            "textures":{"all":CASING_SPRITE},
            "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":faces}]
        }),
    );
    for block in ["casing", "other"] {
        write(
            &format!("assets/fixture/blockstates/{block}.json"),
            json!({"variants":{"":{"model":"fixture:block/cube"}}}),
        );
    }
    let png = path.join("assets/fixture/textures/block/casing.png");
    std::fs::create_dir_all(png.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(std::fs::File::create(png).unwrap(), 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[90, 90, 90, 255])
        .unwrap();
    let facts: BTreeMap<String, serde_json::Value> = ["fixture:casing", "fixture:other"]
        .into_iter()
        .map(|b| (b.to_string(), json!({"schema":{},"states":[{}]})))
        .collect();
    let ctm_dir = path.join("assets/fixture/optifine/ctm");
    if ctm {
        std::fs::create_dir_all(&ctm_dir).unwrap();
        std::fs::write(
            ctm_dir.join("casing.properties"),
            "matchBlocks=fixture:casing\nmethod=fixed\ntiles=0\n",
        )
        .unwrap();
        let mut encoder =
            png::Encoder::new(std::fs::File::create(ctm_dir.join("0.png")).unwrap(), 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[200, 30, 30, 255])
            .unwrap();
    }
    let mut sprites = crate::sprites::Sprites::new(
        horizon_assets::resource_source::ResourceSource::directory(path.clone()),
    );
    let catalog = crate::models::StateModels::from_facts(
        &horizon_assets::resource_source::ResourceSource::directory(path.clone()),
        registry,
        &["fixture:casing", "fixture:other"],
        &mut sprites,
        &facts,
    )
    .unwrap();
    let casing = sprites.layers[CASING_SPRITE] as u16;
    assert_ne!(casing, SHEET);
    let source = horizon_assets::resource_source::ResourceSource::directory(path.clone());
    let connected = crate::connected::ConnectedTextures::load(
        &source,
        horizon_optifine::ctm::load(&source),
        registry,
        &mut sprites,
        |_| false,
        |_, _| Some(u32::from(casing)),
        |_| None,
    );
    assert_eq!(connected.is_empty(), !ctm);
    let ctm_tile = sprites
        .layers
        .iter()
        .find(|(name, _)| name.contains("optifine/ctm"))
        .map(|(_, &layer)| layer as u16);
    assert!(ctm_tile.is_none_or(|tile| tile != casing && tile != SHEET));
    let mut sprite_layers = sprites.layers.clone();
    sprite_layers.insert(SHEET_SPRITE.into(), u32::from(SHEET));
    let render = RenderAssets {
        sprite_size: 1,
        sprite_minimum_size: 1,
        pixels: SpritePixels::new(vec![255; 4]),
        oversized_pixels: Default::default(),
        missing_sprites: Default::default(),
        lightmaps: None,
        texture_layers: u32::from(SHEET) + 1,
        model_catalog: catalog,
        model_library: Err("unused synthetic item models".into()),
        model_placements: vec![],
        model_gallery: vec![],
        animations: vec![],
        sprite_layers,
        emissive: vec![],
        translucent_layers: vec![false; usize::from(SHEET) + 1],
        sprite_mips: vec![],
        pbr_normals: vec![],
        pbr_specular: vec![],
        pbr_size: 1,
        connected,
        fusion: Default::default(),
        better_grass: None,
        mod_animations: Default::default(),
        mod_pipelines: Default::default(),
        generation: 1,
    };
    let assets = Assets {
        registry,
        properties: Properties::for_tests(&[
            (true, false, false, false),
            (false, false, false, false),
            (false, false, false, false),
        ]),
        material_states: [BlockStateId(0); 6],
        blocks_fluid_flow: Default::default(),
    };
    let air = super::part_tables_tests::air();
    let info = vec![
        air,
        Info { model: true, ..air },
        Info { model: true, ..air },
    ];
    let mut tables = MeshTables {
        solid: vec![false; 3],
        full_faces: vec![0; 3],
        ao_info: lighting::AoInfo::build_table(&info),
        state_flags: StateFlags::build_table(&info),
        info: info.into(),
        visibility: FaceVisibility::empty(),
        water_still: 0,
        water_flow: 0,
        water_overlay: 0,
        lava_still: 0,
        lava_flow: 0,
        animated_layers: vec![false],
        colormaps: Vec::new(),
        water_colormap: None,
        mod_fluids: vec![],
        mod_tints: Default::default(),
        section_geometry: std::sync::Arc::new([]),
        face_pickers: Default::default(),
    };
    static METADATA: NoMetadata = NoMetadata;
    let state = |slot| ModState::from(BlockStateRecord::new(block_key(slot), 0));
    tables.mod_tints.values = Some(ModTintValues {
        states: [state(0), state(1), state(2)].into(),
        metadata: &METADATA,
    });
    let maps = path.join("assets/minecraft/textures/colormap");
    std::fs::create_dir_all(&maps).unwrap();
    for name in ["grass", "foliage", "dry_foliage"] {
        std::fs::copy(
            path.join("assets/fixture/textures/block/casing.png"),
            maps.join(format!("{name}.png")),
        )
        .unwrap();
    }
    write(
        "data/minecraft/worldgen/biome/plains.json",
        json!({"temperature":0.5,"downfall":0.5,"effects":{"water_color":4159204}}),
    );
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        path.clone(),
    ))
    .unwrap();
    World {
        _scratch: Scratch(path),
        assets,
        render,
        tables,
        biomes,
        casing,
        ctm_tile,
    }
}

impl World {
    /// The pickers `register` registers, as a resource load applies them.
    fn pick_with(&mut self, register: impl FnOnce(&mut FaceSpritePickerRegistry)) {
        let mut registry = FaceSpritePickerRegistry::default();
        register(&mut registry);
        let registered: Vec<RegisteredPicker> = registry
            .into_registrations()
            .into_iter()
            .map(RegisteredPicker::new)
            .collect();
        self.tables.face_pickers = FacePickers::new(
            self.assets.registry,
            &self.render.sprite_layers,
            Box::leak(registered.into_boxed_slice()),
        );
    }

    /// The solid quads of the section holding `blocks` (state, position), each as the block it
    /// belongs to, its sprite layer and its UVs.
    fn quads(&self, blocks: &[(u32, [i32; 3])]) -> Vec<([i32; 3], u16, [[f32; 2]; 4])> {
        let mut chunk = Chunk::with_layout(0, 0, crate::chunk::ColumnLayout::new(0, 16).unwrap());
        for &(state, [x, y, z]) in blocks {
            chunk.set(x, y, z, state);
        }
        let region = [
            [None, None, None],
            [None, Some(&chunk), None],
            [None, None, None],
        ];
        let mut mesher = Mesher {
            hidden_states: &[],
            model_data: &[],
            part_tables: Default::default(),
            nether_shading: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: false,
            looks: false,
            assets: &self.assets,
            render: &self.render,
            tables: &self.tables,
            biomes: &self.biomes,
            visibility: FaceVisibility::empty(),
            zoom: BiomeZoom::new(0),
            blend_radius: 0,
            smooth_lighting: false,
            cutout_leaves: true,
            opaque_ice: false,
            translucent_layers: &[],
            leaf_culling: LeafCullingMode::Off,
        };
        let mesh = mesher.mesh(&region, 0);
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| {
                let p = q.map(|v| glam::Vec3::from(v.pos));
                let normal = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
                let centre = (p[0] + p[1] + p[2] + p[3]) / 4.0 - normal * 0.5;
                let block = centre.floor().to_array().map(|c| c as i32);
                (block, q[0].layer & !OPAQUE_LAYER, q.map(|v| v.uv()))
            })
            .collect()
    }
}

/// The smallest and largest u and v of `uvs`: `[u0, v0, u1, v1]`.
fn bounds(uvs: &[[f32; 2]; 4]) -> [f32; 4] {
    let (u, v) = (uvs.map(|c| c[0]), uvs.map(|c| c[1]));
    let min = |a: [f32; 4]| a.into_iter().fold(f32::MAX, f32::min);
    let max = |a: [f32; 4]| a.into_iter().fold(f32::MIN, f32::max);
    [min(u), min(v), max(u), max(v)]
}

fn close(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
}

/// Joins a casing to a casing east of it: the top right quarter of the sheet.
struct JoinEast;
impl FaceSpritePicker for JoinEast {
    fn pick(&self, face: &PickedFace<'_>, level: &dyn BlockAndTintGetter) -> SpritePick {
        let [x, y, z] = face.pos;
        if level.block_state([x + 1, y, z]) == *face.state {
            SpritePick::Sprite {
                sprite: 1,
                uv: [0.5, 0.0, 1.0, 0.5],
            }
        } else {
            SpritePick::Keep
        }
    }
}

/// Create's casings and vaults: a face draws the sheet's tile only where the picker joins it to
/// its neighbour, and blocks the picker doesn't name keep their sprite even where they would.
#[test]
fn a_picker_changes_a_face_only_where_its_neighbour_joins() {
    let mut world = world();
    world.pick_with(|r| {
        r.register(
            std::sync::Arc::new(JoinEast),
            vec!["fixture:casing".into()],
            vec![CASING_SPRITE.into(), SHEET_SPRITE.into()],
        )
    });
    let quads = world.quads(&[
        (CASING, [2, 3, 4]),
        (CASING, [3, 3, 4]),
        (CASING, [8, 3, 4]),
        (OTHER, [9, 3, 4]),
        (OTHER, [8, 3, 8]),
        (OTHER, [9, 3, 8]),
    ]);
    assert_eq!(quads.len(), 6 * 6, "every face of six cubes");
    for (block, layer, uvs) in quads {
        if block == [2, 3, 4] {
            assert_eq!(layer, SHEET, "the joined casing's faces draw the sheet");
            assert!(close(bounds(&uvs), [0.5, 0.0, 1.0, 0.5]), "{uvs:?}");
        } else {
            assert_eq!(layer, world.casing, "{block:?} keeps its sprite");
            assert!(close(bounds(&uvs), [0.0, 0.0, 1.0, 1.0]), "{uvs:?}");
        }
    }
}

/// Counts the faces it is asked about and keeps them.
struct Count(AtomicUsize);
impl FaceSpritePicker for Count {
    fn pick(&self, _: &PickedFace<'_>, _: &dyn BlockAndTintGetter) -> SpritePick {
        self.0.fetch_add(1, Ordering::Relaxed);
        SpritePick::Keep
    }
}

/// Unrelated blocks and faces never call into the mod: only the faces of a picker's blocks that
/// draw one of its sprites ask it.
#[test]
fn a_picker_is_asked_only_by_its_blocks_faces_that_draw_its_sprites() {
    let mut world = world();
    let blocks = [
        (CASING, [2, 3, 4]),
        (OTHER, [6, 3, 4]),
        (CASING, [10, 3, 4]),
    ];
    let sheet_only = std::sync::Arc::new(Count(AtomicUsize::new(0)));
    let casing = std::sync::Arc::new(Count(AtomicUsize::new(0)));
    world.pick_with(|r| {
        r.register(
            sheet_only.clone(),
            vec!["fixture:other".into()],
            vec![SHEET_SPRITE.into()],
        );
        r.register(
            casing.clone(),
            vec!["fixture:casing".into()],
            vec![CASING_SPRITE.into()],
        );
    });
    world.quads(&blocks);
    assert_eq!(sheet_only.0.load(Ordering::Relaxed), 0);
    assert_eq!(
        casing.0.load(Ordering::Relaxed),
        2 * 6,
        "two casings, six faces each"
    );
}

/// Answers `Keep`, or a pick the face cannot draw.
struct Answer(SpritePick);
impl FaceSpritePicker for Answer {
    fn pick(&self, _: &PickedFace<'_>, _: &dyn BlockAndTintGetter) -> SpritePick {
        self.0
    }
}

/// `Keep`, a sprite past the registration's list and a rectangle outside the sprite all leave
/// the mesh exactly as it is with no picker at all.
#[test]
fn kept_and_refused_picks_leave_the_mesh_as_without_a_picker() {
    let mut world = world();
    let blocks = [(CASING, [2, 3, 4]), (CASING, [3, 3, 4]), (OTHER, [6, 3, 4])];
    let without = world.quads(&blocks);
    assert!(
        without
            .iter()
            .all(|(_, layer, uvs)| *layer == world.casing
                && close(bounds(uvs), [0.0, 0.0, 1.0, 1.0]))
    );
    for answer in [
        SpritePick::Keep,
        SpritePick::Sprite {
            sprite: 2,
            uv: [0.0, 0.0, 1.0, 1.0],
        },
        SpritePick::Sprite {
            sprite: 1,
            uv: [0.0, 0.0, 1.5, 1.0],
        },
    ] {
        world.pick_with(|r| {
            r.register(
                std::sync::Arc::new(Answer(answer)),
                vec!["fixture:casing".into()],
                vec![CASING_SPRITE.into(), SHEET_SPRITE.into()],
            )
        });
        assert_eq!(world.quads(&blocks), without, "{answer:?}");
    }
}

/// A pack's connected textures and a mod's picker on one block: the faces the picker draws its
/// sheet on skip the pack's rule, and the faces it keeps still take the pack's tile.
#[test]
fn a_picked_face_skips_the_packs_connected_textures_and_a_kept_one_does_not() {
    let mut world = world_with(true);
    let tile = world.ctm_tile.expect("the pack's tile");
    world.pick_with(|r| {
        r.register(
            std::sync::Arc::new(JoinEast),
            vec!["fixture:casing".into()],
            vec![CASING_SPRITE.into(), SHEET_SPRITE.into()],
        )
    });
    let quads = world.quads(&[(CASING, [2, 3, 4]), (CASING, [3, 3, 4])]);
    assert_eq!(quads.len(), 2 * 6, "every face of two cubes");
    for (block, layer, _) in quads {
        if block == [2, 3, 4] {
            assert_eq!(
                layer, SHEET,
                "the picked faces draw the sheet, not the pack's tile"
            );
        } else {
            assert_eq!(layer, tile, "the kept faces take the pack's tile");
        }
    }
}

/// Counts the faces it is asked about and panics on each.
struct Panics(AtomicUsize);
impl FaceSpritePicker for Panics {
    fn pick(&self, _: &PickedFace<'_>, _: &dyn BlockAndTintGetter) -> SpritePick {
        self.0.fetch_add(1, Ordering::Relaxed);
        panic!("a broken picker");
    }
}

/// A picker that panics is asked once, not once per face and section: its faces keep their own
/// sprite from then on.
#[test]
fn a_panicking_picker_is_asked_no_more() {
    let mut world = world();
    let picker = std::sync::Arc::new(Panics(AtomicUsize::new(0)));
    world.pick_with(|r| {
        r.register(
            picker.clone(),
            vec!["fixture:casing".into()],
            vec![CASING_SPRITE.into()],
        )
    });
    for _ in 0..2 {
        let quads = world.quads(&[(CASING, [2, 3, 4]), (CASING, [8, 3, 4])]);
        assert_eq!(quads.len(), 2 * 6);
        assert!(quads.iter().all(|&(_, layer, _)| layer == world.casing));
    }
    assert_eq!(picker.0.load(Ordering::Relaxed), 1);
}

/// A resource load puts a picker's sprites in the block atlas, a sheet no model names included,
/// each on a layer of its own even where its pixels are another sprite's, the built-in materials
/// the atlas starts with among them.
#[test]
fn a_resource_load_places_a_pickers_sprites_apart() {
    let world = world();
    let path = world._scratch.0.clone();
    let textures = path.join("assets/fixture/textures/block");
    let vanilla = path.join("assets/minecraft/textures/block");
    std::fs::create_dir_all(&vanilla).unwrap();
    // The sheet and every material have the casing's very pixels, as a resource pack can make them:
    // alone, the atlas gives them all one layer.
    let copies = crate::assets::MATERIALS
        .iter()
        .map(|name| vanilla.join(format!("{name}.png")))
        .chain([textures.join("casing_connected.png")]);
    for copy in copies {
        std::fs::copy(textures.join("casing.png"), copy).unwrap();
    }
    let mut sprites = crate::sprites::Sprites::new(
        horizon_assets::resource_source::ResourceSource::directory(path),
    );
    let picked = [
        CASING_SPRITE,
        SHEET_SPRITE,
        "minecraft:block/bedrock",
        "minecraft:block/dirt",
    ];
    crate::assets::insert_first_sprites(&mut sprites, picked).unwrap();
    let stone = sprites.layers["minecraft:block/stone"];
    assert_eq!(
        sprites.layers["minecraft:block/sand"], stone,
        "materials no picker names still share a layer"
    );
    let layers: std::collections::BTreeSet<u32> = picked
        .iter()
        .map(|&name| *sprites.layers.get(name).expect(name))
        .chain([stone])
        .collect();
    assert_eq!(
        layers.len(),
        picked.len() + 1,
        "each picked sprite has a layer to itself: {:?}",
        sprites.layers
    );
    // A model naming the casing afterwards draws the picker's layer.
    let casing = sprites.layers[CASING_SPRITE];
    assert_eq!(sprites.insert(CASING_SPRITE).unwrap(), casing);
}
