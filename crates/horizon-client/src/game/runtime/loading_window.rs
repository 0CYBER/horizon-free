//! The window's first renderer and frames: the renderer built from the prepared textures, the
//! boot screen's frame, and `start_game`, which turns the loaded resources into a `Game`.
use super::*;

/// CPU mip chains for the block sprites and world border.
pub(super) fn prepare_renderer_textures(
    pack: &PackResources,
) -> horizon_client::gfx::PreparedTextures {
    let assets = &pack.render;
    horizon_client::gfx::PreparedTextures::new(
        &assets.pixels.get(),
        assets.sprite_size,
        assets.texture_layers,
        &assets.sprite_mips,
        (&pack.forcefield.2, pack.forcefield.0),
    )
    .with_pbr(
        &assets.pbr_normals,
        &assets.pbr_specular,
        assets.pbr_size,
        assets.texture_layers,
    )
}

/// Upload pack textures and create the renderer on the window's device.
pub(super) fn build_renderer<'a>(
    window: impl Into<horizon_client::gfx::RendererWindow<'a>>,
    offscreen: bool,
    pack: &PackResources,
    gui: &UiResources,
    previous: Option<&Renderer>,
    prepared: Option<horizon_client::gfx::PreparedTextures>,
    api: horizon_client::graphics::GraphicsApi,
    vsync: bool,
    // HDR picks the frame, with what the window's display reported to the
    // renderer before (`display`, `Renderer::new`).
    settings: &horizon_client::graphics::Graphics,
    shader_pack: shader_packs::PickedPack,
    display: horizon_client::gfx::DisplayReading,
    filtering: (i32, i32),
) -> Result<Renderer> {
    let assets = &pack.render;
    let atlas = &gui.atlas;
    // The new renderer's atlas texture starts from `HudAtlas.pixels`, which
    // holds the textures but never a glyph rasterized at run time. The font's
    // cache still answers with the rects it drew into the previous renderer's
    // texture, so forget them: the glyphs that are drawn again are placed into
    // this texture (as `ui_theme` does when its atlas changes). Without this,
    // Chinese and Japanese menu labels go blank when the loading screen hands
    // over to the game.
    atlas.font.reset_cache();
    // Made here when the worker did not: the renderer's own fallback has no LabPBR maps.
    let prepared = prepared.unwrap_or_else(|| prepare_renderer_textures(pack));
    let atlas_pixels = if prepared.has_atlas() {
        std::borrow::Cow::Borrowed(&[][..])
    } else {
        atlas.pixels()
    };
    let make = || -> Result<_> {
        let mut renderer = pollster::block_on(Renderer::new(
            window,
            offscreen,
            &assets.pixels.get(),
            assets.sprite_size,
            assets.sprite_minimum_size,
            assets.texture_layers,
            &assets.sprite_mips,
            &assets.animations,
            (&atlas_pixels, atlas.width, atlas.height),
            (&atlas.glint.0, atlas.glint.1, atlas.glint.2),
            (
                &atlas.glint_armor.0,
                atlas.glint_armor.1,
                atlas.glint_armor.2,
            ),
            (&pack.forcefield.2, pack.forcefield.0),
            gui.panorama.clone(),
            Some(prepared),
            previous,
            api,
            (shader_pack.draws_flat, shader_pack.starts_wide),
            settings,
            shader_pack.frame(),
            display,
        ))?;
        let (prepared_vertices, prepared_ranges) =
            native_block_entity_draw::StandaloneGeometry::new(pack, gui).prepared_upload();
        renderer.install_prepared_models(
            pack.render.generation,
            &prepared_vertices,
            prepared_ranges,
        )?;
        // The loading renderer may have been built before the saved graphics settings were
        // adopted. Configure the world swapchain before its first gameplay frame instead of
        // waiting for `Game::apply_settings` after the handoff.
        renderer.set_present_mode(vsync, settings.present_mode);
        renderer.hud.install_atlas(&renderer.device, atlas);
        pack.item_renderer
            .prepare_glint_atlas(renderer.device.limits().max_texture_dimension_2d, filtering)?;
        renderer.set_lines_shader(atlas.lines_shader.as_deref());
        renderer.set_world_text_shaders(&atlas.text_shaders);
        renderer.set_sky_shaders(
            atlas.sky_shader.as_deref(),
            atlas.stars_shader.as_deref(),
            atlas.sunrise_shader.as_deref(),
        );
        renderer.set_water_shader(atlas.water_shader.as_deref(), atlas);
        renderer.set_weather_streaks(atlas);
        renderer.set_lightmap_shader(atlas.lightmap_shader.as_deref());
        renderer.set_light_palettes(assets.lightmaps.clone());
        renderer.set_custom_sky(&*pack.custom_sky);
        renderer.set_shared_material_maps(&atlas.material_maps);
        let cit_glints = pack.item_renderer.cit.as_ref().map(|c| &c.glint_textures);
        renderer
            .hud
            .set_cit_glints(&renderer.device, &renderer.queue, cit_glints);
        // Textured pipelines' sprites are looked up in the atlas the renderer was built with.
        let pipelines = renderer.build_mod_pipelines(&pack.render.mod_pipelines, &|name| {
            let r = atlas.sprites.get(name)?;
            Some([r.u0, r.v0, r.u1, r.v1])
        })?;
        let model_lights = horizon_client::item_render::gui::items_flat_lights();
        let block_lights = horizon_client::item_render::gui::items_3d_lights();
        let sprites = pack.item_renderer.prepare_core_gui(atlas, |sheets| {
            renderer.set_core_model_shaders(
                atlas,
                sheets,
                [
                    [model_lights.0, model_lights.1],
                    [block_lights.0, block_lights.1],
                ],
            )
        });
        #[cfg(test)]
        super::shader_pack_looks_tests::last_upload(&renderer.device);
        Ok((renderer, pipelines, sprites))
    };
    let (renderer, pipelines, sprites) = match previous {
        Some(drawing) => drawing.replacement(make)?,
        None => make()?,
    };
    // The old renderer shares both with us and keeps drawing if the device refused any upload.
    pipelines.publish();
    pack.item_renderer.install_core_gui(sprites);
    Ok(renderer)
}

/// The loading screen's renderer: one atlas (the boot screen's until the
/// pack's GUI atlas is ready) over one opaque white block-sprite layer, an
/// empty border texture and the title panorama once the menu bundle is ready.
pub(super) fn loading_renderer(
    window: horizon_client::gfx::RendererWindow<'_>,
    offscreen: bool,
    atlas: Option<&horizon_client::hud::HudAtlas>,
    panorama: Option<&Arc<horizon_client::gfx::panorama::Faces>>,
    previous: Option<&Renderer>,
    api: horizon_client::graphics::GraphicsApi,
    rays: bool, // The startup pick declares `[ray_tracing]`: the world renderer keeps this device.
    ray_tracing: horizon_client::graphics::RayTracingMode,
) -> Result<Renderer> {
    static FORCEFIELD: [u8; 4] = [0; 4];
    static EMPTY_HUD: [u8; 4] = [0, 0, 0, 255];
    static EMPTY_GLINT: [u8; 4] = [0; 4];
    let panorama = panorama
        .cloned()
        .unwrap_or_else(|| Arc::new(horizon_client::gfx::panorama::Faces::colour([0; 4])));
    // `pixels()`: the loading screen keeps them compressed once its renderer has them.
    let (pixels, width, height) = atlas.map_or((EMPTY_HUD.as_slice().into(), 1, 1), |a| {
        (a.pixels(), a.width, a.height)
    });
    let (glint_pixels, glint_width, glint_height) = atlas
        .map_or((EMPTY_GLINT.as_slice(), 1, 1), |a| {
            (a.glint.0.as_slice(), a.glint.1, a.glint.2)
        });
    // A glyph rasterized into an earlier texture is not in these pixels; the
    // new texture gets it again when the character is drawn (see
    // `build_renderer`).
    if let Some(atlas) = atlas {
        atlas.font.reset_cache();
    }
    let mut renderer = pollster::block_on(Renderer::new(
        window,
        offscreen,
        &[255, 255, 255, 255],
        1,
        1,
        1,
        &[],
        &[],
        (&pixels, width, height),
        (glint_pixels, glint_width, glint_height),
        (glint_pixels, glint_width, glint_height),
        (&FORCEFIELD[..], 1),
        panorama,
        None,
        previous,
        api,
        (false, false),
        // An 8-bit frame, which HDR output takes as well: HDR off until the settings apply.
        &horizon_client::graphics::Graphics {
            ray_tracing,
            ..Default::default()
        },
        horizon_client::gfx::FrameRequest::new().with_ray_tracing(rays),
        previous.map(|r| r.display_reading()).unwrap_or_default(),
    ))?;
    if let Some(atlas) = atlas {
        renderer.hud.install_atlas(&renderer.device, atlas);
    }
    Ok(renderer)
}

pub(super) fn loading_frame(hud: &HudBatch) -> Frame<'_> {
    Frame {
        weather: &[],
        weather_time: horizon_client::weather::Time::new(0, 0.0),
        camera: glam::DVec3::new(0.5, 100.0, 0.5),
        yaw: 0.0,
        pitch: 10.0,
        fov_degrees: 85.0,
        eye: glam::DVec3::new(0.5, 100.0, 0.5),
        eye_rotation: [0.0, 10.0],
        first_person: true,
        bob: glam::Mat4::IDENTITY,
        spin: glam::Mat4::IDENTITY,
        sky: horizon_client::environment::Sky::default(),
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
        still_skulls: None,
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
        post_effects: horizon_client::post_chain::Request::none(),
        menu_blur: None,
    }
}

/// The post-load setup once the resources are ready: `Game::new` and the
/// options, packs, mods, control socket, benchmark and world selection the
/// old `run` did after loading. `None` means a harness or dedicated run
/// finished here instead.
pub(super) fn start_game<'a>(
    res: &'a Arc<Resources>,
    pack: PackResources,
    gui: UiResources,
    options: Options,
    pack_error: Option<String>,
    audio: Audio,
    vanilla_root: PathBuf,
    started: Instant,
    rest_loader: Option<WorldRestLoader>,
    settings: Option<Settings>,
    prepared: Option<GameCpuResources>,
    client_applies: Vec<client_reload::PreparedClientReload>,
    entity_models: Option<Arc<horizon_client::mobs::EntityModelDocument>>,
) -> Result<Option<Game<'a>>> {
    let handoff = prepared.is_some();
    let mut settings = match settings {
        Some(settings) => settings,
        None => Settings::load(&Game::options_path()),
    };
    settings.leaf_culling_support = Some(pack.leaf_culling.clone());
    if let Some(d) = options.distance_override {
        settings.render_distance = d;
    }
    // A synchronous launch has no handoff worker: build its CPU resources
    // here, from the same entity-model document the rest worker read.
    let prepared = match prepared {
        Some(prepared) => Some(prepared),
        None => Some(GameCpuResources::load_for_side(
            &horizon_assets::resource_source::ResourceRoot::new(
                options.resources.clone(),
                packs::cache_dir(),
                pack.source.clone(),
            ),
            entity_models.as_deref(),
            options.execution_role.is_logical_server(),
        )?),
    };
    let mut game = Game::new(res, pack, gui, options, settings, audio, prepared)?;
    // `new DebugRenderer()` refreshes its list.
    game.refresh_debug_renderers();
    game.rest_loader = rest_loader;
    game.ui.vanilla_root = vanilla_root;
    if pack_error.is_some() {
        // Minecraft.clearResourcePacksOnError: the selection is cleared and
        // saved, so the next launch starts without the packs.
        game.settings.set_resource_packs(Vec::new());
        game.settings.save(&Game::options_path());
    }
    if game.options.benchmark.is_some() {
        // The same conditions on every machine: no VSync, no frame cap, no
        // pause or idle limit without focus. In memory only, never saved.
        game.settings.vsync = false;
        game.settings.max_fps = 260;
        game.settings.inactivity_fps_limit = "minimized".into();
        game.options.no_pause = true;
    }
    game.apply_settings();
    // Benchmarks measure the game alone.
    if game.options.benchmark.is_none() {
        game.start_mods();
        if game.options.execution_role.is_client() {
            game.configure_chat_history();
        }
    }
    // The initial load's client reload listeners, registered and staged by
    // the loader thread, publish now that the game owns the assets.
    client_reload::apply_client_reload(&game.mod_phase, client_applies);
    game.refresh_loop_context()?;
    // After the mods: their templates are among the ids it lists.
    game.preload_registries();
    game.start_agent_control()?;
    if let Some(scenario) = game.options.benchmark.clone() {
        let control = game
            .control
            .get_or_insert_with(horizon_client::control::Server::local);
        horizon_client::benchmark::start(
            control.sender(),
            horizon_client::benchmark::Setup {
                scenario,
                // The report's startup times count from the process's start, not
                // from `run`: what `entry` does before it belongs to the start too.
                started: horizon_client::spans::startup::origin().unwrap_or(started),
                app: horizon_bench::App {
                    name: "horizon-client".into(),
                    version: horizon_client::crash::version(),
                    commit: option_env!("HORIZON_COMMIT").map(str::to_owned),
                    mods: Vec::new(),
                },
                simulation_distance: game.settings.simulation_distance as u32,
                vsync: false,
                fps_cap: None,
                offscreen: game.options.offscreen,
                game_dir: std::env::current_dir()?,
                set: game.options.benchmark_set.clone(),
                profile: game.options.benchmark_profile,
            },
        );
    }
    if let Some(directory) = std::env::var_os("HORIZON_BOAT_RIDER_FIXTURE") {
        game.run_boat_rider_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(directory) = std::env::var_os("HORIZON_DISPLAY_MOTION_FIXTURE") {
        game.run_display_motion_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(directory) = std::env::var_os("HORIZON_MANNEQUIN_TURN_FIXTURE") {
        game.run_mannequin_turn_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(directory) = std::env::var_os("HORIZON_BOAT_AUTHORITY_FIXTURE") {
        game.run_boat_authority_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(directory) = std::env::var_os("HORIZON_ENTITY_GLOWING_TAG_FIXTURE") {
        game.run_glowing_tag_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(directory) = std::env::var_os("HORIZON_TEXT_DISPLAY_ORDER_FIXTURE") {
        game.run_text_display_order_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Ok(spec) = std::env::var("HORIZON_SCREEN_BUILD_FIXTURE") {
        game.screen_build_fixture(&spec)?;
        return Ok(None);
    }
    if let Ok(spec) = std::env::var("HORIZON_DISPENSE_FIXTURE") {
        game.run_component_harness(integrated::ComponentHarness::Dispenser(spec))?;
        return Ok(None);
    }
    if let Ok(spec) = std::env::var("HORIZON_SCULK_FIXTURE") {
        game.run_component_harness(integrated::ComponentHarness::Sculk(spec))?;
        return Ok(None);
    }
    if let Ok(output) = std::env::var("HORIZON_HOT_PATHS") {
        game.run_component_harness(integrated::ComponentHarness::HotPaths(output))?;
        return Ok(None);
    }
    if game.options.execution_role == execution_role::ExecutionRole::DedicatedServer {
        let result = game.run_dedicated();
        game.native_game_shutting_down();
        horizon_client::spans::startup::mark("stop.server_done");
        // Everything is saved and only the exit is left: dropping the game still runs
        // every destructor, but freeing its gigabytes first is wasted time. A failed
        // stop keeps the ordinary teardown.
        #[cfg(target_os = "linux")]
        if result.is_ok() {
            horizon_threads::heap_sample::stop_freeing();
        }
        result?;
        return Ok(None);
    }
    // The atlases the initial load stitched, the models it baked, then FMLClientSetupEvent: once
    // per process, here in `run`, after the initial load applied.
    // A dedicated server has no client and returned above; a splitscreen guest's `run` is
    // another local player of the same process.
    game.publish_initial_client_models()?;
    // Finish Setup -> Config -> World before any screen, connection, input or tick hooks.
    game.native_configs_client_start();
    game.refresh_creative_catalog();
    // After the World phase: the Host bridge refuses add_particle during Setup, as for a mod.
    if let Some(directory) = std::env::var_os("HORIZON_NATIVE_CLIENT_PARTICLES_FIXTURE") {
        game.run_native_client_particles_fixture(std::path::Path::new(&directory))?;
        return Ok(None);
    }
    if let Some(error) = pack_error {
        game.open_options_at(true, horizon_client::options_ui::Page::Packs);
        game.ui.options.resource_error = Some(error);
    } else if !game.mods.content_refused.lock().unwrap().is_empty()
        && horizon_client::options_ui::HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed)
    {
        // A content mod was refused at load: the Mods page says which and why, as a pack's
        // failure opens the Packs page.
        game.open_options_at(true, horizon_client::options_ui::Page::Mods);
    }
    if game.options.agent_session.is_some() {
        game.check_session_packages()?;
    }
    match game.options.world.clone() {
        _ if game.options.server.is_some() => {
            let (address, name) = (
                game.options.server.clone().unwrap_or_default(),
                game.options.player_name(),
            );
            game.connect_quick_play(&address, &name)?;
            if let Some(report) = std::env::var_os("HORIZON_NET_REPORT") {
                game.run_net_harness(report.as_ref())?;
                return Ok(None);
            }
        }
        Some(folder) => {
            let (seed, creative) = (game.options.seed, game.options.creative);
            if std::env::var_os("HORIZON_COMMAND_SCRIPT").is_some() {
                // The command oracle gives its stand-in player temporary DRAGON tickets
                // for only a 5x5 area. Keep the native harness at that same radius: the
                // player's normal simulation distance would tick unrelated generated
                // chunks and let their scheduled ticks consume the level random.
                if let Some(distance) = std::env::var_os("HORIZON_COMMAND_SIMULATION_DISTANCE")
                    .and_then(|value| value.to_str()?.parse().ok())
                {
                    game.settings.simulation_distance = distance;
                    game.command_harness_scheduled_tick_range = true;
                }
                // Headless, but with the same server and memory connection as play.
                game.open_integrated(&folder, None, seed, creative, None)?;
            } else {
                // Start after the window is handed over, so --world uses the
                // same responsive initialization path as the title screen.
                let title = game
                    .new_title(std::env::current_dir()?.join("saves"))
                    .with_user(|| game.options.player_name());
                game.show_title(title);
                game.pending_entry = Some(PendingWorldEntry::Local {
                    folder,
                    name: None,
                    seed,
                    creative,
                    create: None,
                    existing_only: false,
                });
            }
        }
        None if handoff => {}
        None => {
            let mut title = game
                .new_title(std::env::current_dir()?.join("saves"))
                .with_user(|| game.options.player_name());
            title.last_server = game.settings.file.string("lastServer");
            title.skip_multiplayer_warning = game.settings.file.bool("skipMultiplayerWarning");
            // Gui.addInitialScreens: the accessibility onboarding comes first.
            if game.settings.file.bool("onboardAccessibility") {
                title.start_onboarding();
            } else if game.options.quick_play_failed {
                title.mode = horizon_client::title::Mode::Multiplayer(
                    horizon_client::multiplayer::Screen::quick_play_failed(),
                );
            }
            game.show_title(title);
        }
    }
    if std::env::var_os("HORIZON_COMMAND_SCRIPT").is_some()
        && std::env::var_os("HORIZON_COMMAND_OUTPUT").is_some()
    {
        game.wait_command_harness()?;
        return Ok(None);
    }
    Ok(Some(game))
}
