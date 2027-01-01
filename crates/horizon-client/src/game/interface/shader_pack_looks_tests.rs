//! The terrain's quad looks (`HORIZON_TERRAIN_LOOKS=1`) through pack changes on a real
//! offscreen renderer: what its arenas hold of a section, read back, is what the mesher handed
//! over.
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use crate::game::native_hooks::particle_count_tests::{frame_event_loop, frame_scene_on};
use horizon_client::chunk::Chunk;
use horizon_client::mesher::{Mesher, SectionMesh};
use std::time::Duration;

/// The manifest of a 0.2 pack with a material stage, and `[shadow]` where `shadow`.
fn manifest(shadow: bool) -> String {
    format!(
        "schema = 1\nid = \"looks\"\nname = \"Looks\"\nversion = \"1\"\napi = \"0.2\"\n\
         [material]\nfile = \"material.wgsl\"\n{}",
        if shadow { "[shadow]\n" } else { "" }
    )
}

/// That pack, checked.
fn pack(shadow: bool) -> horizon_shader_api::Report {
    use horizon_shader_api::{MANIFEST, Pack, check};
    let manifest = manifest(shadow);
    let material =
        "fn material(input: MaterialInput) -> Surface { return Surface(input.albedo); }\n";
    let files = [(MANIFEST, manifest.as_str()), ("material.wgsl", material)]
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()));
    check(&Pack::from_files(files.into_iter().collect()).unwrap()).unwrap()
}

pub(in crate::game) fn install(game: &mut super::Game<'_>, shadow: bool) {
    let renderer = game.renderer.as_mut().unwrap();
    let pack = (
        pack(shadow),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Default::default(),
    );
    renderer.set_native_shader_pack(Some(pack)).unwrap();
}

/// Section `sy` of column (0, 0), meshed as the game's workers mesh it, with its quads' looks
/// while the game asks for them (`streaming.looks`).
fn mesh(game: &super::Game<'_>, sy: i32) -> SectionMesh {
    let context = game.worker_context();
    let chunk = |x: i32, z: i32| game.world.chunks.get(&(x, z)).map(|c| &**c);
    let region: [[Option<&Chunk>; 3]; 3] =
        std::array::from_fn(|dz| std::array::from_fn(|dx| chunk(dx as i32 - 1, dz as i32 - 1)));
    let s = &game.streaming;
    let mut mesher = Mesher {
        nether_shading: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: game.renderer.as_ref().unwrap().shader_pack_kind() == Some("iris"),
        looks: s.looks,
        assets: &context.assets,
        render: &context.render,
        tables: &context.tables,
        biomes: &context.biomes,
        visibility: context.tables.visibility.clone(),
        zoom: s.biome_zoom,
        blend_radius: s.biome_blend,
        smooth_lighting: s.smooth_lighting,
        cutout_leaves: s.cutout_leaves,
        opaque_ice: false,
        translucent_layers: &[],
        model_data: &[],
        leaf_culling: s.leaf_culling,
        hidden_states: &context.hidden_states,
        part_tables: &context.part_tables,
    };
    let mut mesh = mesher.mesh(&region, sy);
    mesh.sort_solid();
    mesh
}

/// A frame drawn, after the game's own work before it (the pack's inputs).
pub(in crate::game) fn frame(game: &mut super::Game<'_>) {
    game.render_and_flip(Duration::from_secs_f64(1.0 / 60.0))
        .unwrap();
}

/// What the arenas hold of section `key`'s looks is its mesh's, solid and translucent, and
/// some are there; whether translucent quads have an arena of their own.
fn held_as_handed(game: &mut super::Game<'_>, key: (i32, i32, i32), case: &str) -> bool {
    let renderer = game.renderer.as_mut().unwrap();
    let (parts, split) = renderer.section_looks(key).expect(case);
    for (part, name) in parts.iter().zip(["solid", "translucent"]) {
        assert!(!part.handed.is_empty(), "{case}: {name} quads have looks");
        assert!(
            part.handed.iter().any(|l| l.0[0] != 0),
            "{case}: {name} looks are set"
        );
        let held = part
            .held
            .as_ref()
            .unwrap_or_else(|| panic!("{case}: {name} has no looks"));
        let wrong = held
            .iter()
            .zip(&part.handed)
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            held.len() == part.handed.len() && wrong == 0,
            "{case}: {name}: {wrong} of {} slots differ",
            held.len()
        );
    }
    split
}

/// The offscreen game with a section of stone, water, glass, a torch and a lantern, whose
/// uploads the renderer keeps copies of: the event loop holding the window, and the section.
pub(in crate::game) fn scene(
    game: &mut super::Game<'_>,
) -> (winit::event_loop::EventLoop<()>, (i32, i32, i32)) {
    let event_loop = frame_event_loop();
    let key = scene_on(game, &event_loop);
    (event_loop, key)
}

/// [`scene`] in a window of `event_loop`.
pub(in crate::game) fn scene_on(
    game: &mut super::Game<'_>,
    event_loop: &winit::event_loop::EventLoop<()>,
) -> (i32, i32, i32) {
    frame_scene_on(game, event_loop);
    for x in -1..=1 {
        for z in -1..=1 {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), std::sync::Arc::new(chunk));
        }
    }
    let state = |name: &str| game.pack.assets.registry.default_state(name).unwrap();
    let [stone, water, glass, torch, lantern] = [
        "minecraft:stone",
        "minecraft:water",
        "minecraft:white_stained_glass",
        "minecraft:torch",
        "minecraft:lantern",
    ]
    .map(state);
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, 62, z, stone).unwrap();
        }
    }
    for x in 4..8 {
        game.world.set(x, 63, 4, water).unwrap();
        game.world.set(x, 63, 8, glass).unwrap();
    }
    game.world.set(10, 63, 10, torch).unwrap();
    game.world.set(12, 63, 10, lantern).unwrap();
    let sy = (62 - game.world.bottom_y()).div_euclid(16);
    game.renderer.as_mut().unwrap().keep_capture_copies(true);
    (0, sy, 0)
}

/// Section `key` meshed as the game asks now, uploaded, and a frame drawn.
pub(in crate::game) fn upload(game: &mut super::Game<'_>, key: (i32, i32, i32)) {
    let mesh = mesh(game, key.1);
    game.renderer.as_mut().unwrap().upload(key, &mesh);
    frame(game);
}

/// A material can read each block's own UVs. Switching either way must also retire
/// the section already uploaded, even when the pack needs no separate quad looks.
#[test]
#[ignore = "daily"]
fn native_material_preserves_block_faces_across_pack_switches() {
    use horizon_client::mesher::packed;

    let name =
        "game::shader_pack_looks_tests::native_material_preserves_block_faces_across_pack_switches";
    if run_fresh_cases(name, "HORIZON_TEST_GREEDY_MATERIAL", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (_event_loop, key) = scene(game);
        game.settings.horizon.greedy_meshing = true;
        game.settings.smooth_lighting = false;
        game.settings.biome_blend = 0;
        game.apply_settings();
        let brick = game
            .pack
            .assets
            .registry
            .default_state("minecraft:bricks")
            .unwrap();
        let y = game.world.bottom_y() + key.1 * 16 + 6;
        for x in 4..12 {
            for z in 4..12 {
                game.world.set(x, y, z, brick).unwrap();
            }
        }
        let top_faces = |game: &super::Game<'_>| {
            // Exercise the compact mesher even on software adapters without flat draws.
            // Upload only the renderer's actual layout in `upload`.
            let previous = packed::packing();
            packed::pack_quads(true);
            let section = mesh(game, key.1);
            packed::pack_quads(previous);
            section
                .solid
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|quad| quad.iter().all(|v| v.pos[1] == 7.0))
                .count()
        };
        frame(game);
        assert_eq!(top_faces(game), 1);
        upload(game, key);
        assert!(game.renderer.as_ref().unwrap().has_section(key));
        install(game, false);
        frame(game);
        assert!(!game.renderer.as_ref().unwrap().has_section(key));
        assert_eq!(top_faces(game), 64);
        upload(game, key);
        assert!(game.renderer.as_ref().unwrap().has_section(key));
        game.renderer.as_mut().unwrap().drop_shader_packs();
        frame(game);
        assert!(!game.renderer.as_ref().unwrap().has_section(key));
        assert_eq!(top_faces(game), 1);
    });
}

/// The game takes up the looks a frame or two after the pack asks for them, and meshes again:
/// the section is uploaded once it has.
fn install_and_upload(game: &mut super::Game<'_>, key: (i32, i32, i32), shadow: bool) {
    install(game, shadow);
    frame(game);
    frame(game);
    assert!(game.streaming.looks, "the game meshes with looks");
    upload(game, key);
}

/// A section's looks stay what the mesher handed over: when a pack that reads them replaces
/// another in one frame (the picker drops the old pack, then loads the new), when the same pack
/// loads again, and when the new pack lays translucent quads out in an arena of their own.
#[test]
#[ignore = "daily"]
fn terrain_looks_stay_with_their_quads_through_pack_changes() {
    let name =
        "game::shader_pack_looks_tests::terrain_looks_stay_with_their_quads_through_pack_changes";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (_event_loop, key) = scene(game);
        install_and_upload(game, key, true);
        held_as_handed(game, key, "first pack");
        // The picker's change of pack: the old one dropped, the new one loaded, one frame.
        game.renderer.as_mut().unwrap().drop_shader_packs();
        install(game, true);
        frame(game);
        frame(game);
        let split = held_as_handed(game, key, "another pack");
        install(game, true);
        frame(game);
        frame(game);
        held_as_handed(game, key, "the same pack again");
        // A device without flat draws (a software renderer) keeps that arena under every pack.
        if !game.renderer.as_ref().unwrap().flat_draws() {
            assert!(split, "the translucent arena is always there");
            return;
        }
        // Without `[shadow]`, flat draws give translucent quads an arena of their own: the
        // layout change drops every section, which the game meshes again.
        install(game, false);
        frame(game);
        assert!(game.renderer.as_mut().unwrap().take_dropped_sections());
        upload(game, key);
        let now = held_as_handed(game, key, "translucent arena");
        assert!(!split && now, "the translucent arena came with the pack");
    });
}

/// A renderer made again on the same device for another frame takes the world
/// (`Renderer::take_world`, the game's `rebuild_renderer`): the sections' looks go with it,
/// stay, with the layouts the pack had, through the frames drawn before the game loads its
/// pack again, and the pack, which takes them too, keeps them as they are: the world isn't
/// meshed again.
#[test]
#[ignore = "daily"]
fn terrain_looks_go_with_the_world_to_a_new_renderer() {
    let name = "game::shader_pack_looks_tests::terrain_looks_go_with_the_world_to_a_new_renderer";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        install_and_upload(game, key, true);
        held_as_handed(game, key, "the first renderer");
        make_again(game, &event_loop);
        frame(game);
        frame(game);
        assert!(
            !game.renderer.as_mut().unwrap().take_dropped_sections(),
            "kept for the pack"
        );
        assert!(
            game.renderer.as_ref().unwrap().terrain_looks(),
            "held for the pack"
        );
        assert!(game.streaming.looks, "the game meshes with looks still");
        install(game, true);
        frame(game);
        frame(game);
        assert!(!game.renderer.as_mut().unwrap().take_dropped_sections());
        held_as_handed(game, key, "the renderer made again");
    });
}

/// Sections the renderer dropped before the new one took its world, as turning off a pack with
/// a frame of its own does, are still meshed again.
#[test]
#[ignore = "daily"]
fn sections_dropped_before_a_new_renderer_are_meshed_again() {
    let name =
        "game::shader_pack_looks_tests::sections_dropped_before_a_new_renderer_are_meshed_again";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        frame(game);
        upload(game, key);
        let _ = game.renderer.as_mut().unwrap().take_dropped_sections();
        install(game, false);
        frame(game);
        let dropped = game.renderer.as_mut().unwrap().section_looks(key);
        assert!(dropped.is_none(), "dropped for the looks");
        make_again(game, &event_loop);
        assert!(game.renderer.as_mut().unwrap().take_dropped_sections());
    });
}

thread_local! {
    static LAST_UPLOAD: std::cell::Cell<Option<fn(&wgpu::Device)>> = const { std::cell::Cell::new(None) };
}

/// Change the mesh layout and fail an upload after the replacement has built its last shaders.
pub(super) fn last_upload(device: &wgpu::Device) {
    use horizon_client::mesher::packed;
    if let Some(upload) = LAST_UPLOAD.take() {
        packed::pack_quads(!packed::packing());
        upload(device);
    }
}

fn invalid_buffer(device: &wgpu::Device) {
    let _ = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 4,
        usage: wgpu::BufferUsages::empty(),
        mapped_at_creation: false,
    });
}

fn oversized_texture(device: &wgpu::Device) {
    // The largest texture a device names, terabytes that none has.
    let limits = device.limits();
    let largest = wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: limits.max_texture_dimension_2d,
            height: limits.max_texture_dimension_2d,
            depth_or_array_layers: limits.max_texture_array_layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    };
    std::thread::scope(|scope| {
        scope.spawn(|| device.create_texture(&largest));
    });
}

/// Video memory has no room for the renderer made in the place of the one that draws, found on
/// a thread that builds part of it (#29247): the game goes on with the one it has, its world
/// and its mesh layout.
#[test]
#[ignore = "daily"]
fn a_renderer_without_room_leaves_the_one_that_draws() {
    use horizon_client::{crash::contain, mesher::packed};
    let name = "game::shader_pack_looks_tests::a_renderer_without_room_leaves_the_one_that_draws";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        install_and_upload(game, key, true);
        let layout = packed::packing();
        LAST_UPLOAD.set(Some(oversized_texture));
        let refused = game.new_renderer(hidden_window(&event_loop));
        assert!(
            LAST_UPLOAD.get().is_none(),
            "the new renderer reached its last upload"
        );
        let refused = refused.err().unwrap().to_string();
        assert_eq!(refused, "video memory is full");
        assert_eq!(packed::packing(), layout);
        // Validation still panics, but a caller that catches it can draw and retry.
        LAST_UPLOAD.set(Some(invalid_buffer));
        let broken = contain(|| {
            let _ = game.new_renderer(hidden_window(&event_loop));
        });
        assert_eq!(packed::packing(), layout, "after a validation error");
        let drawing = game.renderer.as_ref().unwrap();
        for ended in [broken, contain(|| invalid_buffer(&drawing.device))] {
            let why = ended.unwrap_err();
            assert!(why.starts_with("wgpu error"), "{why}");
        }
        frame(game);
        held_as_handed(game, key, "the renderer that stayed");
        make_again(game, &event_loop);
        install(game, true);
        frame(game);
        held_as_handed(game, key, "the retry");
    });
}

/// The same with Improved Transparency on: the frames drawn before the pack is back run no pack,
/// so they would take the transparency path, whose group 2 the pages' looks take (a wgpu
/// validation panic, "Terrain quad looks" against "Improved transparency"). They draw the
/// ordinary way until the pack is back.
#[test]
#[ignore = "daily"]
fn a_world_held_with_looks_draws_without_improved_transparency() {
    let name = "game::shader_pack_looks_tests::a_world_held_with_looks_draws_without_improved_transparency";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        install_and_upload(game, key, true);
        make_again(game, &event_loop);
        game.settings.improved_transparency = true;
        game.renderer.as_mut().unwrap().improved_transparency = true;
        frame(game);
        frame(game);
        assert!(
            game.renderer.as_ref().unwrap().terrain_looks(),
            "held for the pack"
        );
        install(game, true);
        frame(game);
        held_as_handed(game, key, "the pack back");
    });
}

fn hidden_window(
    event_loop: &winit::event_loop::EventLoop<()>,
) -> std::sync::Arc<winit::window::Window> {
    #[allow(deprecated)]
    let window = event_loop
        .create_window(
            winit::window::Window::default_attributes()
                .with_visible(false)
                .with_inner_size(winit::dpi::PhysicalSize::new(320, 240)),
        )
        .unwrap();
    std::sync::Arc::new(window)
}

/// The game's renderer made again on the same device, taking the world (`rebuild_renderer`).
fn make_again(game: &mut super::Game<'_>, event_loop: &winit::event_loop::EventLoop<()>) {
    let mut renderer = game.new_renderer(hidden_window(event_loop)).unwrap();
    assert!(renderer.take_world(game.renderer.as_mut().unwrap()));
    game.renderer = Some(renderer);
}

/// A world held for its pack by a renderer made again stops waiting when the game's load of
/// that pack fails (its files changed and no longer build): it follows no pack again, its
/// looks off.
#[test]
#[ignore = "daily"]
fn a_world_held_for_a_pack_that_no_longer_builds_follows_no_pack() {
    let name = "game::shader_pack_looks_tests::a_world_held_for_a_pack_that_no_longer_builds_follows_no_pack";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        install_and_upload(game, key, false);
        make_again(game, &event_loop);
        frame(game);
        assert!(
            game.renderer.as_ref().unwrap().terrain_looks(),
            "held for the pack"
        );
        let files = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| std::fs::write(files.path().join(name), text).unwrap();
        file(horizon_shader_api::MANIFEST, &manifest(false));
        file(
            "material.wgsl",
            "fn material(input: MaterialInput) -> Surface {",
        );
        game.tick_native_shader_pack(files.path());
        game.wait_native_shader_pack();
        frame(game);
        frame(game);
        let renderer = game.renderer.as_ref().unwrap();
        assert!(!renderer.terrain_looks(), "no pack to hold it for");
        assert!(!game.streaming.looks, "the game meshes without looks");
    });
}

/// A world held for its pack by a renderer made again stops waiting when the pack's folder is
/// gone: the game never reads it (no files, no stamp), so the world follows no pack again.
#[test]
#[ignore = "daily"]
fn a_world_held_for_a_pack_whose_folder_is_gone_follows_no_pack() {
    let name = "game::shader_pack_looks_tests::a_world_held_for_a_pack_whose_folder_is_gone_follows_no_pack";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (event_loop, key) = scene(game);
        install_and_upload(game, key, false);
        make_again(game, &event_loop);
        frame(game);
        assert!(
            game.renderer.as_ref().unwrap().terrain_looks(),
            "held for the pack"
        );
        let files = tempfile::tempdir().unwrap();
        game.tick_native_shader_pack(&files.path().join("gone"));
        frame(game);
        frame(game);
        let renderer = game.renderer.as_ref().unwrap();
        assert!(!renderer.terrain_looks(), "no pack to hold it for");
        assert!(!game.streaming.looks, "the game meshes without looks");
    });
}

/// Sections uploaded without looks in a page with more slots than looks fit in a storage
/// binding (a stand-in limit; a translucent page may be past the real one): when a pack turns
/// looks on, the renderer drops every section at once, and the pages the game's meshes go to
/// then keep to the limit with their looks.
#[test]
#[ignore = "daily"]
fn pages_past_the_look_limit_are_dropped_when_looks_turn_on() {
    let name =
        "game::shader_pack_looks_tests::pages_past_the_look_limit_are_dropped_when_looks_turn_on";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (_event_loop, key) = scene(game);
        frame(game);
        assert!(!game.streaming.looks);
        upload(game, key);
        let renderer = game.renderer.as_mut().unwrap();
        assert!(renderer.section_looks(key).is_some(), "uploaded");
        // A translucent page holds 2^18 slots or more from its first: a quarter of that.
        assert!(
            renderer.section_looks(key).unwrap().1,
            "translucent quads apart"
        );
        renderer.limit_translucent_look_pages(1 << 16);
        let _ = renderer.take_dropped_sections();
        // Without `[shadow]`, as without a pack: the same layout of translucent quads.
        install(game, false);
        frame(game);
        assert!(
            game.renderer.as_mut().unwrap().section_looks(key).is_none(),
            "dropped"
        );
        // The game meshes them again with the looks at once, not without and then again.
        assert!(!game.streaming.looks);
        game.update_world();
        assert!(game.streaming.looks, "the game meshes with looks");
        upload(game, key);
        held_as_handed(game, key, "pages within the limit");
    });
}

/// A section resident when looks turn on, in a page that holds them (on a device whose storage
/// bindings take a whole page's looks), has none of its own: the page's new looks are zeros (face
/// 0, down). The renderer drops it at once, before a frame draws it so, and the game meshes it
/// again with its looks.
#[test]
#[ignore = "daily"]
fn sections_without_looks_are_dropped_when_looks_turn_on() {
    let name =
        "game::shader_pack_looks_tests::sections_without_looks_are_dropped_when_looks_turn_on";
    if run_fresh_cases(name, "HORIZON_TERRAIN_LOOKS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (_event_loop, key) = scene(game);
        frame(game);
        assert!(!game.streaming.looks);
        upload(game, key);
        let renderer = game.renderer.as_mut().unwrap();
        assert!(renderer.section_looks(key).is_some(), "uploaded");
        renderer.lift_look_limits();
        let _ = renderer.take_dropped_sections();
        // Without `[shadow]`, as without a pack: the same layout of translucent quads, so
        // nothing else drops the section.
        install(game, false);
        frame(game);
        let renderer = game.renderer.as_mut().unwrap();
        assert!(renderer.terrain_looks(), "looks on");
        assert!(renderer.section_looks(key).is_none(), "dropped");
        // The game meshes them again with the looks at once (`take_dropped_sections`).
        game.update_world();
        assert!(game.streaming.looks, "the game meshes with looks");
        upload(game, key);
        held_as_handed(game, key, "meshed again with looks");
    });
}

/// Only packs that draw solid terrain in the main view or the shadow map need
/// individual solid faces. Translucent faces keep their sources through every switch.
#[test]
#[ignore = "daily"]
fn iris_terrain_passes_restore_individual_faces_and_sources() {
    use horizon_client::mesher::packed;
    use horizon_shaders::{Macros, Pack, read_properties};

    let name =
        "game::shader_pack_looks_tests::iris_terrain_passes_restore_individual_faces_and_sources";
    if run_fresh_cases(name, "HORIZON_TEST_GREEDY_IRIS", &["1"]) {
        return;
    }
    with_client_game(|game| {
        let (_event_loop, key) = scene(game);
        game.settings.horizon.greedy_meshing = true;
        game.settings.smooth_lighting = false;
        game.settings.biome_blend = 0;
        game.apply_settings();
        let brick = game
            .pack
            .assets
            .registry
            .default_state("minecraft:bricks")
            .unwrap();
        let y = game.world.bottom_y() + key.1 * 16 + 6;
        for x in 4..12 {
            for z in 4..12 {
                game.world.set(x, y, z, brick).unwrap();
            }
        }
        let mut translucent = None;
        for (pass, draws_solid) in [
            (None, false),
            (Some("gbuffers_terrain"), true),
            (None, false),
            (Some("shadow"), true),
            (Some("gbuffers_water"), false),
            (Some("gbuffers_terrain"), true),
            (Some("shadow_water"), false),
        ] {
            let files = tempfile::tempdir().unwrap();
            let dir = files.path().join("shaders");
            std::fs::create_dir(&dir).unwrap();
            if matches!(pass, Some("shadow" | "shadow_water")) {
                std::fs::write(dir.join("shaders.properties"), "shadow.enabled=true\n").unwrap();
            }
            for program in ["composite"].into_iter().chain(pass) {
                std::fs::write(
                    dir.join(format!("{program}.vsh")),
                    "#version 120\nvoid main() { gl_Position = ftransform(); }\n",
                )
                .unwrap();
                let fragment = "#version 120\n/* DRAWBUFFERS:0 */\n\
                    void main() { gl_FragData[0] = vec4(1.0); }\n";
                std::fs::write(dir.join(format!("{program}.fsh")), fragment).unwrap();
            }
            let pack = Pack::open(files.path()).unwrap();
            let mut macros = Macros::standard();
            let (props, _) = read_properties(&pack, &mut macros);
            let renderer = game.renderer.as_mut().unwrap();
            let post = renderer.translate_pack(&pack, "", &props, &macros).unwrap();
            match pass {
                Some("gbuffers_water") => assert!(post.water.is_some()),
                Some("shadow_water") => assert!(post.shadow_water.is_some()),
                _ => {}
            }
            renderer
                .set_shader_pack(0, Some(post), &[])
                .unwrap()
                .unwrap();
            frame(game);
            assert!(
                !game.renderer.as_ref().unwrap().has_section(key),
                "{pass:?}"
            );
            // Exercise the compact mesher on software adapters too. The upload
            // below uses the actual device layout.
            let previous = packed::packing();
            packed::pack_quads(true);
            let section = mesh(game, key.1);
            packed::pack_quads(previous);
            let tops = section
                .solid
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|quad| quad.iter().all(|v| v.pos[1] == 7.0))
                .count();
            if draws_solid {
                assert_eq!(tops, 64, "{pass:?}");
                assert_eq!(section.solid_sources.len(), section.solid.len() / 4);
            } else {
                assert_eq!(tops, 1, "{pass:?}");
                assert!(section.solid_sources.is_empty());
            }
            assert!(!section.translucent_sources.is_empty());
            if let Some(first) = &translucent {
                assert_eq!(&section.translucent_sources, first);
            } else {
                translucent = Some(section.translucent_sources);
            }
            upload(game, key);
            assert!(game.renderer.as_ref().unwrap().has_section(key));
        }
    });
}
