//! Original asset-free standard-pack entity fixture. Run with throwaway HORIZON_HOME,
//! HORIZON_LAUNCHER_HOME, XDG_DATA_HOME and XDG_CONFIG_HOME (AGENTS.md).
//! `python3 tools/run_standard_pack_gpu_entities.py <output-dir>`
use client::{
    gfx::{
        Frame, Renderer, ScreenshotRequest,
        entity_skin::{SkinFrame, SkinJob, SkinPart, SkinVertex},
        pack_draw::EntitySpan,
    },
    graphics::GraphicsApi,
    hud::HudBatch,
    render_slots as native_render,
};
use horizon_client_render as client;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowId},
};

static NEEDS_SPANS: AtomicBool = AtomicBool::new(false);
static OBSERVED: AtomicUsize = AtomicUsize::new(0);
fn observe_needs(needs: &mut native_render::RenderNeeds) {
    needs.entity_spans |= NEEDS_SPANS.load(Ordering::Relaxed);
}
fn observe_world(world: &mut native_render::WorldDrawn<'_>) {
    if NEEDS_SPANS.load(Ordering::Relaxed) {
        assert_eq!(world.entities.len(), 12);
        assert_eq!(
            world.spans.iter().map(|s| s.id).collect::<Vec<_>>(),
            [77, 88, 99]
        );
        OBSERVED.fetch_add(1, Ordering::Relaxed);
    }
}
fn install_observer() {
    native_render::install(native_render::Slots {
        world_views: |_| {},
        world_views_hooked: || false,
        world_view_drawn: |_| {},
        world_drawn: observe_world,
        hand_drawn: |_| {},
        render_needs: observe_needs,
        world_drawn_hooked: || true,
        hand_drawn_hooked: || false,
        world_clouds: |_| {},
        world_clouds_hooked: || false,
    });
}

fn pack(renderer: &mut Renderer, folder: &Path, valid: bool) {
    let shaders = folder.join("shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    let vertex = "#version 120\nvarying vec2 uv; void main(){gl_Position=ftransform();uv=gl_MultiTexCoord0.xy;}\n";
    let fragment = "#version 120\nuniform int entityId; uniform int blockEntityId; uniform vec4 entityColor; void main(){gl_FragData[0]=vec4(float(entityId)/255.0,entityColor.a,float(blockEntityId)/255.0,1.0);}\n";
    let terrain = "#version 120
        attribute vec4 mc_Entity; attribute vec4 at_midBlock; attribute vec4 at_tangent;
        varying vec3 sampleData;
        void main() {
            gl_Position=ftransform();
            sampleData=vec3(mc_Entity.x,-gl_Normal.z*65.0,-at_tangent.w*at_tangent.y*at_midBlock.w*7.0);
        }";
    for program in [
        "gbuffers_entities",
        "gbuffers_block",
        "gbuffers_entities_translucent",
        "gbuffers_terrain",
        "gbuffers_water",
    ] {
        let solid = program == "gbuffers_terrain";
        std::fs::write(
            shaders.join(format!("{program}.vsh")),
            if solid { terrain } else { vertex },
        )
        .unwrap();
        std::fs::write(
            shaders.join(format!("{program}.fsh")),
            if valid && solid {
                "#version 120\nvarying vec3 sampleData; void main(){ gl_FragData[0]=vec4(sampleData/255.0,1.0); }\n"
            } else if valid {
                fragment
            } else {
                "#version 120\nvoid main(){ invalid shader; }"
            },
        )
        .unwrap();
    }
    // The outline above the entities reads both implicit edge inputs. Its green
    // channel comes from a pack constant, not the renderer's colour attribute.
    std::fs::write(
        shaders.join("gbuffers_line.vsh"),
        "#version 330 core\nout vec4 edge;\nconst float vaColor = 0.25;\n\
         void main() {\n\
         gl_Position = projectionMatrix * modelViewMatrix * vec4(vaPosition + vaNormal * 0.01, 1.0);\n\
         edge = vec4(vaNormal.x, vaColor, vaPosition.z / 5.0, 1.0);\n}\n",
    )
    .unwrap();
    std::fs::write(
        shaders.join("gbuffers_line.fsh"),
        "#version 330 core\nin vec4 edge; out vec4 c; void main() { c = edge; }\n",
    )
    .unwrap();
    std::fs::write(shaders.join("final.vsh"), vertex).unwrap();
    std::fs::write(shaders.join("final.fsh"), "#version 120\nvarying vec2 uv; uniform sampler2D colortex0; void main(){gl_FragColor=texture2D(colortex0,uv);}\n").unwrap();
    std::fs::write(
        shaders.join("shaders.properties"),
        "oldLighting=false\nshadow.enabled=false\n",
    )
    .unwrap();
    let pack = horizon_shaders::Pack::open(folder).unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    renderer.define_pack_macros(&mut macros);
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    let post = renderer
        .translate_pack(&pack, "", &properties, &macros)
        .unwrap();
    assert_eq!(post.notes.is_empty(), valid, "{:?}", post.notes);
    let (_, notes) = renderer
        .set_shader_pack(0, Some(post), &[-1, -1, 123, 32])
        .unwrap()
        .unwrap();
    assert!(
        !valid || notes.iter().all(|n| !n.contains("skipped")),
        "{notes:?}"
    );
}

fn read(path: &Path) -> Vec<u8> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut bytes).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    bytes.truncate(info.buffer_size());
    bytes
}

fn fixture(window: Arc<Window>, out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(out)?;
    install_observer();
    let white = [255; 16 * 16 * 4];
    let zero = [0; 4];
    let mut renderer = pollster::block_on(Renderer::new(
        window,
        true,
        &white,
        16,
        16,
        1,
        &[],
        &[],
        (&white, 16, 16),
        (&zero, 1, 1),
        (&zero, 1, 1),
        (&zero, 1),
        Arc::new(client::gfx::panorama::Faces::colour([0, 0, 0, 255])),
        None,
        None,
        GraphicsApi::Vulkan,
        false,
        (true, true),
        &client::graphics::Graphics::default(),
        Default::default(),
        Default::default(),
    ))?;
    renderer.resize(320, 180);
    assert!(
        renderer.skins_entities(),
        "fixture requires compute skinning"
    );
    let unmodified_tagged = renderer.skins_tagged();
    pack(&mut renderer, &out.join("valid-pack"), true);
    assert!(
        !renderer.skins_tagged(),
        "eye/tagged layers keep the CPU path with a pack"
    );

    let spans = [77, 88, 99]
        .into_iter()
        .enumerate()
        .map(|(i, id)| EntitySpan {
            start: i as u32 * 4,
            stage: horizon_shaders::render_stage("ENTITIES"),
            id,
            hidden: i == 2,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let mut skin = SkinFrame {
        reset: true,
        vertices: 12,
        spans: spans.clone(),
        parts: vec![SkinPart {
            matrix: glam::Mat4::IDENTITY.to_cols_array(),
            normal: glam::Mat3::IDENTITY.to_cols_array(),
        }],
        ..Default::default()
    };
    for (i, x) in [-1.8, 0.3, -0.7].into_iter().enumerate() {
        for (pos, uv) in [
            [x, -0.8, 5.],
            [x, 0.8, 5.],
            [x + 1.4, 0.8, 5.],
            [x + 1.4, -0.8, 5.],
        ]
        .into_iter()
        .zip([[0., 0.], [0., 1.], [1., 1.], [1., 0.]])
        {
            skin.new_model.push(SkinVertex {
                pos,
                uv,
                axis: 5,
                part: 0,
            });
        }
        skin.jobs.push(SkinJob {
            first: i as u32 * 4,
            dst: i as u32 * 4,
            count: 4,
            rect: [0., 0., 1., 1.],
            color: u32::MAX,
            light: 0xf0f0,
            overlay: if i == 0 { 1 } else { 5 },
            ..Default::default()
        });
    }
    let cpu = client::gfx::entity_skin::expand(&skin.new_model, &skin);
    let hud = HudBatch::scratch([320, 180]);
    let mut frame = fixture_frame(&hud);
    frame.title = false;
    frame.camera = glam::DVec3::ZERO;
    frame.eye = glam::DVec3::ZERO;
    frame.pitch = 0.;
    frame.outline.push([-2., 1.5, 5., 2., 1.5, 5.]);
    frame.entities = &cpu;
    frame.entity_spans = &spans;
    renderer.screenshot = Some(ScreenshotRequest {
        path: out.join("cpu.png"),
        size: None,
        scaled: false,
        background: false,
    });
    renderer.render(&frame)?;
    renderer
        .screenshot_result
        .take()
        .expect("CPU readback")?
        .save()?;
    let expected = read(&out.join("cpu.png"));
    let outline = expected
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] == [255, 64, 255])
        .count();
    assert!(outline > 100, "pack outline: got {outline} pixels");
    let matches = expected
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] == [77, 77, 0])
        .count();
    assert!(
        matches > 100,
        "original entity-ID/hurt output, got {matches} pixels"
    );
    let white = expected
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] == [88, 192, 0])
        .count();
    assert!(
        white > 100,
        "original entity-ID/white-flash output, got {white} pixels"
    );
    assert_eq!(
        expected
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] == 99)
            .count(),
        0,
        "hidden caster is not camera-visible"
    );
    assert!(
        renderer.skins_entities(),
        "compiled standard-pack stages must accept GPU posing"
    );
    frame.entities = &[];
    frame.entity_spans = &[];
    frame.skin = Some(&skin);
    renderer.screenshot = Some(ScreenshotRequest {
        path: out.join("gpu.png"),
        size: None,
        scaled: false,
        background: false,
    });
    renderer.render(&frame)?;
    renderer
        .screenshot_result
        .take()
        .expect("GPU readback")?
        .save()?;
    assert_eq!(
        read(&out.join("gpu.png")),
        expected,
        "CPU and GPU standard-pack pixels"
    );

    NEEDS_SPANS.store(true, Ordering::Relaxed);
    assert!(
        !renderer.skins_entities(),
        "native CPU-stream observer keeps its fallback"
    );
    frame.skin = None;
    frame.entities = &cpu;
    frame.entity_spans = &spans;
    renderer.render(&frame)?;
    assert_eq!(OBSERVED.load(Ordering::Relaxed), 1);
    NEEDS_SPANS.store(false, Ordering::Relaxed);
    assert!(renderer.skins_entities());
    // Terrain's mc_Entity uses a different table to entityId/blockEntityId. Put
    // the visible quad after a different section to exercise the draw's base vertex.
    let mut mesh = client::mesher::SectionMesh::default();
    for (pos, uv) in [[7., 7., 5.], [7., 9., 5.], [9., 9., 5.], [9., 7., 5.]]
        .into_iter()
        .zip([[0., 0.], [1., 0.], [1., 1.], [0., 1.]])
    {
        mesh.solid.push(client::mesher::TerrainVertex::new(
            pos,
            uv,
            0x8000,
            u32::MAX,
            0xf0f0,
        ));
    }
    mesh.solid_sources.push(Default::default());
    let before = renderer.uploaded_bytes;
    assert!(renderer.upload((-2, 4, 0), &mesh));
    // Source state 1, cell (8,8,5), model, valid, emitted light 11.
    mesh.solid_sources[0] = bytemuck::cast([1u32, 0x588 | (1 << 13) | (11 << 14)]);
    assert!(renderer.upload((0, 4, 0), &mesh));
    let uploaded = renderer.uploaded_bytes - before;
    let attributes = uploaded > 2 * std::mem::size_of_val(mesh.solid.as_slice()) as u64;
    eprintln!(
        "terrain: flat={}, vertex uploads={uploaded} bytes",
        renderer.flat_draws()
    );
    frame.entities = &[];
    frame.entity_spans = &[];
    frame.camera = glam::DVec3::new(8., 8., 0.);
    frame.eye = frame.camera;
    frame.distance = 32.;
    frame.detail_distance = 32.;
    renderer.screenshot = Some(ScreenshotRequest {
        path: out.join("terrain.png"),
        size: None,
        scaled: false,
        background: false,
    });
    renderer.render(&frame)?;
    renderer
        .screenshot_result
        .take()
        .expect("terrain readback")?
        .save()?;
    let terrain_pixels = read(&out.join("terrain.png"))
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] == [123, 65, 77])
        .count();
    assert!(
        terrain_pixels > 100,
        "terrain frame and block id: {terrain_pixels} matching pixels"
    );
    eprintln!("terrain frame and block id: {terrain_pixels} pixels [123, 65, 77]");
    // The failed programs don't consume terrain attributes. The section must be
    // remeshed if its source records were replaced by the previous pack's ids.
    renderer.take_dropped_sections();
    assert!(renderer.has_section((0, 4, 0)));
    pack(&mut renderer, &out.join("failed-pack"), false);
    assert_eq!(renderer.take_dropped_sections(), attributes);
    assert_eq!(renderer.has_section((0, 4, 0)), !attributes);
    eprintln!("terrain remesh after switching packs: {attributes}");
    assert!(
        !renderer.skins_entities(),
        "failed entity programs retain CPU posing"
    );
    renderer.drop_shader_packs();
    assert!(
        renderer.skins_entities(),
        "ordinary path returns when the pack is dropped"
    );
    assert_eq!(renderer.skins_tagged(), unmodified_tagged);
    std::fs::write(
        out.join("result.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "cpu_gpu_pixels_equal": true, "entity_id_hurt_pixels": matches, "hidden_subject_pixels": 0,
            "terrain_frame_and_block_id_pixels": terrain_pixels,
                "entity_id_white_flash_pixels": white,
                "pack_outline_pixels": outline,
                "graphics_adapter": client::crash::system_details("fixture").into_iter()
                    .find(|(name, _)| name == "Graphics Adapter").map(|(_, detail)| detail),
            "native_observer_frames": OBSERVED.load(Ordering::Relaxed), "player_game_started": false,
            "fixture_only_not_gameplay_or_fps_proof": true
        }))?,
    )?;
    Ok(())
}

struct App<'a>(&'a Path);
impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let window = Arc::new(
            event_loop
                .create_window(Window::default_attributes().with_visible(false))
                .unwrap(),
        );
        if let Err(error) = fixture(window, self.0) {
            eprintln!("fixture failed: {error}");
            std::process::exit(1);
        }
        event_loop.exit();
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}
fn run(out: &Path) {
    for key in [
        "HORIZON_HOME",
        "HORIZON_LAUNCHER_HOME",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
    ] {
        assert!(
            std::env::var_os(key).is_some(),
            "set throwaway {key} (AGENTS.md)"
        );
    }
    let mut builder = EventLoop::builder();
    #[cfg(all(test, target_os = "linux"))]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_any_thread(true);
    }
    #[cfg(all(test, target_os = "windows"))]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    builder.build().unwrap().run_app(&mut App(out)).unwrap();
}

#[cfg(not(test))]
pub(crate) fn main() {
    let output = std::env::args_os()
        .nth(1)
        .expect("output directory required");
    run(Path::new(&output));
}

#[cfg(test)]
pub(crate) fn run_daily() {
    const OUTPUT: &str = "HORIZON_GPU_ENTITY_FIXTURE_OUTPUT";
    if let Some(output) = std::env::var_os(OUTPUT) {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(descriptor);
        pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("standard_pack_gpu_entities refused: no Vulkan adapter");
        run(Path::new(&output));
        return;
    }

    // Keep render slots, the event loop and every writable home in a fresh process.
    let scratch = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "standard_pack_gpu_entities",
            "--ignored",
            "--nocapture",
        ])
        .current_dir(scratch.path())
        .env(OUTPUT, scratch.path().join("output"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .env("HORIZON_TELEMETRY_URL", "off");
    for name in [
        "HORIZON_HOME",
        "HORIZON_LAUNCHER_HOME",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "HORIZON_LAUNCHER_TRASH",
        "HORIZON_LAUNCHER_CLIPBOARD",
        "HORIZON_LAUNCHER_DESKTOP",
    ] {
        let home = scratch.path().join(name);
        std::fs::create_dir(&home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        command.env(name, home);
    }
    assert!(
        command.status().unwrap().success(),
        "GPU entity fixture failed"
    );
}

fn fixture_frame(hud: &HudBatch) -> Frame<'_> {
    Frame {
        weather: &[],
        weather_time: client::weather::Time::new(0, 0.0),
        camera: glam::DVec3::new(0.5, 100.0, 0.5),
        yaw: 0.0,
        pitch: 10.0,
        fov_degrees: 85.0,
        eye: glam::DVec3::new(0.5, 100.0, 0.5),
        eye_rotation: [0.0, 10.0],
        first_person: true,
        bob: glam::Mat4::IDENTITY,
        spin: glam::Mat4::IDENTITY,
        sky: client::environment::Sky::default(),
        celestial_visibility: Default::default(),
        shadow_scene_revision: (0, 0),
        shadow_cache: false,
        distance: 12.0,
        detail_distance: 12.0,
        world_warp: None,
        depth_far: 1000.0,
        underwater: false,
        water_plane: None,
        cave_culling: false,
        title: true,
        gui_only: false,
        sky_blocked: false,
        skybox: false,
        end_sky: false,
        end_sky_sprite: None,
        boss_world_fog: false,
        environment_fog: None,
        water_fog: [0.0; 3],
        fog: None,
        dark_disc: false,
        outline: Vec::new(),
        outline_after_terrain: false,
        outline_high_contrast: false,
        look: Default::default(),
        debug_lines: &[],
        debug_lines_on_top: &[],
        debug_crosshair: &[],
        hud,
        glint_alpha: 0.75,
        glint_ticks: 0.0,
        nether_lighting: false,
        entities: &[],
        static_block_entities: &[],
        visible_static_block_entity_sections: &[],
        static_block_entity_stats: Default::default(),
        entity_motion: &[],
        entity_motion_posed: &[],
        entity_spans: &[],
        skin: None,
        glowing: &[],
        dynamic_lights: &[],
        colored_lights: &[],
        emissive_layers: &[],
        clouds: None,
        lightning: Default::default(),
        additive: &[],
        see_through: &[],
        world_primitives: Default::default(),
        shadow_only: &[],
        celestial: &[],
        stars: None,
        hand: &[],
        hand_items: &[],
        hand_fov_degrees: 70.0,
        screen: &[],
        pack: Default::default(),
        border: None,
        game_time: 0.0,
        shader_game_time: 0.0,
        end_portal_sprites: [[0.0; 4]; 2],
        crumbling_sprite: [0.0; 4],
        ticks: 0,
        darkness: (0.0, 0.0),
        night_vision: 0.0,
        block_flicker: 0.0,
        boss_darken: 0.0,
        chunk_fade: 0.0,
        post_effects: client::post_chain::Request::none(),
        menu_blur: None,
    }
}
