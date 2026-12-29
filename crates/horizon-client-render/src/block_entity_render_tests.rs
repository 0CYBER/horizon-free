use crate::{
    block_entity_render::{
        AnimKind, BlockAnim, BlockEntityRenderer, BlockEntityShapes, CacheOptions, ChestPart,
        FlagQuads, Kind, ModelPart, Paint, SHULKER_FACINGS, SIGN_TEXT_KEEP, Scene, SceneDefaults,
        SkullCandidates, SkullType, SkullWorld, StaticSectionRevision, StillSkullFrame, classify,
        collect_part_quads, diffuse_lights, draw_part, emit_flag_layer, is_baked_lights,
        vertex_light,
    },
    chunk::{Chunk, Light, block_entity::BlockEntity},
    font::Glyph,
    hud::Rect,
    mesher::Vertex,
    signs::{SignData, SignText},
    world::World,
};
use glam::{DVec3, Mat4, Vec3};
use horizon_world::registry::BlockStateId;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn unit_pose() -> [f32; 9] {
    [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
}

fn quad() -> [[f32; 5]; 4] {
    [
        [0.0, 0.0, 0.0, 0.0, 0.0],
        [16.0, 0.0, 0.0, 1.0, 0.0],
        [16.0, 16.0, 0.0, 1.0, 1.0],
        [0.0, 16.0, 0.0, 0.0, 1.0],
    ]
}

fn horizontal_quad() -> [[f32; 5]; 4] {
    [
        [0.0, 0.0, 0.0, 0.0, 0.0],
        [16.0, 0.0, 0.0, 1.0, 0.0],
        [16.0, 0.0, 16.0, 1.0, 1.0],
        [0.0, 0.0, 16.0, 0.0, 1.0],
    ]
}

fn part(y: f32) -> ModelPart {
    ModelPart {
        pose: [0.0, y, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![quad()],
        children: Vec::new(),
    }
}

fn renderer_with_shapes(
    models: HashMap<&'static str, ModelPart>,
    kinds: Vec<Kind>,
    pot_patterns: HashMap<String, String>,
) -> BlockEntityRenderer {
    let vanilla = Arc::new(BlockEntityShapes::new(models, HashMap::new()));
    BlockEntityRenderer {
        vanilla: vanilla.clone(),
        shapes: std::sync::RwLock::new(vanilla),
        kinds: kinds.into(),
        pot_patterns: pot_patterns.into(),
        ..Default::default()
    }
}

fn shulker_renderer() -> BlockEntityRenderer {
    let model = ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![("base".into(), part(0.0)), ("lid".into(), part(24.0))],
    };
    renderer_with_shapes(
        HashMap::from([("shulker_box", model)]),
        vec![Kind::Shulker {
            texture: "entity/shulker/shulker".into(),
            facing: "up",
        }],
        HashMap::new(),
    )
}

fn bell_renderer() -> BlockEntityRenderer {
    let model = ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![("bell_body".into(), part(0.0))],
    };
    renderer_with_shapes(
        HashMap::from([("bell", model)]),
        vec![Kind::Bell],
        HashMap::new(),
    )
}

fn chest_model(offset: f32) -> ModelPart {
    let chest_part = |y| ModelPart {
        pose: [0.0, y, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![quad(), horizontal_quad()],
        children: Vec::new(),
    };
    ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![
            ("base".into(), chest_part(offset)),
            ("lid".into(), chest_part(offset + 8.0)),
            ("lock".into(), chest_part(offset + 8.0)),
        ],
    }
}

fn chest_renderer_with(kinds: Vec<Kind>) -> BlockEntityRenderer {
    let models = HashMap::from([
        ("chest", chest_model(0.0)),
        ("double_chest_left", chest_model(1.0)),
        ("double_chest_right", chest_model(2.0)),
    ]);
    // Shape construction precomputes closed-chest geometry so the fixture covers
    // the cached world path as well as the direct model path.
    renderer_with_shapes(models, kinds, HashMap::new())
}

fn chest_renderer() -> BlockEntityRenderer {
    chest_renderer_with(vec![Kind::Chest {
        block: "chest".into(),
        texture: "entity/chest/normal",
        part: ChestPart::Single,
        y_rot: 90.0,
        double_with: None,
    }])
}

fn classified_chest(name: &str, facing: &str, part: &str) -> Kind {
    classify(name, &|property| match property {
        "facing" => Some(facing.to_owned()),
        "type" => Some(part.to_owned()),
        _ => None,
    })
}

fn decorated_pot_renderer() -> BlockEntityRenderer {
    let sides = ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: ["back", "left", "right", "front"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name.into(), part(i as f32)))
            .collect(),
    };
    renderer_with_shapes(
        HashMap::from([
            ("decorated_pot_base", part(0.0)),
            ("decorated_pot_sides", sides),
        ]),
        vec![Kind::DecoratedPot { y_rot: 0.0 }],
        ["back", "left", "right", "front"]
            .into_iter()
            .map(|side| {
                (
                    format!("{side}_pattern"),
                    format!("entity/decorated_pot/{side}_pattern"),
                )
            })
            .collect(),
    )
}

fn banner_renderer() -> BlockEntityRenderer {
    let banner_model = |name: &str| ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![(name.into(), part(0.0))],
    };
    let standing = classify("minecraft:red_banner", &|property| match property {
        "rotation" => Some("0".into()),
        _ => None,
    });
    let wall = classify("minecraft:red_wall_banner", &|property| match property {
        "facing" => Some("north".into()),
        _ => None,
    });
    renderer_with_shapes(
        HashMap::from([
            ("standing_banner", banner_model("pole")),
            ("standing_banner_flag", banner_model("flag")),
            ("wall_banner", banner_model("pole")),
            ("wall_banner_flag", banner_model("flag")),
        ]),
        vec![standing, wall],
        HashMap::new(),
    )
}

fn copper_statue_renderer() -> BlockEntityRenderer {
    let model = |copies: usize| ModelPart {
        pose: unit_pose(),
        polygons: vec![quad(); copies],
        children: Vec::new(),
    };
    renderer_with_shapes(
        HashMap::from([
            ("copper_golem", model(1)),
            ("copper_golem_sitting", model(2)),
        ]),
        vec![
            Kind::CopperGolem {
                texture: "entity/copper_golem/copper_golem",
                pose: "standing",
                facing: "north",
            },
            Kind::CopperGolem {
                texture: "entity/copper_golem/copper_golem",
                pose: "sitting",
                facing: "north",
            },
        ],
        HashMap::new(),
    )
}

fn sprites(texture: &str) -> HashMap<String, Rect> {
    HashMap::from([(
        texture.to_owned(),
        Rect {
            u0: 0.125,
            v0: 0.25,
            u1: 0.375,
            v1: 0.5,
            w: 16,
            h: 16,
        },
    )])
}

fn sprite_atlas(textures: &[&str]) -> HashMap<String, Rect> {
    let count = textures.len() as f32;
    textures
        .iter()
        .enumerate()
        .map(|(index, texture)| {
            let u0 = index as f32 / count;
            let u1 = (index + 1) as f32 / count;
            (
                (*texture).to_owned(),
                Rect {
                    u0,
                    v0: 0.0,
                    u1,
                    v1: 1.0,
                    w: 16,
                    h: 16,
                },
            )
        })
        .collect()
}

fn render_direct(
    renderer: &BlockEntityRenderer,
    scene: &Scene,
    blocks: &[([i32; 3], u32)],
) -> Vec<Vertex> {
    let mut vertices = Vec::new();
    for &(pos, state) in blocks {
        let origin = (DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]))
            - scene.camera)
            .as_vec3();
        renderer.render_block(
            scene,
            pos,
            state,
            Mat4::from_translation(origin),
            scene.world.light(pos[0], pos[1], pos[2]),
            &mut vertices,
        );
    }
    vertices
}

fn assert_same_vertices(actual: &[Vertex], expected: &[Vertex]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert!(
            (Vec3::from_array(actual.pos) - Vec3::from_array(expected.pos)).length() < 1e-5,
            "positions differ: {:?} != {:?}",
            actual.pos,
            expected.pos
        );
        assert_eq!(
            (
                actual.uv,
                actual.layer,
                actual.color,
                actual.light,
                actual.normal,
                actual.glint_uv,
            ),
            (
                expected.uv,
                expected.layer,
                expected.color,
                expected.light,
                expected.normal,
                expected.glint_uv,
            )
        );
    }
}

fn assert_vertices_move(first: &[Vertex], second: &[Vertex]) {
    assert_eq!(first.len(), second.len());
    assert!(
        first
            .iter()
            .zip(second)
            .any(|(a, b)| (Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() > 1e-4),
        "animated frames unexpectedly have identical geometry"
    );
}

fn assert_vertices_differ(first: &[Vertex], second: &[Vertex]) {
    assert_eq!(first.len(), second.len());
    assert!(
        first.iter().zip(second).any(|(a, b)| {
            (Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() > 1e-4
                || a.uv != b.uv
                || a.color != b.color
                || a.light != b.light
        }),
        "expected at least one vertex attribute to change"
    );
}

#[test]
fn batched_callbacks_preserve_entity_ranges_and_allow_immediate_culling() {
    let renderer = shulker_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/shulker/shulker");
    let defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::new(3.25, 64.5, -4.75),
        ..defaults.scene(&world, &sprites)
    };
    // Reverse local-position order to check that cache indexing does not
    // change the order of emitted entities.
    let blocks = [([1, 64, 0], 0), ([0, 64, 0], 0)];
    let options = CacheOptions {
        shulker_boxes: true,
        ..Default::default()
    };
    let mut expected = Vec::new();
    renderer.render(&scene, blocks.iter(), &mut expected);

    let before = RefCell::new(Vec::new());
    let after = RefCell::new(Vec::new());
    let mut actual = Vec::new();
    renderer.render_with_cache_options_and_callbacks(
        &scene,
        blocks.iter(),
        options,
        0,
        None,
        &mut actual,
        |pos, state, start| before.borrow_mut().push((pos, state, start)),
        |pos, state, start, out| after.borrow_mut().push((pos, state, start, out.len())),
    );
    assert_same_vertices(&actual, &expected);
    assert_eq!(
        *before.borrow(),
        vec![(blocks[0].0, 0, 0), (blocks[1].0, 0, 8)]
    );
    assert_eq!(
        *after.borrow(),
        vec![(blocks[0].0, 0, 0, 8), (blocks[1].0, 0, 8, 16)]
    );
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 2);

    // The culler may discard the first entity before the next one is drawn.
    // The second callback must then see the compacted output's new start.
    let starts = RefCell::new(Vec::new());
    let ranges = RefCell::new(Vec::new());
    actual.clear();
    renderer.render_with_cache_options_and_callbacks(
        &scene,
        blocks.iter(),
        options,
        0,
        None,
        &mut actual,
        |_, _, start| starts.borrow_mut().push(start),
        |pos, _, start, out| {
            ranges.borrow_mut().push((start, out.len()));
            if pos == blocks[0].0 {
                out.truncate(start);
            }
        },
    );
    assert_eq!(*starts.borrow(), vec![0, 0]);
    assert_eq!(*ranges.borrow(), vec![(0, 8), (0, 8)]);
    let mut second_only = Vec::new();
    renderer.render(&scene, std::iter::once(&blocks[1]), &mut second_only);
    assert_same_vertices(&actual, &second_only);
}

#[test]
fn static_cache_qualifies_local_positions_by_section_and_drops_old_entries() {
    let renderer = shulker_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/shulker/shulker");
    let defaults = SceneDefaults::default();
    let mut scene = defaults.scene(&world, &sprites);
    let options = CacheOptions {
        shulker_boxes: true,
        ..Default::default()
    };
    let same_local_index = [([0, 64, 0], 0), ([0, 80, 0], 0)];
    let mut both = Vec::new();
    renderer.render_with_cache_options(&scene, same_local_index.iter(), options, &mut both);
    assert_same_vertices(&both, &render_direct(&renderer, &scene, &same_local_index));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 2);

    scene.game_time = SIGN_TEXT_KEEP + 1;
    let one = [same_local_index[0]];
    let mut retained = Vec::new();
    renderer.render_with_cache_options(&scene, one.iter(), options, &mut retained);
    assert_same_vertices(&retained, &render_direct(&renderer, &scene, &one));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
}

struct HideOne {
    states: Arc<[u8]>,
    hidden: [i32; 3],
    seen: RefCell<Vec<[i32; 3]>>,
}

impl super::Submission for HideOne {
    fn states(&self) -> &Arc<[u8]> {
        &self.states
    }

    fn draws_crack(&self, pos: [i32; 3]) -> bool {
        pos != self.hidden && self.seen.borrow().contains(&pos)
    }

    fn submit(
        &self,
        pos: [i32; 3],
        _: u32,
        out: &mut Vec<Vertex>,
        stock: &dyn Fn(&mut Vec<Vertex>),
    ) {
        self.seen.borrow_mut().push(pos);
        if pos != self.hidden {
            stock(out);
        }
    }
}

#[test]
fn watched_chests_draw_once_per_visible_position_and_leave_other_states_cached() {
    let renderer = chest_renderer_with(vec![
        classified_chest("minecraft:chest", "north", "single"),
        classified_chest("minecraft:trapped_chest", "north", "single"),
    ]);
    let world = World::new(BlockStateId(99), 1);
    let sprites = sprite_atlas(&["entity/chest/normal", "entity/chest/trapped"]);
    let defaults = SceneDefaults::default();
    let mut scene = defaults.scene(&world, &sprites);
    let blocks = [([1, 64, 1], 0), ([3, 64, 1], 0), ([5, 64, 1], 1)];
    let watch = HideOne {
        states: Arc::from([1, 0]),
        hidden: blocks[0].0,
        seen: RefCell::default(),
    };
    let frame = |scene: &Scene, visible: &[([i32; 3], u32)]| {
        let mut dynamic = Vec::new();
        let (sections, _, _) = renderer.render_with_gpu_cache_options(
            scene,
            visible.iter(),
            blocks.iter(),
            CacheOptions {
                chests: true,
                ..Default::default()
            },
            1,
            |_| {
                Some(StaticSectionRevision {
                    mesh: 1,
                    block_entities: 1,
                })
            },
            &mut dynamic,
        );
        assert_eq!(sections.len(), 1);
        let section = &sections[0];
        let offset = DVec3::from(section.origin.map(f64::from)) - scene.camera;
        let cached = section
            .vertices
            .iter()
            .map(|v| Vertex {
                pos: (Vec3::from(v.pos) + offset.as_vec3()).to_array(),
                ..*v
            })
            .collect::<Vec<_>>();
        (dynamic, cached)
    };

    let (dynamic, cached) = frame(&scene, &blocks);
    assert!(dynamic.is_empty());
    assert!(!cached.is_empty());
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks));

    // The warmup may see all three but only the trapped chest belongs to the section.
    scene.submission = Some(&watch);
    let camera = scene.camera;
    // The section straddles the 64-block view distance.
    scene.camera = DVec3::new(68., 64.5, 1.5);
    let (dynamic, cached) = frame(&scene, &[]);
    assert!(dynamic.is_empty());
    assert!(watch.seen.borrow().is_empty());
    assert!(!cached.is_empty());
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks[2..]));

    scene.camera = camera;
    let (dynamic, cached) = frame(&scene, &blocks);
    assert_eq!(watch.seen.take(), [blocks[0].0, blocks[1].0]);
    assert_same_vertices(&dynamic, &render_direct(&renderer, &scene, &blocks[1..2]));
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks[2..]));

    scene.dynamic_visible = Some(&|_, _, _, _| false);
    assert!(frame(&scene, &blocks).0.is_empty());
    assert!(watch.seen.borrow().is_empty());
}

#[test]
fn a_head_selected_after_a_reload_leaves_the_instance_buffer() {
    let head = |segment| Kind::Skull {
        kind: SkullType::Skeleton,
        wall: None,
        segment,
        powered: false,
    };
    let renderer = renderer_with_shapes(
        HashMap::from([("skeleton_skull", part(0.0))]),
        vec![head(0), head(1)],
        HashMap::new(),
    );
    let sprites = sprites("entity/skeleton/skeleton");
    let world = World::new(BlockStateId(99), 1);
    let defaults = SceneDefaults::default();
    let mut scene = defaults.scene(&world, &sprites);
    let blocks = [([1, 64, 2], 0), ([2, 64, 2], 1)];
    let watch = HideOne {
        states: Arc::from([0, 1]),
        hidden: blocks[1].0,
        seen: RefCell::default(),
    };
    let kept = |scene: &Scene| {
        let world = SkullWorld {
            data_revision: 1,
            live: &|_, _| true,
            profile: &|_| None,
            profiles_every_frame: false,
        };
        let candidates = visible_section(
            &blocks,
            StaticSectionRevision {
                mesh: 1,
                block_entities: 1,
            },
        );
        let (rest, frame) = renderer.still_skulls(scene, &world, candidates);
        (rest[0].to_vec(), frame)
    };
    let (_, before) = kept(&scene);
    assert_eq!(before.sections[0].instances.len(), 2);

    scene.submission = Some(&watch);
    let (rest, after) = kept(&scene);
    assert_eq!(rest, [blocks[1]]);
    assert_eq!(after.sections[0].instances.len(), 1);
    assert_eq!(after.sections[0].instances[0].block, blocks[0].0);
    let mut out = Vec::new();
    renderer.render(&scene, rest.iter(), &mut out);
    assert!(out.is_empty());
    assert_eq!(watch.seen.take(), [blocks[1].0]);
}

#[test]
fn gpu_static_cache_uses_section_local_chests_and_keeps_visibility_separate() {
    let renderer = chest_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/chest/normal");
    let opaque_sprites = HashSet::new();
    let openness = Cell::new(0.0);
    let lid = |pos: [i32; 3]| {
        if pos == [100, 70, -32] {
            openness.get()
        } else {
            0.0
        }
    };
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::new(99.25, 70.5, -31.75),
        translucent_sprites: &opaque_sprites,
        lid: &lid,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([100, 70, -32], 0)];
    let other_block = [([116, 70, -32], 0)];
    let candidates = [blocks[0], other_block[0]];
    let first_section_membership_revision = Cell::new(1);
    let membership_revision = Cell::new(1);
    let options = CacheOptions {
        chests: true,
        ..Default::default()
    };
    let render_static = |scene: &Scene,
                         visible: &[([i32; 3], u32)],
                         candidates: &[([i32; 3], u32)]| {
        let mut dynamic = Vec::new();
        let (static_sections, visible_sections, stats) = renderer.render_with_gpu_cache_options(
            scene,
            visible.iter(),
            candidates.iter(),
            options,
            membership_revision.get(),
            |pos| {
                Some(StaticSectionRevision {
                    mesh: 1,
                    block_entities: if pos[0] == 6 {
                        first_section_membership_revision.get()
                    } else {
                        1
                    },
                })
            },
            &mut dynamic,
        );
        (dynamic, static_sections, visible_sections, stats)
    };
    let (dynamic, first, first_visible, first_stats) = render_static(&scene, &blocks, &candidates);
    assert!(dynamic.is_empty());
    assert_eq!(first.len(), 2);
    assert_eq!(first_visible.len(), 1);
    assert_eq!(first_stats.snapshot_rebuilds, 2);
    let camera_relative = first[0]
        .vertices
        .iter()
        .map(|vertex| Vertex {
            pos: std::array::from_fn(|i| {
                vertex.pos[i] + (f64::from(first[0].origin[i]) - scene.camera.to_array()[i]) as f32
            }),
            ..*vertex
        })
        .collect::<Vec<_>>();
    assert_same_vertices(&camera_relative, &render_direct(&renderer, &scene, &blocks));

    let (_, same, _, same_stats) = render_static(&scene, &blocks, &candidates);
    assert!(Arc::ptr_eq(&same, &first));
    assert_eq!(same_stats.snapshot_rebuilds, 0);

    // Camera translation only updates a per-section transform uniform.
    scene.camera = DVec3::new(99.75, 70.9, -31.2);
    let (_, within_block, _, within_stats) = render_static(&scene, &blocks, &candidates);
    assert!(Arc::ptr_eq(&within_block, &first));
    assert_eq!(within_stats.snapshot_rebuilds, 0);

    // Crossing a block boundary does not rebuild section-local
    // vertex data. The transform remains camera-relative in f64.
    scene.camera.x += 1.0;
    let (_, moved, _, moved_stats) = render_static(&scene, &blocks, &candidates);
    assert!(Arc::ptr_eq(&moved, &first));
    assert_eq!(moved_stats.snapshot_rebuilds, 0);
    let camera_relative = moved[0]
        .vertices
        .iter()
        .map(|vertex| Vertex {
            pos: std::array::from_fn(|i| {
                vertex.pos[i] + (f64::from(moved[0].origin[i]) - scene.camera.to_array()[i]) as f32
            }),
            ..*vertex
        })
        .collect::<Vec<_>>();
    assert_same_vertices(&camera_relative, &render_direct(&renderer, &scene, &blocks));

    // Frustum changes only the visible section list, not the cached snapshot.
    let (_, hidden, hidden_visible, hidden_stats) = render_static(&scene, &[], &candidates);
    assert_eq!(hidden_visible.len(), 0);
    assert!(Arc::ptr_eq(&hidden, &first));
    assert_eq!(hidden_stats.snapshot_rebuilds, 0);

    // Turning to a different prewarmed section changes which buffer draws but
    // leaves both section snapshots untouched.
    let (_, rotated, rotated_visible, rotated_stats) =
        render_static(&scene, &other_block, &candidates);
    assert_eq!(rotated_visible.len(), 1);
    assert!(Arc::ptr_eq(&rotated, &first));
    assert_eq!(rotated_stats.snapshot_rebuilds, 0);

    // Removing the last block entity in one section invalidates only that
    // section, even though the next candidate scan has no entry for it.
    first_section_membership_revision.set(2);
    membership_revision.set(2);
    let (_, after_removal, remaining_visible, removal_stats) =
        render_static(&scene, &other_block, &other_block);
    assert_eq!(after_removal.len(), 1);
    assert_eq!(remaining_visible, rotated_visible);
    assert_eq!(removal_stats.snapshot_rebuilds, 0);
    openness.set(0.3);
    let (opening_dynamic, opening_static, opening_visible, opening_stats) =
        render_static(&scene, &blocks, &candidates);
    assert!(!opening_dynamic.is_empty());
    assert!(opening_visible.is_empty());
    assert_eq!(opening_static.len(), 1);
    // The opened chest's section had already been removed above. It stays on
    // the dynamic path, so opening it does not rebuild the remaining section.
    assert_eq!(opening_stats.snapshot_rebuilds, 0);
    assert_same_vertices(&opening_dynamic, &render_direct(&renderer, &scene, &blocks));

    // A resource reload invalidates cached UV geometry even when it reuses the
    // same atlas coordinates.
    scene.atlas_revision = 2;
    let (_, reloaded, _, reload_stats) = render_static(&scene, &blocks, &candidates);
    assert_eq!(reload_stats.snapshot_rebuilds, 1);
    assert!(!Arc::ptr_eq(&reloaded, &opening_static));

    // A resource-pack sprite with fractional alpha must use the ordinary
    // blended entity path instead of the no-blend cutout snapshot.
    let translucent_sprites = HashSet::from(["entity/chest/normal".to_owned()]);
    scene.translucent_sprites = &translucent_sprites;
    scene.atlas_revision = 3;
    let (translucent_dynamic, translucent_static, _, _) =
        render_static(&scene, &other_block, &candidates);
    assert!(!translucent_dynamic.is_empty());
    assert!(translucent_static.is_empty());
}

#[test]
fn sign_text_cache_can_be_disabled_and_reenabled_without_changing_output() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 0.0,
        }]
        .into(),
        ..Default::default()
    };
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let data = SignData {
        front: SignText {
            lines: ["cached".into(), "text".into(), String::new(), String::new()],
            ..Default::default()
        },
        ..Default::default()
    };
    let sign_data = &data;
    let sign = move |_: [i32; 3]| Some(sign_data);
    let glyph = |_: char| Glyph {
        rect: Some(Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0625,
            v1: 0.0625,
            w: 8,
            h: 8,
        }),
        right: 8.0,
        bottom: 8.0,
        advance: 6.0,
        ..Glyph::default()
    };
    let defaults = SceneDefaults::default();
    let scene = Scene {
        sign: &sign,
        glyph: &glyph,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let enabled = CacheOptions {
        signs: true,
        ..Default::default()
    };
    let disabled = CacheOptions::default();
    let mut cached = Vec::new();
    renderer.render_with_cache_options(&scene, blocks.iter(), enabled, &mut cached);
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.sign_texts.lock().unwrap().signs.len(), 1);

    let mut uncached = Vec::new();
    renderer.render_with_cache_options(&scene, blocks.iter(), disabled, &mut uncached);
    assert_same_vertices(&uncached, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.sign_texts.lock().unwrap().signs.len(), 0);

    let mut recached = Vec::new();
    renderer.render_with_cache_options(&scene, blocks.iter(), enabled, &mut recached);
    assert_same_vertices(&recached, &uncached);
    assert_eq!(renderer.sign_texts.lock().unwrap().signs.len(), 1);
}

#[test]
fn shulker_cache_tracks_settled_poses_and_does_not_freeze_opening_animation() {
    let renderer = shulker_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/shulker/shulker");
    let pose = Cell::new((0.0, 0.0));
    let anim = |_: [i32; 3], _| BlockAnim {
        shulker: pose.get(),
        ..Default::default()
    };
    let defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::new(2.0, 64.0, -3.0),
        anim: &anim,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        shulker_boxes: true,
        ..Default::default()
    };
    let render_cached = |scene: &Scene| {
        let mut vertices = Vec::new();
        renderer.render_with_cache_options(scene, blocks.iter(), options, &mut vertices);
        vertices
    };
    let render_uncached = |scene: &Scene| {
        let mut vertices = Vec::new();
        renderer.render(scene, blocks.iter(), &mut vertices);
        vertices
    };

    let closed = render_cached(&scene);
    assert_same_vertices(&closed, &render_uncached(&scene));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    pose.set((0.25, 0.0));
    let opening_early = render_cached(&scene);
    assert_same_vertices(&opening_early, &render_uncached(&scene));
    pose.set((0.75, 0.0));
    let opening_late = render_cached(&scene);
    assert_vertices_move(&closed, &opening_early);
    assert_vertices_move(&opening_early, &opening_late);
    assert_same_vertices(&opening_late, &render_uncached(&scene));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 0);

    pose.set((1.0, 1.0));
    let open = render_cached(&scene);
    assert_vertices_move(&opening_late, &open);
    assert_same_vertices(&open, &render_uncached(&scene));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
    assert_same_vertices(&open, &render_cached(&scene));
}

#[test]
fn shulker_cache_covers_all_colors_and_facing_directions() {
    let colors = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    let facings = ["up", "down", "north", "south", "west", "east"];
    let kinds = colors
        .iter()
        .enumerate()
        .map(|(index, color)| {
            let name = format!("minecraft:{color}_shulker_box");
            let facing = facings[index % facings.len()];
            classify(&name, &|property| {
                (property == "facing").then(|| facing.to_owned())
            })
        })
        .collect();
    let mut renderer = shulker_renderer();
    renderer.kinds = kinds;
    let textures: Vec<_> = colors
        .iter()
        .map(|color| format!("entity/shulker/shulker_{color}"))
        .collect();
    let texture_refs: Vec<_> = textures.iter().map(String::as_str).collect();
    let sprites = sprite_atlas(&texture_refs);
    let world = World::new(BlockStateId(0), 1);
    let defaults = SceneDefaults::default();
    let scene = defaults.scene(&world, &sprites);
    let options = CacheOptions {
        shulker_boxes: true,
        ..Default::default()
    };
    let pos = [0, 64, 0];
    let mut previous: Option<Vec<Vertex>> = None;
    for state in 0..colors.len() as u32 {
        let blocks = [(pos, state)];
        let mut cached = Vec::new();
        renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut cached);
        assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks));
        let sprite = sprites.get(&textures[state as usize]).unwrap();
        assert_eq!(cached[0].uv, [sprite.u0, sprite.v0]);
        if let Some(previous) = &previous {
            assert_vertices_differ(previous, &cached);
        }
        previous = Some(cached);
        assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
    }
}

#[test]
fn cached_bells_keep_shaking_until_the_animation_ends() {
    let renderer = bell_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/bell/bell_body");
    let ticks = Cell::new(2);
    let shaking = Cell::new(true);
    let anim = |_: [i32; 3], _| BlockAnim {
        bell_ticks: ticks.get(),
        bell_shake: shaking.get().then_some("north"),
        ..Default::default()
    };
    let defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::new(2.0, 64.0, -3.0),
        anim: &anim,
        partial: 0.25,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        bells: true,
        ..Default::default()
    };
    let render = || {
        let mut vertices = Vec::new();
        renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut vertices);
        vertices
    };

    let first_shake = render();
    ticks.set(7);
    let second_shake = render();
    assert_vertices_move(&first_shake, &second_shake);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 0);
    assert_same_vertices(&second_shake, &{
        let mut expected = Vec::new();
        renderer.render(&scene, blocks.iter(), &mut expected);
        expected
    });

    shaking.set(false);
    let settled = render();
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
    shaking.set(true);
    ticks.set(11);
    let resumed_shake = render();
    assert_vertices_move(&settled, &resumed_shake);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 0);
}

#[test]
fn cached_closed_chests_match_the_direct_model_and_rebuild_when_opening() {
    let renderer = chest_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&["entity/chest/normal"]);
    let opening = Cell::new(0.0);
    let lid = |_: [i32; 3]| opening.get();
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        lid: &lid,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        chests: true,
        ..Default::default()
    };
    let render_cached = |scene: &Scene| {
        let mut vertices = Vec::new();
        renderer.render_with_cache_options(scene, blocks.iter(), options, &mut vertices);
        vertices
    };

    let closed = render_cached(&scene);
    assert_same_vertices(&closed, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
    assert_same_vertices(&closed, &render_cached(&scene));

    opening.set(0.65);
    let opening_frame = render_cached(&scene);
    assert_same_vertices(&opening_frame, &render_direct(&renderer, &scene, &blocks));
    assert_vertices_move(&closed, &opening_frame);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 0);

    opening.set(0.0);
    let closed_again = render_cached(&scene);
    assert_same_vertices(&closed_again, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
    scene.nether = true;
    let nether_closed = render_cached(&scene);
    assert_same_vertices(&nether_closed, &render_direct(&renderer, &scene, &blocks));
    // The nether is the entity shader's flag now (`entity_light`'s `l1` and
    // `globals.time.y`), not a baked colour, so the cached geometry serves both.
    assert_same_vertices(&closed_again, &nether_closed);
}

#[test]
fn closed_chest_cache_covers_all_materials_and_atlas_reloads() {
    let variants = [
        ("minecraft:chest", "entity/chest/normal"),
        ("minecraft:trapped_chest", "entity/chest/trapped"),
        ("minecraft:ender_chest", "entity/chest/ender"),
        ("minecraft:copper_chest", "entity/chest/copper"),
        (
            "minecraft:exposed_copper_chest",
            "entity/chest/copper_exposed",
        ),
        (
            "minecraft:weathered_copper_chest",
            "entity/chest/copper_weathered",
        ),
        (
            "minecraft:oxidized_copper_chest",
            "entity/chest/copper_oxidized",
        ),
        ("minecraft:waxed_copper_chest", "entity/chest/copper"),
        (
            "minecraft:waxed_exposed_copper_chest",
            "entity/chest/copper_exposed",
        ),
        (
            "minecraft:waxed_weathered_copper_chest",
            "entity/chest/copper_weathered",
        ),
        (
            "minecraft:waxed_oxidized_copper_chest",
            "entity/chest/copper_oxidized",
        ),
    ];
    let kinds = variants
        .iter()
        .map(|(name, _)| classified_chest(name, "east", "single"))
        .collect();
    let renderer = chest_renderer_with(kinds);
    let textures: Vec<_> = variants.iter().map(|(_, texture)| *texture).collect();
    let sprites = sprite_atlas(&textures);
    let world = World::new(BlockStateId(99), 1);
    let defaults = SceneDefaults::default();
    let mut scene = defaults.scene(&world, &sprites);
    let pos = [0, 64, 0];
    let options = CacheOptions {
        chests: true,
        ..Default::default()
    };
    let mut previous_texture = None;
    let mut previous_uv = None;
    for (state, (_, texture)) in variants.iter().enumerate() {
        let blocks = [(pos, state as u32)];
        let mut cached = Vec::new();
        renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut cached);
        assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks));
        let sprite = sprites.get(*texture).unwrap();
        assert_eq!(cached[0].uv, [sprite.u0, sprite.v0]);
        assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
        if previous_texture != Some(*texture) {
            assert_ne!(previous_uv, Some(cached[0].uv));
        }
        previous_texture = Some(*texture);
        previous_uv = Some(cached[0].uv);
    }

    // A resource reload may move the same sprite without changing block state.
    // Cached UVs must follow the new atlas rectangle.
    let changed = HashMap::from([(
        "entity/chest/copper_oxidized".to_owned(),
        Rect {
            u0: 0.75,
            v0: 0.5,
            u1: 1.0,
            v1: 0.75,
            w: 16,
            h: 16,
        },
    )]);
    let state = variants.len() as u32 - 1;
    let blocks = [(pos, state)];
    let old_uv = previous_uv.unwrap();
    scene.sprites = &changed;
    let mut after_reload = Vec::new();
    renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut after_reload);
    assert_same_vertices(&after_reload, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(after_reload[0].uv, [0.75, 0.5]);
    assert_ne!(old_uv, after_reload[0].uv);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
}

#[test]
fn double_chest_cache_bypasses_both_halves_while_either_lid_is_open() {
    let renderer = chest_renderer_with(vec![
        classified_chest("minecraft:chest", "north", "left"),
        classified_chest("minecraft:chest", "north", "right"),
        classified_chest("minecraft:trapped_chest", "north", "right"),
        classified_chest("minecraft:chest", "south", "right"),
    ]);
    let mut world = World::new(BlockStateId(99), 1);
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    world.set(0, 64, 0, BlockStateId(0)).unwrap();
    world.set(1, 64, 0, BlockStateId(1)).unwrap();
    let sprites = sprite_atlas(&[
        "entity/chest/normal_left",
        "entity/chest/normal_right",
        "entity/chest/trapped_right",
    ]);
    let openings = Cell::new([0.0, 0.0]);
    let lid = |pos: [i32; 3]| openings.get()[usize::from(pos[0] != 0)];
    let defaults = SceneDefaults::default();
    let scene = Scene {
        lid: &lid,
        ..defaults.scene(&world, &sprites)
    };
    let pair = [([0, 64, 0], 0), ([1, 64, 0], 1)];
    let options = CacheOptions {
        chests: true,
        ..Default::default()
    };
    let mut closed = Vec::new();
    renderer.render_with_cache_options(&scene, pair.iter(), options, &mut closed);
    assert_same_vertices(&closed, &render_direct(&renderer, &scene, &pair));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 2);

    openings.set([0.0, 0.6]);
    let left = [pair[0]];
    let mut opening_neighbor = Vec::new();
    renderer.render_with_cache_options(&scene, left.iter(), options, &mut opening_neighbor);
    assert_same_vertices(&opening_neighbor, &render_direct(&renderer, &scene, &left));
    assert_vertices_move(&closed[..24], &opening_neighbor);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    openings.set([0.0, 0.0]);
    let mut closed_again = Vec::new();
    renderer.render_with_cache_options(&scene, pair.iter(), options, &mut closed_again);
    assert_same_vertices(&closed_again, &render_direct(&renderer, &scene, &pair));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 2);

    let left_kind = renderer.chest_openness_of(
        pair[0].0,
        pair[0].1,
        &|pos| if pos[0] == 1 { 2 } else { 99 },
        &|pos| if pos[0] == 0 { 0.0 } else { 0.8 },
    );
    assert_eq!(left_kind, (0.0, None), "a trapped chest is not its partner");
    let wrong_facing = renderer.chest_openness_of(
        pair[0].0,
        pair[0].1,
        &|pos| if pos[0] == 1 { 3 } else { 99 },
        &|pos| if pos[0] == 0 { 0.0 } else { 0.8 },
    );
    assert_eq!(wrong_facing, (0.0, None), "mismatched facings do not pair");
}

#[test]
fn only_the_real_half_of_a_double_chest_reacts_to_either_servers_lid() {
    let renderer = chest_renderer_with(vec![
        classified_chest("minecraft:chest", "north", "left"),
        classified_chest("minecraft:chest", "north", "right"),
        classified_chest("minecraft:chest", "north", "right"),
    ]);
    let mut world = World::new(BlockStateId(99), 1);
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    world.set(0, 64, 0, BlockStateId(0)).unwrap();
    world.set(1, 64, 0, BlockStateId(1)).unwrap();
    // Draw a different state of the same right half (such as waterlogged).
    assert!(world.set_ghost([1, 64, 0], BlockStateId(2), |_| 0));
    let real = [([0, 64, 0], 0)];
    let ghost = [([1, 64, 0], 2)];
    let sprites = sprite_atlas(&["entity/chest/normal_left", "entity/chest/normal_right"]);
    let defaults = SceneDefaults::default();
    let closed = defaults.scene(&world, &sprites);
    let real_closed = render_direct(&renderer, &closed, &real);
    let ghost_closed = render_direct(&renderer, &closed, &ghost);
    assert!(!ghost_closed.is_empty());

    for event_x in [0, 1] {
        let lid = |pos: [i32; 3]| if pos[0] == event_x { 0.6 } else { 0.0 };
        let scene = Scene {
            lid: &lid,
            ..defaults.scene(&world, &sprites)
        };
        let options = CacheOptions {
            chests: true,
            ..Default::default()
        };
        let mut real_open = Vec::new();
        renderer.render_with_cache_options(&scene, real.iter(), options, &mut real_open);
        assert_vertices_move(&real_closed, &real_open);
        assert_same_vertices(&real_open, &render_direct(&renderer, &scene, &real));

        let mut ghost_still_closed = Vec::new();
        renderer.render_with_cache_options(&scene, ghost.iter(), options, &mut ghost_still_closed);
        assert_same_vertices(&ghost_closed, &ghost_still_closed);
        assert_same_vertices(&ghost_closed, &render_direct(&renderer, &scene, &ghost));
    }
}

#[test]
fn decorated_pot_cache_tracks_sherds_and_bypasses_wobble_animation() {
    let renderer = decorated_pot_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&[
        "entity/decorated_pot/decorated_pot_base",
        "entity/decorated_pot/decorated_pot_side",
        "entity/decorated_pot/back_pattern",
        "entity/decorated_pot/left_pattern",
        "entity/decorated_pot/right_pattern",
        "entity/decorated_pot/front_pattern",
    ]);
    let animation = RefCell::new(BlockAnim::default());
    let anim = |_: [i32; 3], _| animation.borrow().clone();
    let defaults = SceneDefaults::default();
    let scene = Scene {
        anim: &anim,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        decorated_pots: true,
        ..Default::default()
    };
    let render_cached = || {
        let mut vertices = Vec::new();
        renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut vertices);
        vertices
    };

    let plain = render_cached();
    assert_same_vertices(&plain, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    animation.borrow_mut().sherds = [
        Some("back_pattern".into()),
        Some("left_pattern".into()),
        Some("right_pattern".into()),
        Some("front_pattern".into()),
    ];
    let patterned = render_cached();
    assert_same_vertices(&patterned, &render_direct(&renderer, &scene, &blocks));
    assert_vertices_differ(&plain, &patterned);
    for (side, pattern) in ["back", "left", "right", "front"].iter().enumerate() {
        let sprite = sprites
            .get(&format!("entity/decorated_pot/{pattern}_pattern"))
            .unwrap();
        assert_eq!(
            patterned[(side + 1) * 4].uv,
            [sprite.u0, sprite.v0],
            "the {pattern} sherd uses its own sprite"
        );
        assert_ne!(plain[(side + 1) * 4].uv, patterned[(side + 1) * 4].uv);
    }
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    // Same sherd and atlas, different holder contents after configuration.
    let replacement = serde_json::json!({"asset_id":"minecraft:left_pattern"});
    renderer.bind_pot_patterns(
        &std::collections::BTreeMap::from([(
            "back_pattern".into(),
            serde_json::json!({"minecraft:provides_pottery_pattern":"test:back"}),
        )]),
        [("test:back", &replacement)].into_iter(),
    );
    let replaced = render_cached();
    assert_same_vertices(&replaced, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(replaced[4].uv, patterned[8].uv);
    assert_ne!(replaced[4].uv, patterned[4].uv);

    animation.borrow_mut().wobble = Some((true, 0.5));
    let wobbling = render_cached();
    assert_same_vertices(&wobbling, &render_direct(&renderer, &scene, &blocks));
    assert_vertices_move(&patterned, &wobbling);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 0);
}

#[test]
fn banner_cache_keeps_the_pole_static_while_the_flag_and_patterns_update() {
    let renderer = banner_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&[
        "entity/banner/banner_base",
        "entity/banner/base",
        "entity/banner/pattern",
        "entity/banner/alternate_pattern",
    ]);
    let patterns = RefCell::new(vec![("entity/banner/pattern".to_owned(), 0x123456)]);
    let banner_patterns = |_: [i32; 3], visit: &mut dyn FnMut(&str, u32)| {
        for (texture, tint) in patterns.borrow().iter() {
            visit(texture, *tint);
        }
    };
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        banner: &banner_patterns,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        banners: true,
        ..Default::default()
    };
    let render_cached = |scene: &Scene| {
        let mut vertices = Vec::new();
        renderer.render_with_cache_options(scene, blocks.iter(), options, &mut vertices);
        vertices
    };

    let first = render_cached(&scene);
    assert_eq!(
        first.len(),
        16,
        "pole, flag, base pattern, and overlay pattern"
    );
    assert_same_vertices(&first, &render_direct(&renderer, &scene, &blocks));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    scene.game_time = 25;
    let next_frame = render_cached(&scene);
    assert_same_vertices(&next_frame, &render_direct(&renderer, &scene, &blocks));
    assert_same_vertices(&first[..4], &next_frame[..4]);
    let first_pattern = sprites.get("entity/banner/pattern").unwrap();
    assert_eq!(next_frame[12].uv, [first_pattern.u0, first_pattern.v0]);
    assert_vertices_move(&first[4..], &next_frame[4..]);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    patterns.borrow_mut()[0] = ("entity/banner/alternate_pattern".to_owned(), 0xABCDEF);
    let new_pattern = render_cached(&scene);
    assert_same_vertices(&new_pattern, &render_direct(&renderer, &scene, &blocks));
    assert_same_vertices(&next_frame[..4], &new_pattern[..4]);
    let alternate = sprites.get("entity/banner/alternate_pattern").unwrap();
    assert_eq!(new_pattern[12].uv, [alternate.u0, alternate.v0]);
    assert_vertices_differ(&next_frame[4..], &new_pattern[4..]);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
}

#[test]
fn cached_wall_banner_poles_use_the_wall_model() {
    let renderer = banner_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&["entity/banner/banner_base", "entity/banner/base"]);
    let defaults = SceneDefaults::default();
    let scene = defaults.scene(&world, &sprites);
    let pos = [0, 64, 0];
    let options = CacheOptions {
        banners: true,
        ..Default::default()
    };
    let standing = [(pos, 0)];
    let wall = [(pos, 1)];
    let mut cached_standing = Vec::new();
    renderer.render_with_cache_options(&scene, standing.iter(), options, &mut cached_standing);
    assert_same_vertices(
        &cached_standing,
        &render_direct(&renderer, &scene, &standing),
    );
    let mut cached_wall = Vec::new();
    renderer.render_with_cache_options(&scene, wall.iter(), options, &mut cached_wall);
    assert_same_vertices(&cached_wall, &render_direct(&renderer, &scene, &wall));
    assert_vertices_differ(&cached_standing[..4], &cached_wall[..4]);
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
}

#[test]
fn copper_statue_cache_rebuilds_when_its_pose_state_changes() {
    let renderer = copper_statue_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&["entity/copper_golem/copper_golem"]);
    let defaults = SceneDefaults::default();
    let scene = defaults.scene(&world, &sprites);
    let options = CacheOptions {
        copper_golem_statues: true,
        ..Default::default()
    };
    let standing = [([0, 64, 0], 0)];
    let sitting = [([0, 64, 0], 1)];
    let mut cached = Vec::new();
    renderer.render_with_cache_options(&scene, standing.iter(), options, &mut cached);
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &standing));
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);

    cached.clear();
    renderer.render_with_cache_options(&scene, sitting.iter(), options, &mut cached);
    assert_same_vertices(&cached, &render_direct(&renderer, &scene, &sitting));
    assert_eq!(cached.len(), 8, "the sitting model has two fixture quads");
    assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
}

#[test]
fn copper_statue_cache_covers_weathering_waxing_and_all_poses() {
    let variants = [
        ("copper_golem_statue", "entity/copper_golem/copper_golem"),
        (
            "exposed_copper_golem_statue",
            "entity/copper_golem/copper_golem_exposed",
        ),
        (
            "weathered_copper_golem_statue",
            "entity/copper_golem/copper_golem_weathered",
        ),
        (
            "oxidized_copper_golem_statue",
            "entity/copper_golem/copper_golem_oxidized",
        ),
        (
            "waxed_copper_golem_statue",
            "entity/copper_golem/copper_golem",
        ),
        (
            "waxed_exposed_copper_golem_statue",
            "entity/copper_golem/copper_golem_exposed",
        ),
        (
            "waxed_weathered_copper_golem_statue",
            "entity/copper_golem/copper_golem_weathered",
        ),
        (
            "waxed_oxidized_copper_golem_statue",
            "entity/copper_golem/copper_golem_oxidized",
        ),
    ];
    let poses = ["standing", "running", "sitting", "star"];
    let kinds = variants
        .iter()
        .flat_map(|(name, _)| {
            poses.iter().map(move |pose| {
                let name = format!("minecraft:{name}");
                classify(&name, &|property| match property {
                    "facing" => Some("east".into()),
                    "copper_golem_pose" => Some((*pose).into()),
                    _ => None,
                })
            })
        })
        .collect();
    let model = |copies| ModelPart {
        pose: unit_pose(),
        polygons: vec![quad(); copies],
        children: Vec::new(),
    };
    let renderer = renderer_with_shapes(
        HashMap::from([
            ("copper_golem", model(1)),
            ("copper_golem_running", model(2)),
            ("copper_golem_sitting", model(3)),
            ("copper_golem_star", model(4)),
        ]),
        kinds,
        HashMap::new(),
    );
    let texture_strings: Vec<_> = variants.iter().map(|(_, texture)| *texture).collect();
    let sprites = sprite_atlas(&texture_strings);
    let world = World::new(BlockStateId(0), 1);
    let defaults = SceneDefaults::default();
    let scene = defaults.scene(&world, &sprites);
    let options = CacheOptions {
        copper_golem_statues: true,
        ..Default::default()
    };
    let pos = [0, 64, 0];
    let mut previous_texture = None;
    let mut previous_uv = None;
    for (variant, (_, texture)) in variants.iter().enumerate() {
        for (pose, _) in poses.iter().enumerate() {
            let state = (variant * poses.len() + pose) as u32;
            let blocks = [(pos, state)];
            let mut cached = Vec::new();
            renderer.render_with_cache_options(&scene, blocks.iter(), options, &mut cached);
            assert_same_vertices(&cached, &render_direct(&renderer, &scene, &blocks));
            assert_eq!(cached.len(), 4 * (pose + 1));
            let sprite = sprites.get(*texture).unwrap();
            assert_eq!(cached[0].uv, [sprite.u0, sprite.v0]);
            if previous_texture != Some(*texture) {
                assert_ne!(previous_uv, Some(cached[0].uv));
            }
            previous_texture = Some(*texture);
            previous_uv = Some(cached[0].uv);
            assert_eq!(renderer.static_geometry.lock().unwrap().len, 1);
        }
    }
}

/// `AbstractSignRenderer.isOutlineVisible`: a first-person camera looking
/// through a spyglass outlines glowing sign text at any distance, while
/// otherwise only text within 16 blocks of the sign is.
#[test]
fn a_scoping_first_person_camera_outlines_glowing_sign_text_from_afar() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 180.0,
        }]
        .into(),
        ..Default::default()
    };
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let glyph = |c: char| Glyph {
        rect: (c != ' ').then_some(Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0625,
            v1: 0.0625,
            w: 8,
            h: 8,
        }),
        right: 8.0,
        bottom: 8.0,
        advance: 6.0,
        ..Glyph::default()
    };
    let glowing = SignData {
        front: SignText {
            lines: ["glow".into(), String::new(), String::new(), String::new()],
            color: 3,
            glowing: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let sign = |_: [i32; 3]| Some(&glowing);
    let pos = [0, 70, 0];
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::new(0.5, 70.5, 20.5),
        partial: 0.0,
        sign: &sign,
        glyph: &glyph,
        ..defaults.scene(&world, &sprites)
    };
    let text = |scene: &Scene| {
        let mut out = Vec::new();
        renderer.render(scene, [(pos, 0u32)].iter(), &mut out);
        out.len()
    };
    let plain = text(&scene);
    assert!(plain > 0, "the glowing text drew");
    scene.spyglass_outline = true;
    let scoping = text(&scene);
    assert!(
        scoping > plain,
        "the outline adds quads: {scoping} vs {plain}"
    );
    // The same text as if the camera stood right at the sign.
    scene.spyglass_outline = false;
    scene.camera = DVec3::new(0.5, 70.5, 0.5);
    assert_eq!(text(&scene), scoping);
}

#[test]
fn const_diffuse_lights_match_vec3_normalize_bit_exact() {
    let expected_l0 = Vec3::new(0.2, 1.0, -0.7).normalize();
    let expected_overworld_l1 = Vec3::new(-0.2, 1.0, 0.7).normalize();
    let expected_nether_l1 = Vec3::new(-0.2, -1.0, 0.7).normalize();

    let (ow_l0, ow_l1) = diffuse_lights(false);
    let (n_l0, n_l1) = diffuse_lights(true);

    for (actual, expected) in [
        (ow_l0, expected_l0),
        (ow_l1, expected_overworld_l1),
        (n_l0, expected_l0),
        (n_l1, expected_nether_l1),
    ] {
        assert_eq!(actual.x.to_bits(), expected.x.to_bits());
        assert_eq!(actual.y.to_bits(), expected.y.to_bits());
        assert_eq!(actual.z.to_bits(), expected.z.to_bits());
    }
    assert!(!is_baked_lights(diffuse_lights(false)));
    assert!(!is_baked_lights(diffuse_lights(true)));
    assert!(is_baked_lights((Vec3::X, Vec3::Y)));
}

#[test]
fn closed_shulker_prebaked_matches_direct_draw_all_facings() {
    let model = ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![("base".into(), part(0.0)), ("lid".into(), part(24.0))],
    };
    let kinds: Vec<Kind> = SHULKER_FACINGS
        .iter()
        .map(|facing| Kind::Shulker {
            texture: "entity/shulker/shulker".into(),
            facing,
        })
        .collect();
    let renderer = renderer_with_shapes(
        HashMap::from([("shulker_box", model)]),
        kinds,
        HashMap::new(),
    );
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/shulker/shulker");
    let pose = Cell::new((0.0_f32, 0.0_f32));
    let anim = |_: [i32; 3], kind: AnimKind| {
        assert_eq!(kind, AnimKind::Shulker);
        BlockAnim {
            shulker: pose.get(),
            ..BlockAnim::default()
        }
    };
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::new(3.25, 64.5, -2.75),
        anim: &anim,
        partial: 0.5,
        game_time: 10,
        ..defaults.scene(&world, &sprites)
    };
    let shapes = renderer.shapes();
    let base = Mat4::from_translation(Vec3::new(4.5, -2.25, 7.75));
    for nether in [false, true] {
        scene.nether = nether;
        for (state, facing) in SHULKER_FACINGS.iter().enumerate() {
            let mut prebaked = Vec::new();
            let mut direct = Vec::new();
            renderer.render_one(
                &shapes,
                &scene,
                [1, 64, 2],
                renderer.kind(state as u32),
                base,
                0xC7,
                diffuse_lights(nether),
                false,
                true,
                &mut prebaked,
            );
            renderer.render_one(
                &shapes,
                &scene,
                [1, 64, 2],
                renderer.kind(state as u32),
                base,
                0xC7,
                diffuse_lights(nether),
                false,
                false,
                &mut direct,
            );
            assert!(!prebaked.is_empty(), "facing {facing} emitted vertices");
            assert_eq!(
                prebaked.len(),
                direct.len(),
                "facing {facing} nether={nether} vertex count"
            );
            for (a, b) in prebaked.iter().zip(&direct) {
                assert!(
                    (Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() < 1e-5,
                    "facing {facing} pos mismatch: {:?} vs {:?}",
                    a.pos,
                    b.pos
                );
                assert_eq!(a.uv, b.uv, "facing {facing} uv");
                assert_eq!(a.normal, b.normal, "facing {facing} normal");
                assert_eq!(a.color, b.color, "facing {facing} color");
                assert_eq!(a.light, b.light, "facing {facing} light");
            }
        }
    }
    // An opening shulker (`progress > 0.0`) must bypass the closed pre-baked table.
    let mut closed_verts = Vec::new();
    let mut open_verts = Vec::new();
    pose.set((0.0, 0.0));
    renderer.render_one(
        &shapes,
        &scene,
        [1, 64, 2],
        renderer.kind(1),
        base,
        0xC7,
        diffuse_lights(scene.nether),
        false,
        true,
        &mut closed_verts,
    );
    pose.set((0.5, 0.5));
    renderer.render_one(
        &shapes,
        &scene,
        [1, 64, 2],
        renderer.kind(1),
        base,
        0xC7,
        diffuse_lights(scene.nether),
        false,
        true,
        &mut open_verts,
    );
    assert_ne!(
        closed_verts.iter().map(|v| v.pos).collect::<Vec<_>>(),
        open_verts.iter().map(|v| v.pos).collect::<Vec<_>>()
    );
}

#[test]
fn banner_single_transform_matches_multi_pass_draw_part() {
    // 10 polygons (> FlagQuads inline capacity of 8) to exercise both inline and overflow storage.
    let flag_model = ModelPart {
        pose: unit_pose(),
        polygons: Vec::new(),
        children: vec![(
            "flag".into(),
            ModelPart {
                pose: [0.0, 2.0, -1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: (0..10)
                    .map(|i| {
                        let y = i as f32 * 1.5;
                        [
                            [0.0, y, 0.0, 0.0, 0.0],
                            [16.0, y, 0.0, 1.0, 0.0],
                            [16.0, y + 1.0, 0.0, 1.0, 1.0],
                            [0.0, y + 1.0, 0.0, 0.0, 1.0],
                        ]
                    })
                    .collect(),
                children: Vec::new(),
            },
        )],
    };
    let transform = Mat4::from_translation(Vec3::new(1.25, -0.5, 2.75))
        * Mat4::from_rotation_y(0.75)
        * Mat4::from_scale(Vec3::splat(2.0 / 3.0));
    let wave = |name: &str, p: &mut [f32; 9]| {
        if name == "flag" {
            p[3] = -0.05;
        }
    };
    let glow_rect = Rect {
        u0: 0.75,
        v0: 0.5,
        u1: 0.875,
        v1: 0.625,
        w: 16,
        h: 16,
    };
    let layers = [
        (
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.125,
                v1: 0.125,
                w: 16,
                h: 16,
            },
            0xFFFFFF,
            None,
        ),
        (
            Rect {
                u0: 0.125,
                v0: 0.0,
                u1: 0.25,
                v1: 0.125,
                w: 16,
                h: 16,
            },
            0xB02E26,
            Some(glow_rect),
        ),
        (
            Rect {
                u0: 0.25,
                v0: 0.0,
                u1: 0.375,
                v1: 0.125,
                w: 16,
                h: 16,
            },
            0x3C44AA,
            None,
        ),
        (
            Rect {
                u0: 0.375,
                v0: 0.0,
                u1: 0.5,
                v1: 0.125,
                w: 16,
                h: 16,
            },
            0xFED83D,
            Some(glow_rect),
        ),
    ];

    for lights in [
        diffuse_lights(false),
        diffuse_lights(true),
        (Vec3::new(0.4, 0.8, 0.4).normalize(), Vec3::Y),
    ] {
        let baked = is_baked_lights(lights);
        let mut quads = FlagQuads::new();
        collect_part_quads(
            &flag_model,
            "root",
            transform,
            &wave,
            lights,
            baked,
            &mut quads,
        );
        assert_eq!(quads.len(), 10);

        let mut single_pass = Vec::new();
        let mut multi_pass = Vec::new();
        for (sprite, tint, glow) in layers {
            let paint = Paint {
                sprite,
                tint,
                light: 0x00D0_00E0,
                lights,
                glow,
            };
            emit_flag_layer(&quads, paint, baked, &mut single_pass);
            draw_part(
                &flag_model,
                "root",
                transform,
                &wave,
                paint,
                &mut multi_pass,
            );
        }
        assert_eq!(single_pass.len(), multi_pass.len());
        for (a, b) in single_pass.iter().zip(&multi_pass) {
            assert_eq!(a.pos.map(f32::to_bits), b.pos.map(f32::to_bits));
            assert_eq!(a.uv.map(f32::to_bits), b.uv.map(f32::to_bits));
            assert_eq!(a.normal, b.normal);
            assert_eq!(a.color, b.color);
            assert_eq!(a.light, b.light);
            assert_eq!(a.layer, b.layer);
            assert_eq!(a.glint_uv.map(f32::to_bits), b.glint_uv.map(f32::to_bits));
        }
    }
}

const INITIAL_SECTION_REVISION: StaticSectionRevision = StaticSectionRevision {
    mesh: 1,
    block_entities: 1,
};

#[test]
fn single_pass_gpu_cache_default_skips_candidates_and_clears_on_disable() {
    let renderer = chest_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/chest/normal");
    let defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::new(0.5, 64.5, 0.5),
        partial: 0.0,
        game_time: 1,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0u32), ([2, 64, 0], 0u32)];
    let default_options = CacheOptions::default();

    // With default options (`!any_model_cache()`), neither `cache_candidates` nor
    // `section_revision` may be polled.
    let candidate_polls = Cell::new(0u32);
    let revision_polls = Cell::new(0u32);
    let mut single_pass_out = Vec::new();
    let (sections, visible_sections, stats) = renderer.render_with_gpu_cache_options(
        &scene,
        blocks.iter(),
        blocks.iter().inspect(|_| {
            candidate_polls.set(candidate_polls.get() + 1);
        }),
        default_options,
        1,
        |_| {
            revision_polls.set(revision_polls.get() + 1);
            Some(INITIAL_SECTION_REVISION)
        },
        &mut single_pass_out,
    );
    assert_eq!(candidate_polls.get(), 0);
    assert_eq!(revision_polls.get(), 0);
    assert!(sections.is_empty());
    assert!(visible_sections.is_empty());
    assert_eq!(stats.snapshot_revision, 0);
    assert_eq!(stats.dynamic_entities_drawn, 2);

    let mut uncached_out = Vec::new();
    renderer.render_with_cache_options(&scene, blocks.iter(), default_options, &mut uncached_out);
    assert_eq!(single_pass_out.len(), uncached_out.len());
    for (a, b) in single_pass_out.iter().zip(&uncached_out) {
        assert_eq!(a.pos.map(f32::to_bits), b.pos.map(f32::to_bits));
        assert_eq!(a.uv.map(f32::to_bits), b.uv.map(f32::to_bits));
        assert_eq!(a.normal, b.normal);
        assert_eq!(a.color, b.color);
        assert_eq!(a.light, b.light);
    }

    // Enable chest model cache -> populates static GPU section snapshot.
    let chest_options = CacheOptions {
        chests: true,
        signs: true,
        ..Default::default()
    };
    let mut cached_out = Vec::new();
    let (cached_sections, cached_visible, cached_stats) = renderer.render_with_gpu_cache_options(
        &scene,
        blocks.iter(),
        blocks.iter(),
        chest_options,
        1,
        |_| Some(INITIAL_SECTION_REVISION),
        &mut cached_out,
    );
    assert_eq!(cached_sections.len(), 1);
    assert_eq!(cached_visible.len(), 1);
    assert!(cached_stats.snapshot_revision > 0);
    assert!(cached_out.is_empty());

    // Disable chest model cache -> clears cached sections and bumps snapshot_revision
    // so GPU drops stale buffers, still without polling `cache_candidates` or `section_revision`.
    let mut cleared_out = Vec::new();
    let (cleared_sections, cleared_visible, cleared_stats) = renderer
        .render_with_gpu_cache_options(
            &scene,
            blocks.iter(),
            blocks.iter().inspect(|_| {
                candidate_polls.set(candidate_polls.get() + 1);
            }),
            default_options,
            1,
            |_| {
                revision_polls.set(revision_polls.get() + 1);
                Some(INITIAL_SECTION_REVISION)
            },
            &mut cleared_out,
        );
    assert_eq!(candidate_polls.get(), 0);
    assert_eq!(revision_polls.get(), 0);
    assert!(cleared_sections.is_empty());
    assert!(cleared_visible.is_empty());
    assert!(cleared_stats.snapshot_revision > cached_stats.snapshot_revision);
    assert_eq!(cleared_out.len(), uncached_out.len());

    // Subsequent default frame keeps the cleared snapshot_revision steady.
    let mut steady_out = Vec::new();
    let (_, _, steady_stats) = renderer.render_with_gpu_cache_options(
        &scene,
        blocks.iter(),
        std::iter::empty(),
        default_options,
        1,
        |_| unreachable!("section_revision must not run when model caches are off"),
        &mut steady_out,
    );
    assert_eq!(
        steady_stats.snapshot_revision,
        cleared_stats.snapshot_revision
    );
    assert_eq!(steady_out.len(), uncached_out.len());
}

#[test]
fn gpu_static_cache_pass2_dedups_validation_and_matches_uncached() {
    let renderer = shulker_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/shulker/shulker");
    let anim_calls = Cell::new(0u32);
    let anim = |_: [i32; 3], kind: AnimKind| {
        assert_eq!(kind, AnimKind::Shulker);
        anim_calls.set(anim_calls.get() + 1);
        BlockAnim::default()
    };
    let defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::new(0.5, 64.5, 0.5),
        anim: &anim,
        partial: 0.0,
        game_time: 10,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([0, 64, 0], 0u32), ([2, 64, 0], 0u32), ([4, 64, 0], 0u32)];
    let options = CacheOptions {
        shulker_boxes: true,
        ..Default::default()
    };
    let rev = |_: [i32; 3]| Some(INITIAL_SECTION_REVISION);

    // Warm frame.
    let mut dynamic_out = Vec::new();
    let (sections, visible, stats) = renderer.render_with_gpu_cache_options(
        &scene,
        blocks.iter(),
        blocks.iter(),
        options,
        1,
        rev,
        &mut dynamic_out,
    );
    assert_eq!(sections.len(), 1);
    assert_eq!(visible.len(), 1);
    assert_eq!(stats.static_entities_drawn, 3);
    assert!(dynamic_out.is_empty());

    // Steady frame: pass 1 validates each of the 3 shulkers once; pass 2 hits the
    // `validated_frame` fast path without re-querying `scene.anim`!
    anim_calls.set(0);
    let mut steady_dynamic = Vec::new();
    let (sections2, visible2, stats2) = renderer.render_with_gpu_cache_options(
        &scene,
        blocks.iter(),
        blocks.iter(),
        options,
        1,
        rev,
        &mut steady_dynamic,
    );
    assert_eq!(
        anim_calls.get(),
        3,
        "pass 2 must not re-validate entries already validated in pass 1"
    );
    assert_eq!(sections2.len(), 1);
    assert_eq!(visible2, [sections2[0].section]);
    assert_eq!(stats2.static_entities_drawn, 3);
    assert!(steady_dynamic.is_empty());
    let camera_relative = sections2[0]
        .vertices
        .iter()
        .map(|vertex| Vertex {
            pos: std::array::from_fn(|i| {
                vertex.pos[i]
                    + (f64::from(sections2[0].origin[i]) - scene.camera.to_array()[i]) as f32
            }),
            ..*vertex
        })
        .collect::<Vec<_>>();
    assert!(!camera_relative.is_empty());
    assert_same_vertices(&camera_relative, &render_direct(&renderer, &scene, &blocks));
}

#[test]
fn gpu_static_cache_pass2_banner_fast_path_reads_live_light() {
    let renderer = banner_renderer();
    let sprites = sprite_atlas(&[
        "entity/banner/banner_base",
        "entity/banner/base",
        "entity/banner/stripe_bottom",
    ]);
    let blocks = [([0, 64, 0], 0u32)];
    let options = CacheOptions {
        banners: true,
        ..Default::default()
    };
    let set_light = |world: &mut World, packed: u8| {
        let mut chunk = Chunk::empty(0, 0);
        let section_idx = chunk.section_index(64).unwrap();
        Arc::make_mut(&mut chunk.sections[section_idx]).light = Light::Uniform(packed);
        world.chunks.insert((0, 0), Arc::new(chunk));
    };
    let camera = DVec3::new(0.5, 64.5, 2.5);
    let run_frame = |world: &World, mesh_rev: u64| {
        let defaults = SceneDefaults::default();
        let scene = Scene {
            camera,
            partial: 0.25,
            game_time: 10,
            banner: &|_, visit: &mut dyn FnMut(&str, u32)| {
                visit("entity/banner/stripe_bottom", 0x3C44AA);
            },
            ..defaults.scene(world, &sprites)
        };
        let rev = |_: [i32; 3]| {
            Some(StaticSectionRevision {
                mesh: mesh_rev,
                block_entities: 1,
            })
        };
        let mut dynamic_out = Vec::new();
        let (sections, visible, _) = renderer.render_with_gpu_cache_options(
            &scene,
            blocks.iter(),
            blocks.iter(),
            options,
            1,
            rev,
            &mut dynamic_out,
        );
        assert_eq!(sections.len(), 1);
        assert_eq!(visible, [sections[0].section]);
        let static_camera_relative = sections[0]
            .vertices
            .iter()
            .map(|vertex| Vertex {
                pos: std::array::from_fn(|i| {
                    vertex.pos[i]
                        + (f64::from(sections[0].origin[i]) - scene.camera.to_array()[i]) as f32
                }),
                ..*vertex
            })
            .collect::<Vec<_>>();
        let direct = render_direct(&renderer, &scene, &blocks);
        (static_camera_relative, dynamic_out, direct)
    };

    let mut world = World::new(BlockStateId(0), 1);
    set_light(&mut world, 0xF0);
    assert_eq!(world.light(0, 64, 0), 0xF0);

    // Frame 1 (warm): caches the banner pole at 0xF0 and draws the dynamic flag at 0xF0.
    let (warm_pole, warm_flag, warm_direct) = run_frame(&world, 1);
    let warm_pole_len = warm_pole.len();
    assert!(!warm_pole.is_empty());
    assert!(!warm_flag.is_empty());
    assert!(warm_flag.iter().all(|v| v.light == vertex_light(0xF0)));
    let mut warm_combined = warm_pole;
    warm_combined.extend_from_slice(&warm_flag);
    assert_same_vertices(&warm_combined, &warm_direct);

    // Change world light without bumping `section_revision` (before remesh upload):
    // pass 1 keeps the cached banner pole (`key.light == 0xF0`) and stamps
    // `validated_frame`; pass 2 hits the fast path and must read live light 0x3A
    // for the dynamic flag, matching the direct uncached draw.
    set_light(&mut world, 0x3A);
    assert_eq!(world.light(0, 64, 0), 0x3A);
    let (steady_pole, steady_flag, steady_direct) = run_frame(&world, 1);
    assert_eq!(steady_pole.len(), warm_pole_len);
    assert_eq!(steady_flag.len(), warm_flag.len());
    assert!(steady_pole.iter().all(|v| v.light == vertex_light(0xF0)));
    assert!(steady_flag.iter().all(|v| v.light == vertex_light(0x3A)));
    assert_eq!(steady_direct.len(), steady_pole.len() + steady_flag.len());
    assert_same_vertices(&steady_flag, &steady_direct[steady_pole.len()..]);

    // Once the section's mesh revision bumps, the cached pole rebuilds at 0x3A too
    // and the full static + dynamic draw matches `render_direct`.
    let (rebuilt_pole, rebuilt_flag, rebuilt_direct) = run_frame(&world, 2);
    assert!(rebuilt_pole.iter().all(|v| v.light == vertex_light(0x3A)));
    assert!(rebuilt_flag.iter().all(|v| v.light == vertex_light(0x3A)));
    let mut rebuilt_combined = rebuilt_pole;
    rebuilt_combined.extend_from_slice(&rebuilt_flag);
    assert_same_vertices(&rebuilt_combined, &rebuilt_direct);
}

#[test]
fn sign_text_revision_skips_recomparison_and_invalidates_on_edit_and_pack_reload() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 180.0,
        }]
        .into(),
        ..Default::default()
    };
    let mut world = World::new(BlockStateId(0), 1);
    let sign_a = SignData {
        front: SignText {
            lines: ["alpha".into(), String::new(), String::new(), String::new()],
            ..Default::default()
        },
        ..Default::default()
    };
    let sign_b = SignData {
        front: SignText {
            lines: ["beta".into(), String::new(), String::new(), String::new()],
            ..Default::default()
        },
        ..Default::default()
    };
    world
        .block_entities
        .insert((0, 64, 0), BlockEntity::Sign(sign_a.clone()));
    world
        .block_entities
        .insert((2, 64, 0), BlockEntity::Sign(sign_b.clone()));
    let rev_initial = world.block_entities.sign_revision();

    // Non-sign mutations must not bump `sign_revision`.
    world
        .block_entities
        .insert((5, 64, 0), BlockEntity::Chest(Vec::new()));
    assert_eq!(world.block_entities.sign_revision(), rev_initial);
    let _ = world.block_entities.get_mut(&(5, 64, 0));
    assert_eq!(world.block_entities.sign_revision(), rev_initial);
    let _ = world.block_entities.remove(&(5, 64, 0));
    assert_eq!(world.block_entities.sign_revision(), rev_initial);

    let sprites = HashMap::new();
    let glyph_reads = Cell::new(0u32);
    let beta_char_reads = Cell::new(0u32);
    let glyph = |c: char| {
        glyph_reads.set(glyph_reads.get() + 1);
        if c == 'b' {
            beta_char_reads.set(beta_char_reads.get() + 1);
        }
        Glyph {
            rect: (c != ' ').then_some(Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.0625,
                v1: 0.0625,
                w: 8,
                h: 8,
            }),
            right: 8.0,
            bottom: 8.0,
            advance: 6.0,
            ..Glyph::default()
        }
    };
    let blocks = [([0, 64, 0], 0u32), ([2, 64, 0], 0u32)];

    let render_world = |world: &World, atlas_revision: u64, glyphs: (u64, u64)| {
        let sign_fn = |p: [i32; 3]| match world.block_entities.get(&(p[0], p[1], p[2])) {
            Some(BlockEntity::Sign(sign)) => Some(sign),
            _ => None,
        };
        let defaults = SceneDefaults::default();
        let scene = Scene {
            camera: DVec3::new(1.0, 64.5, 4.0),
            partial: 0.0,
            game_time: 10,
            atlas_revision,
            sign: &sign_fn,
            sign_revision: Some(world.block_entities.sign_revision()),
            glyph: &glyph,
            glyphs,
            ..defaults.scene(world, &sprites)
        };
        let mut out = Vec::new();
        renderer.render(&scene, blocks.iter(), &mut out);
        out
    };

    // Frame 1: lays out both signs ("alpha" = 5 chars, "beta" = 4 chars).
    let first = render_world(&world, 1, (0, 0));
    assert!(!first.is_empty());
    let initial_reads = glyph_reads.get();
    assert!(initial_reads > 0);
    assert!(beta_char_reads.get() > 0);

    // Frame 2: steady revision -> zero glyph layout reads, bit-identical output.
    glyph_reads.set(0);
    beta_char_reads.set(0);
    let second = render_world(&world, 1, (0, 0));
    assert_eq!(glyph_reads.get(), 0);
    assert_eq!(beta_char_reads.get(), 0);
    assert_eq!(first.len(), second.len());

    // Edit only sign_a via `get_mut` -> bumps `sign_revision`, rebuilds sign_a ONLY.
    if let Some(BlockEntity::Sign(sign)) = world.block_entities.get_mut(&(0, 64, 0)) {
        sign.front.lines[0] = "omega_edited".into();
    }
    assert_ne!(world.block_entities.sign_revision(), rev_initial);
    glyph_reads.set(0);
    beta_char_reads.set(0);
    let edited = render_world(&world, 1, (0, 0));
    assert!(glyph_reads.get() > 0);
    assert_eq!(
        beta_char_reads.get(),
        0,
        "unedited sign_b must stay cached without re-layout"
    );
    assert_ne!(edited.len(), first.len());

    // Next steady frame at the new revision -> zero glyph reads again.
    glyph_reads.set(0);
    beta_char_reads.set(0);
    let steady_after_edit = render_world(&world, 1, (0, 0));
    assert_eq!(glyph_reads.get(), 0);
    assert_eq!(steady_after_edit.len(), edited.len());

    // Pack reload (`atlas_revision` bump) must invalidate even when `sign_revision` is unchanged.
    glyph_reads.set(0);
    beta_char_reads.set(0);
    let _reloaded = render_world(&world, 2, (0, 0));
    assert!(glyph_reads.get() >= initial_reads);
    assert!(beta_char_reads.get() > 0);

    // So must another language: a sign's text may be translatable.
    beta_char_reads.set(0);
    let _translated = render_world(&world, 2, (0, 1));
    assert!(beta_char_reads.get() > 0);

    // Distinct `World` (dimension switch / reload) gets a distinct `sign_revision`.
    let mut world2 = World::new(BlockStateId(0), 1);
    world2.block_entities.insert(
        (0, 64, 0),
        BlockEntity::Sign(SignData {
            front: SignText {
                lines: ["x".into(), String::new(), String::new(), String::new()],
                ..Default::default()
            },
            ..Default::default()
        }),
    );
    assert_ne!(
        world2.block_entities.sign_revision(),
        world.block_entities.sign_revision()
    );
    glyph_reads.set(0);
    let other_world = render_world(&world2, 2, (0, 0));
    assert!(glyph_reads.get() > 0);
    assert_ne!(other_world.len(), edited.len());

    // Direct verification that matching `Some(rev)` skips `SignData` comparison
    // and bumping `rev` or passing `None` immediately re-compares.
    let pos = [10, 64, 10];
    let (a_fn, b_fn) = (|_: [i32; 3]| Some(&sign_a), |_: [i32; 3]| Some(&sign_b));
    let scene_defaults = SceneDefaults::default();
    let mut direct_scene = Scene {
        camera: DVec3::new(10.5, 64.5, 13.0),
        partial: 0.0,
        game_time: 10,
        sign: &a_fn,
        sign_revision: Some(777),
        glyph: &glyph,
        ..scene_defaults.scene(&world, &sprites)
    };
    let mut out_a = Vec::new();
    renderer.render(&direct_scene, [(pos, 0u32)].iter(), &mut out_a);
    // Same `Some(777)` skips deep compare -> returns cached `sign_a` vertex count.
    direct_scene.sign = &b_fn;
    let mut out_cached = Vec::new();
    renderer.render(&direct_scene, [(pos, 0u32)].iter(), &mut out_cached);
    assert_eq!(out_cached.len(), out_a.len());
    // Bumped `Some(778)` detects `sign_b != sign_a` and updates.
    direct_scene.sign_revision = Some(778);
    let mut out_b = Vec::new();
    renderer.render(&direct_scene, [(pos, 0u32)].iter(), &mut out_b);
    assert_ne!(out_b.len(), out_a.len());
    // `None` always compares directly.
    direct_scene.sign = &a_fn;
    direct_scene.sign_revision = None;
    let mut out_none = Vec::new();
    renderer.render(&direct_scene, [(pos, 0u32)].iter(), &mut out_none);
    assert_eq!(out_none.len(), out_a.len());
}

#[test]
fn black_glow_keeps_its_section_across_the_outline_distance() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 180.0,
        }]
        .into(),
        ..Default::default()
    };
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("glyph");
    let glyph = |_| Glyph {
        rect: Some(sprites["glyph"]),
        right: 8.0,
        bottom: 8.0,
        advance: 6.0,
        offset: 1.0,
        ..Glyph::default()
    };
    let defaults = SceneDefaults::default();
    let blocks = [([0, 64, 0], 0)];
    let options = CacheOptions {
        signs: true,
        ..Default::default()
    };
    let draw = |data: &SignData, distance: f64, spyglass_outline: bool| {
        let scene = Scene {
            camera: DVec3::new(0.5, 64.5, 0.5 + distance),
            spyglass_outline,
            sign: &|_| Some(data),
            glyph: &glyph,
            ..defaults.scene(&world, &sprites)
        };
        let (sections, _, stats) = renderer.render_with_gpu_cache_options(
            &scene,
            blocks.iter(),
            blocks.iter(),
            options,
            1,
            |_| Some(INITIAL_SECTION_REVISION),
            &mut Vec::new(),
        );
        let quads = sections
            .first()
            .map_or(0, |section| section.vertices.len() / 4);
        (quads, stats.snapshot_rebuilds)
    };

    // Black glow always draws one glyph plus its eight outline quads. An
    // empty yellow side contributes nothing, even through a spyglass.
    let mut sign = SignData::default();
    sign.front.glowing = true;
    sign.front.lines[0] = "A".into();
    sign.back.glowing = true;
    sign.back.color = 4;
    assert_eq!(draw(&sign, 16.0, false), (9, 1));
    assert_eq!(draw(&sign, 15.0, false), (9, 0));
    assert_eq!(draw(&sign, 16.0, true), (9, 0));

    // Once written, the back gains an outline when scoped or closer than 16.
    sign.back.lines[0] = "B".into();
    assert_eq!(draw(&sign, 16.0, false), (10, 1));
    assert_eq!(draw(&sign, 16.0, true), (18, 1));
    assert_eq!(draw(&sign, 15.0, false), (18, 0));
    assert_eq!(draw(&sign, 16.0, false), (10, 1));

    // Dye the front and remove the glow from the back.
    sign.front.color = 3;
    sign.back.glowing = false;
    assert_eq!(draw(&sign, 16.0, false), (2, 1));
    assert_eq!(draw(&sign, 15.0, false), (10, 1));

    sign.front.lines[0].clear();
    sign.back.lines[0].clear();
    assert_eq!(draw(&sign, 15.0, false), (0, 1));
    assert_eq!(draw(&sign, 16.0, false), (0, 0));
}

#[test]
fn a_kept_sign_leaves_its_buffer_out_of_view_and_follows_the_language() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 180.0,
        }]
        .into(),
        ..Default::default()
    };
    let mut world = World::new(BlockStateId(0), 1);
    let data = SignData {
        front: SignText {
            lines: ["text".into(), String::new(), String::new(), String::new()],
            ..Default::default()
        },
        ..Default::default()
    };
    for x in [0, 10] {
        world
            .block_entities
            .insert((x, 64, 0), BlockEntity::Sign(data.clone()));
    }
    let sign = |p: [i32; 3]| match world.block_entities.get(&(p[0], p[1], p[2])) {
        Some(BlockEntity::Sign(sign)) => Some(sign),
        _ => None,
    };
    let glyph_reads = Cell::new(0u32);
    let glyph = |_: char| {
        glyph_reads.set(glyph_reads.get() + 1);
        Glyph {
            rect: Some(Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.0625,
                v1: 0.0625,
                w: 8,
                h: 8,
            }),
            right: 8.0,
            bottom: 8.0,
            advance: 6.0,
            ..Glyph::default()
        }
    };
    let sprites = HashMap::new();
    let defaults = SceneDefaults::default();
    let blocks = [([0, 64, 0], 0u32), ([10, 64, 0], 0u32)];
    let options = CacheOptions {
        signs: true,
        ..Default::default()
    };
    let kept = |camera_x: f64, frame: u64, language: u64| {
        let scene = Scene {
            camera: DVec3::new(camera_x, 64.5, 0.5),
            sign: &sign,
            glyph: &glyph,
            glyphs: (0, language),
            ..defaults.scene(&world, &sprites)
        };
        let (sections, _, _) = renderer.render_with_gpu_cache_options(
            &scene,
            blocks.iter(),
            blocks.iter(),
            options,
            frame,
            |_| Some(StaticSectionRevision::default()),
            &mut Vec::new(),
        );
        sections.iter().map(|s| s.vertices.len()).sum::<usize>()
    };
    let both = kept(0.5, 1, 0);
    assert!(both > 0);
    // 60 blocks from the first sign, 70 from the second.
    assert_eq!(kept(-59.5, 2, 0) * 2, both);
    // Its text may be translatable: another language lays it out again, once.
    glyph_reads.set(0);
    kept(-59.5, 3, 0);
    assert_eq!(glyph_reads.get(), 0);
    kept(-59.5, 4, 1);
    assert!(glyph_reads.get() > 0);
    glyph_reads.set(0);
    kept(-59.5, 5, 1);
    assert_eq!(glyph_reads.get(), 0);
}

#[test]
fn a_banner_past_the_simple_distance_is_cached_whole_and_follows_its_layers() {
    let renderer = banner_renderer();
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprite_atlas(&[
        "entity/banner/banner_base",
        "entity/banner/base",
        "entity/banner/creeper",
    ]);
    let creeper = Cell::new(true);
    let layers = |_: [i32; 3], visit: &mut dyn FnMut(&str, u32)| {
        if creeper.get() {
            visit("entity/banner/creeper", 0);
        }
    };
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        banner: &layers,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([2, 64, 20], 0)];
    let options = CacheOptions {
        banners: true,
        ..Default::default()
    };
    let render = |scene: &Scene| {
        let mut dynamic = Vec::new();
        let (sections, _, _) = renderer.render_with_gpu_cache_options(
            scene,
            blocks.iter(),
            std::iter::empty(),
            options,
            1,
            |_| Some(INITIAL_SECTION_REVISION),
            &mut dynamic,
        );
        (
            dynamic.len(),
            sections[0].vertices.len(),
            sections[0].blended,
        )
    };
    // Waving: the pole is cached; the flag, its base colour and one pattern are drawn anew.
    assert_eq!(render(&scene), (12, 4, false));
    scene.simple_from = 16;
    assert_eq!(render(&scene), (0, 16, true));
    creeper.set(false);
    assert_eq!(render(&scene), (0, 12, true));
    scene.simple_from = 0;
    assert_eq!(render(&scene), (8, 4, false));
}

#[test]
fn a_sign_past_the_simple_distance_draws_no_text() {
    let renderer = BlockEntityRenderer {
        kinds: vec![Kind::Sign {
            hanging: false,
            wall: false,
            angle: 0.0,
        }]
        .into(),
        ..Default::default()
    };
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let data = SignData {
        front: SignText {
            lines: ["far".into(), String::new(), String::new(), String::new()],
            ..Default::default()
        },
        ..Default::default()
    };
    let sign_data = &data;
    let sign = move |_: [i32; 3]| Some(sign_data);
    let glyph = |_: char| Glyph {
        rect: Some(Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0625,
            v1: 0.0625,
            w: 8,
            h: 8,
        }),
        right: 8.0,
        bottom: 8.0,
        advance: 6.0,
        ..Glyph::default()
    };
    let defaults = SceneDefaults::default();
    let mut scene = Scene {
        sign: &sign,
        glyph: &glyph,
        ..defaults.scene(&world, &sprites)
    };
    let blocks = [([2, 64, 20], 0)];
    let options = CacheOptions {
        signs: true,
        ..Default::default()
    };
    let text = |scene: &Scene| {
        let mut out = Vec::new();
        renderer.render_with_cache_options(scene, blocks.iter(), options, &mut out);
        out.len()
    };
    let near = text(&scene);
    assert!(near > 0);
    scene.simple_from = 16;
    assert_eq!(text(&scene), 0);
    scene.simple_from = 32;
    assert_eq!(text(&scene), near);
}

fn visible_section(
    blocks: &[([i32; 3], u32)],
    revision: StaticSectionRevision,
) -> impl Iterator<Item = SkullCandidates<'_>> {
    std::iter::once(SkullCandidates {
        section: [0, 4, 0],
        blocks,
        revision,
        in_view: true,
    })
}

/// Heads kept for instanced drawing are built again when their section, their skin or their
/// profile data changes, and a head that moves is not kept.
#[test]
fn kept_heads_follow_blocks_and_skins() {
    let head = |kind, powered| Kind::Skull {
        kind,
        wall: None,
        segment: 0,
        powered,
    };
    let renderer = renderer_with_shapes(
        HashMap::from([("player_head", part(0.0)), ("dragon_skull", part(0.0))]),
        vec![
            head(SkullType::Player, false),
            head(SkullType::Dragon, true),
        ],
        HashMap::new(),
    );
    let mut sprites = sprites("entity/player/slim/steve");
    sprites.extend(
        [("skins/a", 0.25), ("entity/enderdragon/dragon", 0.5)].map(|(name, u0)| {
            (
                name.to_owned(),
                Rect {
                    u0,
                    v0: 0.0,
                    u1: u0 + 0.25,
                    v1: 0.25,
                    w: 64,
                    h: 64,
                },
            )
        }),
    );
    let world = World::new(BlockStateId(0), 1);
    let defaults = SceneDefaults::default();
    let skin = Cell::new("entity/player/slim/steve");
    let skull = |_| Some(skin.get().to_owned());
    let scene = Scene {
        skull: &skull,
        ..defaults.scene(&world, &sprites)
    };
    let kept = |blocks: &[([i32; 3], u32)], revision: u64| {
        let skull_world = SkullWorld {
            data_revision: 0,
            live: &|_, _| true,
            profile: &|_| Some(1),
            profiles_every_frame: false,
        };
        let candidates = visible_section(
            blocks,
            StaticSectionRevision {
                mesh: revision,
                block_entities: 0,
            },
        );
        let (rest, frame) = renderer.still_skulls(&scene, &skull_world, candidates);
        (rest[0].to_vec(), frame)
    };
    let uv = |frame: &StillSkullFrame| {
        let instance = frame.sections[0].instances[0];
        f32::from_bits(frame.corners[instance.mesh as usize][3])
    };
    let one = [([1, 64, 2], 0), ([3, 64, 2], 1)];
    let (rest, first) = kept(&one, 1);
    assert_eq!(rest, [([3, 64, 2], 1)]);
    assert_eq!(first.sections[0].instances.len(), 1);
    assert_eq!(first.sections[0].instances[0].block, [1, 64, 2]);
    let (_, unchanged) = kept(&one, 1);
    assert_eq!(unchanged.sections[0].revision, first.sections[0].revision);
    skin.set("skins/a");
    let (_, skinned) = kept(&one, 1);
    assert_ne!(skinned.sections[0].revision, first.sections[0].revision);
    assert_ne!(uv(&skinned), uv(&first));
    let two = [([1, 64, 2], 0), ([2, 64, 2], 0)];
    let (rest, placed) = kept(&two, 2);
    assert!(rest.is_empty());
    assert_eq!(placed.sections[0].instances.len(), 2);
}

/// A mesh no head uses any more is dropped, so walking past ever new player heads does not
/// fill the mesh texture for good; and a head that is gone stops being drawn before its
/// section is meshed again.
#[test]
fn kept_heads_drop_unused_meshes_and_removed_heads() {
    let renderer = renderer_with_shapes(
        HashMap::from([("player_head", part(0.0))]),
        vec![Kind::Skull {
            kind: SkullType::Player,
            wall: None,
            segment: 0,
            powered: false,
        }],
        HashMap::new(),
    );
    // More skins than the mesh texture has room for.
    const SKINS: usize = 40_000;
    let mut sprites = sprites("entity/player/slim/steve");
    let rect = sprites["entity/player/slim/steve"];
    sprites.extend((0..SKINS).map(|skin| (format!("skins/{skin}"), rect)));
    let world = World::new(BlockStateId(0), 1);
    let defaults = SceneDefaults::default();
    // One head, showing a skin no earlier frame had.
    let skin = Cell::new(0);
    let skull = |_| Some(format!("skins/{}", skin.get()));
    let scene = Scene {
        skull: &skull,
        ..defaults.scene(&world, &sprites)
    };
    let kept = |data_revision: u64, there: bool| {
        let live = move |_, _| there;
        let skull_world = SkullWorld {
            data_revision,
            live: &live,
            profile: &|_| Some(1),
            profiles_every_frame: false,
        };
        let candidates = visible_section(&[([1, 64, 2], 0)], StaticSectionRevision::default());
        let (rest, frame) = renderer.still_skulls(&scene, &skull_world, candidates);
        (rest[0].len(), frame)
    };
    let (_, first) = kept(0, true);
    let one = first.corners.len();
    assert!(SKINS * one > 1 << 17);
    for next in 1..SKINS {
        skin.set(next);
        kept(0, true);
    }
    let (rest, last) = kept(0, true);
    assert_eq!((rest, last.sections.len()), (0, 1));
    assert!(last.corners.len() < 1 << 17);

    // A blank head is kept without a profile and picks one up when its data changes; turning
    // per-frame profile heads on and off moves it between the two paths.
    let profile = Cell::new(None);
    let ask = |data_revision: u64, every_frame: bool| {
        let get = |_| profile.get();
        let skull_world = SkullWorld {
            data_revision,
            live: &|_, _| true,
            profile: &get,
            profiles_every_frame: every_frame,
        };
        let candidates = visible_section(&[([1, 64, 2], 0)], StaticSectionRevision::default());
        let (rest, frame) = renderer.still_skulls(&scene, &skull_world, candidates);
        (rest[0].len(), frame.sections.len())
    };
    assert_eq!(ask(1, true), (0, 1));
    profile.set(Some(7));
    assert_eq!(ask(2, true), (1, 0));
    assert_eq!(ask(2, false), (0, 1));
    assert_eq!(ask(2, true), (1, 0));
    assert_eq!(ask(2, false), (0, 1));

    let (_, gone) = kept(3, false);
    assert!(gone.sections.is_empty());
    assert!(gone.corners.is_empty());
}

#[test]
fn kept_lectern_books_follow_the_block_before_remeshing() {
    let renderer = renderer_with_shapes(
        HashMap::from([("book", part(0.0))]),
        vec![
            Kind::Lectern { y_rot: 0.0 },
            Kind::Lectern { y_rot: 90.0 },
            Kind::EnchantingTable,
        ],
        HashMap::new(),
    );
    let world = World::new(BlockStateId(0), 1);
    let sprites = sprites("entity/enchantment/enchanting_table_book");
    let defaults = SceneDefaults::default();
    let mut scene = defaults.scene(&world, &sprites);
    scene.camera = DVec3::new(2.25, 78.5, 1.75);
    let books = [
        ([1, 79, 2], 0),
        ([2, 79, 2], 0),
        ([3, 79, 2], 1),
        ([4, 79, 2], 2),
    ];
    let present = Cell::new(true);
    let live = |pos, _| pos != books[0].0 || present.get();
    let kept = |mesh| {
        let world = SkullWorld {
            data_revision: 1,
            live: &live,
            profile: &|_| panic!("only heads need a profile"),
            profiles_every_frame: false,
        };
        renderer.still_skulls(
            &scene,
            &world,
            visible_section(
                &books,
                StaticSectionRevision {
                    mesh,
                    block_entities: 1,
                },
            ),
        )
    };
    let (rest, first) = kept(1);
    assert_eq!(&*rest[0], &[books[3]]);
    let section = &first.sections[0];
    assert_eq!(section.instances.len(), 3);
    assert_eq!(section.instances[0].mesh, section.instances[1].mesh);
    assert_ne!(section.instances[0].mesh, section.instances[2].mesh);
    // Reconstruct the kept draw at the camera, including both facings.
    let mut vertices = Vec::new();
    for instance in &*section.instances {
        let origin = (DVec3::from(instance.block.map(f64::from)) - scene.camera).as_vec3();
        let start = instance.mesh as usize;
        for words in &first.corners[start..start + section.runs[0].vertices as usize] {
            let mut vertex = *bytemuck::from_bytes::<Vertex>(bytemuck::cast_slice(&words[..11]));
            vertex.pos = (Vec3::from(vertex.pos) + origin).to_array();
            vertex.light = instance.light;
            vertices.push(vertex);
        }
    }
    assert_same_vertices(&vertices, &render_direct(&renderer, &scene, &books[..3]));
    let (_, same) = kept(1);
    assert_eq!(same.sections[0].revision, section.revision);
    // Taking a book changes the block state without a new skull or sign revision.
    present.set(false);
    let (rest, fewer) = kept(1);
    assert_eq!(&*rest[0], &[books[0], books[3]]);
    assert_eq!(fewer.sections[0].instances.len(), 2);
    assert_eq!(fewer.sections[0].instances[0].block, books[1].0);
    present.set(true);
    let (rest, _) = kept(1);
    assert!(rest[0].contains(&books[0]));
    let (_, relit) = kept(2);
    assert_eq!(relit.sections[0].instances.len(), 3);
    assert_ne!(relit.sections[0].revision, fewer.sections[0].revision);
}
