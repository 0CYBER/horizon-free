//! `Game` construction, startup entry (`run_with`), presence status, and launch flags.

use super::*;

/// clouds.png as filled cells (`CloudRenderer.prepare`: alpha 10 or more).
pub(super) fn load_clouds(
    root: &horizon_assets::resource_source::ResourceSource,
) -> (u32, u32, Vec<bool>) {
    root.read("assets/minecraft/textures/environment/clouds.png")
        .map_err(Into::into)
        .and_then(|bytes| horizon_client::hud::decode_bytes(&bytes))
        .map(|(w, h, px)| {
            (
                w,
                h,
                px.as_chunks::<4>().0.iter().map(|p| p[3] >= 10).collect(),
            )
        })
        .unwrap_or((1, 1, vec![false]))
}
/// misc/forcefield.png for the world border wall (square, power of two, capped before decode and
/// mip-chain generation).
pub(super) fn load_forcefield(
    root: &horizon_assets::resource_source::ResourceSource,
) -> (u32, u32, Vec<u8>) {
    const MAX_FORCEFIELD_SIDE: u32 = 4096;
    let allowed = |w: u32, h: u32| w == h && w.is_power_of_two() && w <= MAX_FORCEFIELD_SIDE;
    root.read("assets/minecraft/textures/misc/forcefield.png")
        .ok()
        .filter(|bytes| {
            horizon_client::hud::png_bytes_size(bytes).is_some_and(|(w, h)| allowed(w, h))
        })
        .and_then(|bytes| horizon_client::hud::decode_bytes(&bytes).ok())
        .filter(|(w, h, _)| allowed(*w, *h))
        .unwrap_or((1, 1, vec![0; 4]))
}

impl<'a> Game<'a> {
    /// A game with no world open, over the loaded resources: the window's,
    /// or an integrated server's on its own thread.
    pub(super) fn new(
        res: &'a Arc<Resources>,
        pack: PackResources,
        gui: UiResources,
        options: Options,
        settings: Settings,
        audio: Audio,
        prepared: Option<GameCpuResources>,
    ) -> Result<Self> {
        let phase = match Self::mod_phase_for_construction() {
            mod_api::__private::ModPhase::Packages if cfg!(test) => {
                mod_api::__private::ModPhase::World
            }
            mod_api::__private::ModPhase::Packages => mod_api::__private::ModPhase::Setup,
            phase => phase,
        };
        let mod_phase = mod_api::__private::PhaseOwner::new(phase);
        // A scoped hook on this thread asks this game's parts. A splitscreen player's thread
        // is P1's, marked already and holding the parts P1 reads.
        if !options.split_guest {
            mod_api::__private::mark_game_thread();
        }
        let standalone_geometry = native_block_entity_draw::StandaloneGeometry::new(&pack, &gui);
        let loop_side = options.execution_role.loop_side();
        let root = options.resources.clone();
        let mod_sources = options.mods.clone();
        let registry = &pack.assets.registry.clone();
        // Until a world is opened the streamer is idle.
        let mut streaming = Streaming::new(
            Arc::new(TestTerrain::new(registry, res.biomes())?),
            pack.context.clone(),
            1,
        );
        streaming.paused = true;
        let level = Level::default();
        let save = Arc::new(SaveDir::new(
            std::env::current_dir()?
                .join("saves")
                .join(".horizon-title"),
            horizon_client::save::LevelShape::OVERWORLD,
        ));
        let prepared = prepared.map(Ok).unwrap_or_else(|| {
            GameCpuResources::load_for_game(
                &horizon_assets::resource_source::ResourceRoot::new(
                    root.clone(),
                    packs::cache_dir(),
                    pack.source.clone(),
                ),
                None,
                if options.execution_role.is_logical_server() {
                    resource_loader::CatalogLoad::DeferredServer
                } else {
                    resource_loader::CatalogLoad::Client
                },
            )
        })?;
        let world = Game::world_for_mods(res.facts().air, 0);
        let tutorial = tutorial::Tutorial::new(tutorial::Step::from_option(
            settings.file.int("tutorialStep"),
        ));
        let creative = options.creative;
        let inventory = vec![None; 36];
        let now = Instant::now();
        let (look, role) = (options.look, options.execution_role);
        let isolated_desktop = options.agent_session.is_some();
        let slow_frame_ms = options
            .spikes
            .unwrap_or(horizon_client::client_perf::SLOW_FRAME_MS);
        let particles = horizon_client::particles::ParticleEngine::new(
            &pack.source,
            &gui.atlas.sprites,
            &gui.atlas.translucent,
        );
        let resource_source = pack.source.clone();
        let mut game = Game {
            exploits: Default::default(),
            structure_spawns: horizon_client::mobs::spawn_selection::StructureSpawns::load(
                &options.resources,
            ),
            world_biomes: None,
            world_biomes_base: None,
            res: res.clone(),
            rest_loader: None,
            pending_entry: None,
            debug_density: RefCell::default(),
            pending_pack_reload: false,
            frame_attempted: render_settings::FrameAttempt::default(),
            pack_folder: None,
            pack_reload: None,
            reload_overlay_hidden: false,
            reload_overlay_v2_policy: None,
            reload_overlay_draw: None,
            loading_overlay_preview: Cell::new(None),
            loading_overlay_preview_finished: Cell::new(None),
            loading_overlay_preview_policy: Cell::new(None),
            loading_overlay_preview_input: LoadingOverlayPreviewInput::default(),
            server_packs: Default::default(),
            insecure_chat: Default::default(),
            link_prompt: None,
            session_joins: Default::default(),
            pending_mod_link: std::cell::RefCell::new(None),
            command_prompt: None,
            code_of_conduct: None,
            dialogs: Default::default(),
            integrated_starting: None,
            world_refused: None,
            world_renderer_ready: false,
            collision: res.collision(),
            motion: res.motion(),
            health_resources: res.motion().health.clone(),
            damage_tag_generation: 1,
            data_map_registries: Vec::new(),
            pack,
            gui,
            instance_groups: Default::default(),
            prepared_world_texts: Default::default(),
            standalone_geometry,
            fog: Default::default(),
            screen_fx: Default::default(),
            item_activation: Default::default(),
            weather_parameters: Default::default(),
            panorama_rotation: Default::default(),
            world,
            streaming,
            lod: None,
            ending_lod: Default::default(),
            lod_request: None,
            lod_source_attempted: false,
            lod_cache_invalidated: false,
            lod_cache_validated: false,
            lod_first_load: false,
            far_beacons: HashMap::new(),
            lod_observe: Default::default(),
            lod_level: None,
            lod_covered_at: None,
            view_arrival: Default::default(),
            view_arriving: false,
            release_when_settled: false,
            release_last_unload: None,
            release_after_join: None,
            trimmed_at: Instant::now(),
            applied_far_distance: 0,
            options,
            command_harness_scheduled_tick_range: false,
            player: None,
            spawn: None,
            clock: FixedStep::default(),
            previous_position: Vec3::ZERO,
            rope_rot_old: (0.0, 10.0),
            eye: 1.62,
            previous_eye: 1.62,
            yaw: look.map_or(level.rotation[0], |l| l.0),
            pitch: look.map_or(level.rotation[1], |l| l.1),
            inventory,
            selected: 0,
            carried: None,
            craft_grid: vec![None; 9],
            parked_inventory_grid: Default::default(),
            craft_size: 2,
            craft_table: None,
            inv_drag: None,
            bundle_mouse: Default::default(),
            inv_clicks: Default::default(),
            last_inv_click: None,
            inv_double_click: false,
            last_quick_moved: None,
            mod_quick_move_declined: None,
            container: None,
            open_container_slots: None,
            station: None,
            hovered_tooltip: None,
            potions: Default::default(),
            scratch_slot: None,
            mining: None,
            destroying: HashMap::new(),
            destroy_delay: 0,
            use_delay: 0,
            creative,
            mode: if creative {
                horizon_client::command::args::GameMode::Creative
            } else {
                horizon_client::command::args::GameMode::Survival
            },
            keys: Default::default(),
            physical_keys: HashSet::new(),
            rejected_keys: HashSet::new(),
            physical_buttons: HashSet::new(),
            raw_physical_buttons: HashSet::new(),
            agent_mouse_holds: [false; 2],
            drag_button: None,
            right_click_emulation: Default::default(),
            left: false,
            right: false,
            legacy_block_suppressed: None,
            cursor: GuiPointer::default(),
            cursor_icon: horizon_client::widgets::Cursor::Arrow,
            hidden_cursor: None,
            captured: false,
            capture_mode: None,
            regrab_on_refocus: false,
            mouse_grab_hook_active: false,
            keyboard_mouse: true,
            split_window: false,
            view_at: [0, 0],
            split_hud: Default::default(),
            split_auth: None,
            focused: true,
            unclaimed_window: false,
            unclaimed_modifiers: None,
            focus_after_run: None,
            ime_allowed: false,
            ime_area: None,
            focus_lost: None,
            modifiers: winit::keyboard::ModifiersState::empty(),
            fullscreen: horizon_client::window::FullscreenState::new(false),
            video_modes: Default::default(),
            mouse: MouseLook::default(),
            agent_pointer: false,
            smooth_camera: false,
            toggles: Default::default(),
            was_playing: false,
            pause: false,
            debug: false,
            gpu_passes: false,
            gpu_pass_detail: false,
            screen: Screen::Playing,
            screen_state: screen_build::ScreenState::default(),
            window: None,
            resize_state: None,
            renderer: None,
            last_device_recovery: None,
            retried_device_api: None,
            safe_start_proof: settings.device_loss_proof.clone(),
            entity_vertices: Vec::new(),
            entity_draw: Default::default(),
            dynamic_lights: Vec::new(),
            luminance: Default::default(),
            see_through_vertices: Vec::new(),
            shadow_only_vertices: Default::default(),
            entity_spans: Default::default(),
            entity_motion: Default::default(),
            entity_motion_posed: Default::default(),
            skin_models: Default::default(),
            skin_frame: Default::default(),
            distant_entities: Default::default(),
            stand_draws: Default::default(),
            glowing_vertices: Default::default(),
            hand_shading: Default::default(),
            mod_sounds: Default::default(),
            mod_clear_particles: Default::default(),
            pack_ids: None,
            health_hud: hud_layout::HealthHud::default(),
            hud_batch: HudBatch::scratch([1, 1]),
            hud_throttle: Default::default(),
            hotbar_items: Default::default(),
            hud_draws: Vec::new(),
            hud_glyph_scratch: HudGlyphScratch::new(),
            item_decoration_scratch: RefCell::default(),
            started: now,
            spectator_gui: Default::default(),
            previous: now,
            last_presented: horizon_client::perf_overlay::PresentedClock::new(now),
            last_input: now,
            pad: Default::default(),
            touch_play: Default::default(),
            touch_menu: Default::default(),
            input_source: if isolated_desktop {
                None
            } else {
                play_input::input_source(role)
            },
            frames: 0,
            framerate_limit_answer: None,
            glint_frame: Default::default(),
            kept_block_entities: Default::default(),
            live_scenes: Default::default(),
            scene_world_cache: Default::default(),
            text_patches: Default::default(),
            prepared_model_draws: Default::default(),
            block_instances: Default::default(),
            particle_quads: Default::default(),
            // Only a client draws a view. Region games never submit world geometry.
            world_geometry: (!role.is_logical_server()).then(Default::default),
            debug_renderers: Vec::new(),
            debug_renderers_version: None,
            debug_hitboxes: Vec::new(),
            gizmo_scratch: Default::default(),
            hud_layer_next: None,
            hud_pass: Default::default(),
            hud_layers_drawn: Default::default(),
            mod_view_distances: Default::default(),
            mod_block_draws: Default::default(),
            item_level_cache: Default::default(),
            world_frames: 0,
            shader_overlay_frame: false,
            shader_reload_overlay: None,
            shader_toggle_pending: false,
            fps: 0.0,
            fps_frames: 0,
            fps_at: now,
            ticks: 0,
            texture_ticks: 0,
            error: None,
            message: None,
            save,
            pending_provenance_saves: Vec::new(),
            level,
            player_autosaves: Default::default(),
            pending_autosave_notification: false,
            world_writes: Default::default(),
            session_lock: None,
            world_adopted: false,
            audio,
            loop_context: Arc::new(res.core.item_data.context().loop_context(loop_side, [])),
            setting_overrides: Default::default(),
            damage_hooks: native_hooks::DAMAGE_HOOKS,
            music: {
                // The manager starts with the saved option (MusicManager's constructor).
                let mut music = horizon_client::music::MusicManager::default();
                music.frequency = horizon_client::music::MusicFrequency::parse(
                    &settings.file.name("musicFrequency"),
                );
                music
            },
            music_layers: Default::default(),
            // ToastManager.initializeMusicToast: Pause and Pause and Toast make the toast.
            now_playing: (settings.file.int("musicToast").clamp(0, 2) != 0).then(Default::default),
            music_toast_state: settings.file.int("musicToast").clamp(0, 2) as u8,
            music_notes: Default::default(),
            ambience: Default::default(),
            sound_paused: false,
            mod_sounds_paused: false,
            cart_sounds: HashSet::new(),
            riding_cart_sounds: None,
            riding_sound: None,
            was_fall_flying: false,
            bee_sounds: HashMap::new(),
            guardian_sounds: HashSet::new(),
            guardian_look_scratch: Vec::new(),
            item_cells_scratch: Default::default(),
            dropped: Default::default(),
            next_entity: 0,
            regions: Default::default(),
            ticked_entities_through: u32::MAX,
            particles,
            pickups: Default::default(),
            sign_edit: None,
            book: None,
            book_last_click: None,
            lectern_pulses: Vec::new(),
            loading_progress: 0.0,
            creation_job: None,
            loading_progress_at: None,
            moving_pistons_stale: false,
            spawn_origin: None,
            spawn_hook_fired: false,
            spawn_hook_cancelled: false,
            world_spawn_pending: false,
            spawn_spiral: Default::default(),
            spawn_beside_failure: None,
            player_spawn: None,
            pending_spawns: Vec::new(),
            spawn_wait: Vec::new(),
            mobs: Default::default(),
            stand_states: Default::default(),
            mob_index: Default::default(),
            creatures: Default::default(),
            arrow_columns: Default::default(),
            sculk: Default::default(),
            raiding: Default::default(),
            attack_ticks: 100,
            attack_item: None,
            attack_item_broken: false,
            last_hurt_by_player: HashMap::new(),
            lead_killers: HashMap::new(),
            love_cause: HashMap::new(),
            died: Default::default(),
            be_anims: {
                let mut anims = horizon_client::block_entity_anim::BlockEntityAnims::default();
                anims.classify(registry);
                anims
            },
            using: None,
            use_duration: 0,
            use_start: Default::default(),
            crossbow_sounds: [false; 2],
            view: Default::default(),
            limiter: horizon_client::window::FramerateLimiter::new(0),
            frame_clock: Default::default(),
            scope_scale: 0.5,
            frame_ticks: 0.0,
            title: None,
            native_world_request: None,
            native_title_request: None,
            armor: [None, None, None, None],
            offhand: None,
            equipment: Default::default(),
            hotbar_pop: [0; 10],
            hand: Hand::Main,
            shield_cooldown: 0,
            cooldowns: Default::default(),
            command_source: None,
            command_source_eyes: None,
            command_damage_by_shulker_bullet: false,
            native_command_filter: false,
            titles: Default::default(),
            tool_highlight: Default::default(),
            saving_indicator: Default::default(),
            autosaving: false,
            // `computeNextAutosaveInterval` at the clock's 20 ticks a second.
            ticks_until_autosave: 6000,
            autosave_failures: 0,
            applied_modifiers: Vec::new(),
            equipment_modifiers_applied: false,
            experience: Experience::default(),
            orbs: Default::default(),
            orb_grid: Default::default(),
            xp_delay: 0,
            ordered: Default::default(),
            #[cfg(feature = "state-digest")]
            state_dispatch: None,
            level_up_sound: Default::default(),
            swing: Default::default(),
            drawn_swing: Default::default(),
            swings_started: 0,
            swings_asked: 0,
            host_swings_sent: 0,
            predicted_swings: 0,
            blocks_placed: 0,
            click_animations: Some(Default::default()),
            heights: Default::default(),
            sway: Default::default(),
            visible_hands: [(0, None), (0, None)],
            hands_replaced: [false; 2],
            hand_input: Default::default(),
            hand_strength: Default::default(),
            settings,
            // A missing or unreadable file gives the defaults; mod buttons are
            // merged at read time, never persisted.
            touch_settings: horizon_client_ui::touch::Settings::load(&Self::touch_settings_path()),
            tutorial,
            tutorial_toasts: Vec::new(),
            narrator_toast: None,
            toast_holds: Default::default(),
            mod_toasts: Default::default(),
            narration: Default::default(),
            options_from_title: false,
            dragging: false,
            avatar: Default::default(),
            flash: 0,
            custom_sky: Default::default(),
            rain_sound_time: 0,
            lightning_seen: [0; 2],
            sleeping: None,
            sleep_timer: 0,
            player_beds: Vec::new(),
            sleep_seen: (0, 0),
            dim: Dim::Overworld,
            world_root: PathBuf::new(),
            carrier_retention_snapshot: Vec::new(),
            owner_migration: None,
            world_flat: false,
            world_debug: false,
            server_trips: Vec::new(),
            level_teleports: Vec::new(),
            clicked_mob: None,
            left_entities: Vec::new(),
            teleport_notes: Vec::new(),
            levels: Default::default(),
            level_pass: Default::default(),
            portals: Default::default(),
            respawn_config: None,
            end_portal_travel: false,
            win: None,
            end: Default::default(),
            block_ticks: Ticks::new(0),
            tick_scratch: TickScratch::default(),
            tick_chunks: Default::default(),
            tickets: Default::default(),
            terrain_tiers: Default::default(),
            random_tick_sections: Default::default(),
            postprocess_ready: Default::default(),
            level_events: Vec::new(),
            queued_explosions: VecDeque::new(),
            falling_vertices: Default::default(),
            falling_slots: Default::default(),
            falling_index: Default::default(),
            tnt_index: Default::default(),
            dropped_index: Default::default(),
            orb_index: Default::default(),
            falling: Default::default(),
            transient_blocks: Default::default(),
            paintings: Default::default(),
            painting_variants: prepared.painting_variants,
            item_frames: Default::default(),
            frame_model: prepared.frame_model,
            glow_frame_model: prepared.glow_frame_model,
            map_frame_model: prepared.map_frame_model,
            glow_map_frame_model: prepared.glow_map_frame_model,
            armor_stands: Default::default(),
            location_equipment: Default::default(),
            force_location_effects: false,
            cushions: Default::default(),
            others: Default::default(),
            armor_stand_assets: prepared.armor_stand_assets,
            waypoint_styles: prepared.waypoint_styles,
            waypoints: Default::default(),
            locator_camera: None,
            native_camera_frame: None,
            local_player_skin_override: None,
            posed_rotation: None,
            hand_follows_camera: Default::default(),
            view_first_person: true,
            posed_roll: 0.0,
            sequence_frame_roll: None,
            sequence_frame_asks: None,
            post_effects: Vec::new(),
            polytone_post_ticks: 0.0,
            spectated_post_effect: None,
            spectated_effect_active: false,
            spectated_camera_last: std::cell::Cell::new(None),
            experience_display: Default::default(),
            experience_bar_pins: Vec::new(),
            boats: Default::default(),
            leash_boats: Vec::new(),
            stand_targets: Vec::new(),
            solid_general_entities: Vec::new(),
            vehicle_boxes: Default::default(),
            boat_models: prepared.boat_models,
            crystal_model: prepared.crystal_model,
            cushion_model: prepared.cushion_model,
            entity_models: prepared.entity_models,
            carts: Default::default(),
            watched_vehicles: Vec::new(),
            jukebox_sounds: HashMap::new(),
            bolts: Vec::new(),
            maps: maps::Maps::default(),
            fight: dragon::Fight::default(),
            dragon: Default::default(),
            crystals: Default::default(),
            breath_clouds: Default::default(),
            dragon_model: prepared.dragon_model,
            map_patches: Vec::new(),
            dynamic_textures: Default::default(),
            dynamic_render_types: Default::default(),
            kept_models: Default::default(),
            name_tag_layouts: Default::default(),
            text_displays: Default::default(),
            interactions: Default::default(),
            remote_knots: Default::default(),
            knot_ids: Default::default(),
            text_display_vertices: 0,
            blended_texts: Vec::new(),
            skin_downloads: RefCell::new({
                let mut downloads = horizon_client::skins::Downloader::new(
                    std::env::current_dir()
                        .unwrap_or_default()
                        .join("assets/skins"),
                );
                downloads.set_resource_root(resource_source.clone());
                downloads
            }),
            skin_profiles: RefCell::new(horizon_client::skins::Resolver::new()),
            player_preview_account: RefCell::default(),
            skin_slots: horizon_client::skins::SkinSlots::new(horizon_client::hud::SKIN_SLOTS),
            cosmetics: Default::default(),
            skin_3d: Default::default(),
            trim_slots: Default::default(),
            cart_models: prepared.cart_models,
            riding: None,
            started_riding: Vec::new(),
            rotation_forced: false,
            posed_rider: None,
            pending_vehicle: None,
            ender_items: vec![None; 27],
            ender_open: None,
            pending: Default::default(),
            spill: Default::default(),
            recipe_ui: Default::default(),
            mount_menu: Default::default(),
            hook: Default::default(),
            remote_hooks: Vec::new(),
            npc_hooks: Vec::new(),
            tridents: Default::default(),
            rockets: Default::default(),
            ominous_spawners: Default::default(),
            creaking: Default::default(),
            spawners: Default::default(),
            spawn_scratch: Default::default(),
            trident_model: prepared.trident_model,
            arrow_model: prepared.arrow_model,
            bee_stinger_model: prepared.bee_stinger_model,
            tnts: Default::default(),
            hoppers: Default::default(),
            transactions: Default::default(),
            block_entity_tick_key: None,
            block_entity_tick_items: None,
            block_entity_tick_shapes: None,
            wasm_dispatch_failures: horizon_mod_runtime::dispatch_failures::DispatchFailures,
            contents_changing: Vec::new(),
            mod_screen: None,
            mod_container_viewers: HashMap::new(),
            item_columns: None,
            pass_stamps: None,
            pickup_columns: None,
            pass_mobs: None,
            geyser_early_launches: Vec::new(),
            spawner_tick_positions: Vec::new(),
            trial_spawner_tick_positions: Vec::new(),
            loop_states: Default::default(),
            creative_screen: prepared.creative_screen,
            creative_narration: Default::default(),
            slot_rules: Default::default(),
            creative_features: Arc::default(),
            creative_ignore_text: false,
            control: None,
            agent_control_on: false,
            agent_last: None,
            frame_stats: Default::default(),
            alloc_mark: None,
            perf: Default::default(),
            pending_screenshot: None,
            screenshot_sequence: None,
            panorama: None,
            panorama_writing: Vec::new(),
            panorama_tickets: Default::default(),
            export: None,
            native_export: native_export::NativeExport::default(),
            visual_offset: 0,
            pending_render_capture: None,
            pending_sign_edit: None,
            pending_bench: None,
            flight: None,
            control_camera: None,
            control_camera_path: Default::default(),
            ui_wait: Default::default(),
            events: Default::default(),
            input_trace: Default::default(),
            repro: Default::default(),
            profile: profile_capture::Profile::new(slow_frame_ms),
            tick_script: tick_script::TickScript::from_env(),
            agent: agent::Agent::default(),
            view_frustum: None,
            occlusion: Default::default(),
            async_particle_culler: RefCell::new(Default::default()),
            pending_uploads: horizon_client::streaming::PendingUploads::new(),
            upload_pace: Default::default(),
            frame_graph: Default::default(),
            extras: Default::default(),
            pvp: Default::default(),
            legacy_combat: std::cell::Cell::new(false),
            mods: mod_sources,
            mod_jobs: Default::default(),
            recipe_tables: Default::default(),
            panel: Default::default(),
            native_shaders: Default::default(),
            native_input: Default::default(),
            native_lifecycle: Default::default(),
            client_block_notice: Cell::new(None),
            resident_entities: Default::default(),
            lent_mobs: Default::default(),
            held_out: Vec::with_capacity(4),
            native_configs: Default::default(),
            mod_phase,
            native_net: Default::default(),
            native_replaced_screen: None,
            native_mod_screen: None,
            native_mod_screen_menu: None,
            mod_screen_detached_menu: None,
            native_screen_pointer: Default::default(),
            sky_darken_memo: Default::default(),
            water_plane_memo: Default::default(),
            water_plane_scan: Default::default(),
            vehicle_mobs: Default::default(),
            persist: Default::default(),
            missing_professions: Default::default(),
            entity_attachments: Default::default(),
            entity_initialization: Default::default(),
            attachment_indexes: Default::default(),
            remote: None,
            local_chat_tree: None,
            last_server: Default::default(),
            replay: Default::default(),
            lan: None,
            integrated: None,
            level_shapes: Default::default(),
            serving: None,
            serving_flags: None,
            emergency_save: None,
            world_options: None,
            options_to_world_options: false,
            command_block_screen: None,
            block_editor: None,
            structure_templates: HashMap::new(),
            test_defs: Default::default(),
            test_defs_snapshot: false,
            test_timelines: HashMap::new(),
            test_highlights: HashMap::new(),
            game_tests: game_tests::GameTests::default(),
            #[cfg(feature = "friends")]
            friends: None,
            #[cfg(feature = "friends")]
            friends_setup: None,
            #[cfg(feature = "friends")]
            friends_drawn: None,
            social: Default::default(),
            debug_keys: Default::default(),
            debug_charts: Default::default(),
            debug_subscriber: Default::default(),
            debug_entries: horizon_client::debug_entries::DebugEntries::load(
                &std::env::current_dir().unwrap_or_default(),
            ),
            debug_options: None,
            memory_meter: Default::default(),
            debug_columns: Default::default(),
            debug_paint: Default::default(),
            debug_refresh: Default::default(),
            gpu_utilization: Default::default(),
            gpu_culling_auto: horizon_client::autotune::GpuCullingAuto::with_integrated(
                horizon_client::gfx::adapter().is_some_and(|a| a.kind == "integrated"),
            ),
            dynamic_resolution: Default::default(),
            slowdown: Default::default(),
            rendered_mobs: Default::default(),
            distant_mobs: Default::default(),
            screen_blur_requested: Default::default(),
            blur_regions: Default::default(),
            spawn_counts: HashMap::new(),
            spawn_policies: HashMap::new(),
            passages: Default::default(),
            pause_menu: true,
            pause_focus: None,
            death_focus: None,
            focus_screen: 0,
            previous_mode: None,
            gamemode_switcher: None,
            clipboard: horizon_client::clipboard::SystemClipboard::for_session(isolated_desktop),
            user_input: Default::default(),
            text_selection: Default::default(),
            saved_for_exit: false,
            client_quit: std::cell::Cell::new(ClientQuit::Running),
            pointer_request: std::cell::Cell::new(None),
            pending_save: None,
            pending_dropped_files: Vec::new(),
            server_tick_deadline: None,
            frame_drawn: true,
            world_icon: None,
            forced_hit: None,
            crosshair: Default::default(),
            tick_selected: 0,
            crosshair_answer: Default::default(),
            guest_use: None,
            use_failed: false,
            block_use_original: Vec::new(),
            lan_events: Vec::new(),
            lan_songs: Vec::new(),
            lan_cushion_breaks: Vec::new(),
            lan_block_events: Vec::new(),
            lan_entity_events: Vec::new(),
            lan_critical_hits: Vec::new(),
            lan_kinetic_hits: Vec::new(),
            stabbed: HashMap::new(),
            stabbed_projectiles: HashSet::new(),
            stabbed_crystals: HashSet::new(),
            stab_players: Vec::new(),
            player_stabs: Vec::new(),
            known_movement: Vec3::ZERO,
            kinetic_feedback: HashMap::new(),
            lan_global_events: Vec::new(),
            lid_openers: HashMap::new(),
            lan_acting: None,
            acting_abilities: None,
            native_commands: Default::default(),
            lan_building_boxes: Default::default(),
            save_after_guest_turn: Vec::new(),
            lan_guest_swaps: Vec::new(),
            command_guest_turn: None,
            provenance_gone: Vec::new(),
            provenance_finished_guests: Vec::new(),
            lan_outer_ridings: Vec::new(),
            lan_outer_players: Vec::new(),
            lan_interrupted_turns: Vec::new(),
            keep_owner_files: false,
            tick_loop_crashed: false,
            stop_players: None,
            stop_pearls_taken: Default::default(),
            player_state: Default::default(),
            lan_break_pos: None,
            break_collect: None,
            guest_packets: Vec::new(),
            guest_cooldowns: Vec::new(),
            guest_entity_events: Vec::new(),
            guest_equipment_breaks: Vec::new(),
            guest_level_sounds: Vec::new(),
            guest_player_sounds: Vec::new(),
            bound_sounds: Vec::new(),
            lan_acting_name: None,
            lan_acting_uuid: None,
            tnt_refused: None,
            lan_acting_permission: None,
            lan_acting_spawn_protection: None,
            lan_acting_entity: None,
            guest_view_host: None,
            lan_acting_fake: false,
            lan_acting_virtual_operator: false,
            lan_dig_events_held: false,
            fake_action: Default::default(),
            chat_capture: None,
            admin_feedback: Vec::new(),
            console_broadcast: None,
            rcon_source: false,
            server_lists: None,
            permission_service: Default::default(),
            permission_query_state: Default::default(),
            node_answers: Default::default(),
            node_hidden: Default::default(),
            world_tables: None,
            server_loot: Default::default(),
            server_items: None,
            server_motion: None,
            cmds: Default::default(),
            reload_resources: Default::default(),
            ui: chat::UiState::new(),
            combat: Default::default(),
            guest_combat: Default::default(),
            mount: Default::default(),
            stats: Default::default(),
            score: Default::default(),
            fns: Default::default(),
            bosses: Default::default(),
            boss_overlay: Default::default(),
            exec: Default::default(),
            rand_sequences: Default::default(),
            brushing: Default::default(),
            border: Default::default(),
            border_renderer: Default::default(),
            border_section: None,
            border_state: Default::default(),
            tab_list: Default::default(),
            subtitles: Default::default(),
            adv: Default::default(),
            restore_player_state: true,
            stats_ui: Default::default(),
            adv_ui: Default::default(),
            links_ui: Default::default(),
            disconnect_details: None,
            camera_type: Default::default(),
            requested_camera_type: Default::default(),
            fangs: Default::default(),
            player_model: None,
            players_posed: false,
        };
        game.reset_entity_residency();
        Ok(game)
    }
}

/// A title-shaped frame: black clear and panorama, only the HUD is drawn.
/// The window's `HWND`, for the boot screen's GDI paint (`horizon_threads`):
/// the raw handle read is safe, the paint is not.
#[cfg(target_os = "windows")]
pub(super) fn hwnd(window: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match window.window_handle() {
        Ok(raw) => match raw.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        },
        Err(_) => None,
    }
}

pub(crate) fn run_with(
    options: Options,
    native: horizon_mod_package::runtime::Runtime,
    packages: horizon_mod_package::selection::StartupPackages,
) -> Result<()> {
    let mut options = Options::read(options)?;
    options.mods.native = Arc::new(native);
    options.mods.startup_packages = Some(Arc::new(packages));
    // `convert --server` takes the dedicated server's mod side but runs no server: no EULA or
    // server.properties step.
    if options.execution_role == execution_role::ExecutionRole::DedicatedServer
        && options.convert.is_none()
        && !dedicated::preflight(&mut options)?
    {
        return Ok(());
    }
    native_hooks::install_block_contact_hooks();
    // Before any worker starts: on Linux they go behind the server thread
    // and the render thread.
    horizon_threads::put_helpers_behind();
    if options.execution_role.is_client() {
        // The render thread, like the server thread, ahead of the workers on
        // macOS and Windows. While terrain loads, the workers
        // (horizon_threads::jobs) and other programs outnumber the cores, and a frame that gave its core up (in a GPU submit) waited
        // 10 to 200 ms to get one back.
        horizon_threads::favour_current();
        // A frame's long loops share the tick's helper threads (`horizon_client::par::extend_frame`).
        horizon_client::parallel::hand_to_frames();
    }
    // A dedicated server too: vanilla's "Server Shutdown Thread" (`DedicatedServer.initServer`'s
    // shutdown hook) halts the server and saves its players and levels on SIGTERM, SIGINT or SIGHUP.
    // Neither `convert` nor `--warm-cache` runs the event loop that consumes stop
    // requests. Keep the default signal handling for both one-shot commands.
    if (options.execution_role.is_client()
        || options.execution_role == execution_role::ExecutionRole::DedicatedServer)
        && !options.prepare_caches
        && options.convert.is_none()
    {
        horizon_threads::catch_stop_signals();
    }
    let started = Instant::now();
    // A dedicated server times its spans always, so its slow ring holds the steps of a lag spike (microseconds a tick).
    // Wall times only: reading each span's CPU time costs a syscall, and a report asks for it itself.
    let ring_only = options.spikes.is_none()
        && options.execution_role == execution_role::ExecutionRole::DedicatedServer;
    if ring_only {
        options.spikes = Some(dedicated::SLOW_TICK_MS);
    }
    tick_profile::want_spans(
        tick_profile::SPANS_SPIKES,
        options.spikes.is_some() && !ring_only,
    );
    tick_profile::want_spans(tick_profile::SPANS_RING, ring_only);
    // A player who allows performance statistics also says what their slow frames spent their
    // time in: this thread, which draws the frames, times its steps (wall time only).
    if options.execution_role.is_client()
        && horizon_telemetry::Consent::load(&horizon_client::logging::game_home())
            .allows(horizon_telemetry::Kind::Perf)
    {
        horizon_client::spans::record_here(true);
    }
    let vanilla_root = options.resources.clone();
    // Saves from before 1.13 upgrade with vanilla's tables, prepared from the player's jar.
    horizon_world::datafix::set_resources(
        &std::path::absolute(&vanilla_root).unwrap_or_else(|_| vanilla_root.clone()),
    );
    if let Some(error) = missing_resources(&vanilla_root, horizon_hooks::engine::get_the_game()) {
        // The game build started by hand (the release's zip), not by the
        // launcher: a window says where to get it. Scripts and servers get
        // the error.
        if !options.offscreen && !synchronous_startup(&options) {
            log::error!("Horizon: {error}");
            let settings = Settings::load(&Game::options_path());
            return no_resources::show(&vanilla_root, &settings);
        }
        return Err(error.into());
    }
    // A window's start takes the last one's graphics device loss into its settings
    // (`gfx::safe_start`); held in memory too, for a hold its settings file didn't keep.
    let marker_dir = Game::options_path()
        .parent()
        .filter(|_| options.convert.is_none() && owns_device_loss_marker(&options))
        .map(std::path::Path::to_path_buf);
    if let Some(dir) = &marker_dir {
        horizon_client::gfx::safe_start::arm_watchdog_dir(dir);
    }
    let watchdog_api = marker_dir
        .as_deref()
        .and_then(|dir| horizon_client::gfx::safe_start::take_watchdog(dir, std::env::consts::OS));
    let mut early_settings = Settings::load(&Game::options_path());
    if let Some(api) = watchdog_api {
        early_settings.horizon.watchdog_api = Some(api);
        early_settings.horizon.watchdog_driver = None;
    }
    if let Some(dir) = &marker_dir {
        graphics_api::try_chosen(dir, &mut early_settings);
        early_settings.device_loss_proof =
            horizon_client::gfx::safe_start::take(dir, &mut early_settings.horizon);
    }
    let disabled = early_settings.mods.effective_disabled(&options.mods.native);
    options.mods.capture_code_switches(&disabled);
    options
        .mods
        .select(&std::env::current_dir()?, &early_settings.mods.enabled);
    let mod_phase = mod_api::__private::PhaseOwner::new(mod_api::__private::ModPhase::Packages);
    horizon_client::spans::startup::tick("mods.packages");
    api_values::install_packages(options.mods.native.packages(), &options.mods.selected)?;
    horizon_client::spans::startup::tick("mods.registration_data");
    mods::install_registration_data(&vanilla_root)?;
    horizon_engine_slots::seal().expect("engine registration seals once at startup");
    mod_phase.advance(mod_api::__private::ModPhase::Registration)?;
    horizon_client::spans::startup::tick("mods.parts");
    crate::game::part_admission::admit_parts(mod_api::__private::mods())?;
    // The structure types those mods registered, handed to the engine before
    // any world opens, as its StructureRegistry reads them.
    if horizon_world::worldgen::structure::mod_types::install_mod_structure_types(
        native_structure_types::installed_structure_types(),
    )
    .is_err()
    {
        log::warn!("Mod structure types already installed; keeping the first table");
    }
    if horizon_world::worldgen::structure::jigsaw::install_pool_element_types(
        native_structure_types::installed_pool_element_types(),
    )
    .is_err()
    {
        log::warn!("Mod pool element types already installed; keeping the first table");
    }
    native_structure_types::install_candidate_selectors();
    native_structure_placement_types::install();
    // The levels they registered, below the data packs of every world opened.
    if horizon_world::worldgen::overrides::install_mod_dimensions(
        native_dimensions::installed_dimensions(),
    )
    .is_err()
    {
        log::warn!("Mod dimensions already installed; keeping the first table");
    }
    // Their chunk generators, biome sources, density functions, feature types,
    // and custom holder-set kinds, which data packs name.
    native_chunk_generator::install();
    native_biome_source::install();
    native_density_function::install();
    native_feature_types::install();
    native_placement_modifier_types::install();
    native_holder_set_kinds::install();
    native_serverbound_packets::warn_unknown_packet_ids();
    horizon_client::spans::startup::tick("mods.components");
    mods::register_components(&vanilla_root)?;
    mods::register_standalone_models(options.execution_role);
    mods::register_layer_definitions(options.execution_role, &vanilla_root);
    mods::register_debug_entries(options.execution_role);
    mods::register_gui_layers(options.execution_role);
    mods::register_map_decoration_types();
    mods::register_range_select_item_model_properties(options.execution_role);
    mods::register_select_item_model_properties(options.execution_role);
    horizon_client::spans::startup::tick("mods.resource_sources");
    mods::register_resource_sources(options.execution_role);
    mods::register_enchantment_damage_effects();
    mods::register_client_presentations(options.execution_role);
    mods::register_meshing(options.execution_role);
    mods::register_particles(options.execution_role);
    horizon_client::spans::startup::tick("mods.freeze");
    mods::freeze_declarations()?;
    mod_phase.advance(mod_api::__private::ModPhase::Setup)?;
    if let Some(convert) = options.convert.as_ref() {
        return world_convert::run(&vanilla_root, &options, convert);
    }
    // Only the caches: before the start's own marks in options.txt, so the player's first
    // launch still is one.
    if options.prepare_caches {
        let cache_dir = std::env::current_dir()?.join(".horizon-cache");
        horizon_client::lan::recipe_snapshot::set_cache_dir(cache_dir.clone());
        Behaviours::set_cache_dir(cache_dir);
        let settings = Settings::load(&Game::options_path());
        return resource_load::prepare_caches(&options, &settings, vanilla_root, started);
    }
    // Minecraft.<init>: read the last start's flag, then mark this one as not
    // finished until onGameLoadFinished. A dedicated server has no options.txt.
    if options.execution_role.is_client() {
        if !Game::options_path().exists() {
            FIRST_LAUNCH.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if unclean_start_recovery(&mut early_settings) {
            log::warn!(
                "Detected unexpected shutdown during last game startup: resetting fullscreen mode and MSAA"
            );
        }
        early_settings.file.set(
            "startedCleanly",
            horizon_client::options_file::V::Bool(false),
        );
        early_settings.save(&Game::options_path());
        // A session an agent drives keeps the size it asked for.
        if options.agent_session.is_none() {
            options.window_size = window_size(&early_settings, options.window_size);
        }
    }
    // Minecraft's constructor opens the narrator; a server has none.
    if options.execution_role.is_client() && options.agent_session.is_none() {
        narrator::start(&early_settings);
    }
    // Someone is playing: the anonymous ping behind the launcher's "N playing now", and the
    // official server in their list (servers.dat in the game folder, the working directory). Not
    // for a server, a benchmark, a run that quits by itself, a harness's fixture or a run that
    // horizon-ctl drives: those start in a source checkout and wrote the list there.
    if !options.offscreen && !synchronous_startup(&options) {
        let version = horizon_client::telemetry::version();
        let game_dir = horizon_client::logging::player_dir();
        horizon_hooks::engine::started(&horizon_hooks::Started::new(&version, &game_dir));
    }
    // A game window's hooks (Discord's presence): never for a server.
    activity::client_started(&options);
    // Snapshots of derived tables live in the game folder, never beside the
    // shared resources.
    let cache_dir = std::env::current_dir()?.join(".horizon-cache");
    horizon_client::lan::recipe_snapshot::set_cache_dir(cache_dir.clone());
    horizon_client::hud::decode_cache::set_cache_dir(&cache_dir);
    Behaviours::set_cache_dir(cache_dir);
    if !synchronous_startup(&options) {
        return run_loading(options, early_settings, vanilla_root, None, started);
    }
    let mut pack_error = None;
    let selected_root = packs::startup_root(
        &vanilla_root,
        &early_settings.resource_packs,
        &[],
        &options.mods,
    )
    .or_else(|e| {
        log::warn!("Horizon: resource packs not applied: {e}");
        pack_error = Some(e.to_string());
        mods::content_root(&vanilla_root, &options.mods)
    })?;
    let world = launch_world(&options);
    if options.execution_role.is_dedicated_server()
        && let Some(dir) = world.as_deref()
    {
        dedicated::preload_provenance(std::path::Path::new(dir));
    }
    let prepared = selected_root.prepared().to_path_buf();
    let mut loaded = resource_load::load_resources_with_source(
        selected_root,
        Some(&options.mods),
        pack_finders::data_packs(&options.mods),
        world.as_deref(),
        &vanilla_root,
        &early_settings,
        started,
        false,
        mods::LoadRole::startup(options.execution_role),
        &Progress::new(),
        &mut |_, _, _| {},
    )
    .map_err(|error| {
        horizon_client::mod_content::discard_if_named(&prepared, &error.to_string())
            .map_or(error, Into::into)
    })?;
    let gui = loaded.gui.ok_or("missing menu bundle")?;
    options.resources = loaded.root.clone();
    let audio = if !options.execution_role.is_client() || options.windowless() {
        Audio::silent(&loaded.pack.source)
    } else {
        Audio::with_device(
            &loaded.pack.source,
            &early_settings.sound_device,
            early_settings.directional_audio(),
        )
    };
    let resources = loaded.resources;
    let game = start_game(
        &resources,
        loaded.pack,
        gui,
        options,
        loaded.pack_error.or(pack_error),
        audio,
        vanilla_root,
        started,
        loaded.rest_loader,
        None,
        None,
        std::mem::take(&mut loaded.client_applies),
        loaded.entity_models,
    )?;
    if game.is_none() {
        // A dedicated server ran and stopped in there, and its game is dropped.
        horizon_client::spans::startup::mark("stop.game_dropped");
    }
    if let Some(mut game) = game {
        // Minecraft.onGameLoadFinished: a start that made it this far is clean.
        if game.options.execution_role.is_client() {
            game.settings.file.set(
                "startedCleanly",
                horizon_client::options_file::V::Bool(true),
            );
            game.settings.save(&Game::options_path());
        }
        run_event_loop(game)?;
    }
    Ok(())
}

impl Game<'_> {
    pub(super) fn presence_status(&self) -> horizon_client::social::PresenceStatus {
        use horizon_client::social::PresenceStatus;
        if self.integrated.is_some() {
            // `getSingleplayerServer().getMultiplayerScope()`: LAN while the world is
            // opened to LAN (a pause-menu Open to LAN or an invite code).
            if self.lan.is_some() {
                PresenceStatus::PlayingHostedServer
            } else {
                PresenceStatus::PlayingOffline
            }
        } else if self.remote.is_some() {
            // `getCurrentServer().isRealm()`: the connection came from Realms.
            if self.last_server.realm {
                PresenceStatus::PlayingRealms
            } else {
                PresenceStatus::PlayingServer
            }
        } else {
            PresenceStatus::Online
        }
    }
}

pub(super) static FIRST_LAUNCH: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn take_first_launch() -> bool {
    FIRST_LAUNCH.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Resolve `(miss_time, use_delay, right_click_delay)` from a `client_click_input`
/// replacement, keeping `use_delay` and `right_click_delay` synchronized
/// (`use_delay` takes precedence if both differ from `vanilla`).
pub(crate) fn resolve_click_delays(
    vanilla: mod_api::ClickInput,
    adjusted: mod_api::ClickInput,
) -> (i32, u32, i32) {
    let effective_use_delay = if adjusted.use_delay != vanilla.use_delay {
        adjusted.use_delay
    } else if adjusted.right_click_delay != vanilla.right_click_delay {
        u32::try_from(adjusted.right_click_delay.max(0)).unwrap_or(u32::MAX)
    } else {
        adjusted.use_delay
    };
    let right_click_delay = i32::try_from(effective_use_delay).unwrap_or(i32::MAX);
    (adjusted.miss_time, effective_use_delay, right_click_delay)
}
