//! Frame rendering orchestration, loading/reload overlays, HUD preparation, and frame timing.

use super::*;

pub(super) type ReloadOverlayFrame = (
    horizon_client::level_loading::ReloadFrame,
    mod_api::LoadingOverlayStyle,
    LoadingOverlayLogo,
    String,
);

pub(super) fn shader_compile_status(counts: Option<(usize, usize)>) -> (f32, String) {
    use horizon_client::lang;

    match counts {
        Some((done, total)) if total > 0 => (
            done as f32 / total as f32,
            lang::tr("horizon.shaders.progress", &[&done, &total]),
        ),
        _ => (0.0, lang::get("horizon.shaders.compiling")),
    }
}

#[test]
fn shader_overlay_reports_pipeline_progress() {
    use horizon_client::lang::{Language, scoped};

    let language = Language::of(
        "test",
        [
            ("horizon.shaders.compiling".into(), "Preparing".into()),
            ("horizon.shaders.progress".into(), "%s of %s".into()),
        ],
    );
    let (_, missing) = scoped(language, || {
        assert_eq!(shader_compile_status(None), (0.0, "Preparing".into()));
        assert_eq!(shader_compile_status(Some((1, 4))), (0.25, "1 of 4".into()));
        assert_eq!(shader_compile_status(Some((4, 4))), (1.0, "4 of 4".into()));
    });
    assert!(missing.is_empty());
}

pub(super) fn configure_frame_timing(
    renderer: &mut Renderer,
    capture_gpu: horizon_client::client_perf::request::GpuSwitch,
    debug_passes: bool,
    gpu_passes: bool,
    pass_detail: bool,
) {
    use horizon_client::client_perf::request::GpuSwitch;
    let recording = capture_gpu != GpuSwitch::Off;
    renderer.set_pass_timing(debug_passes || gpu_passes || recording);
    renderer.set_keep_timed_frames(recording);
    renderer.set_pass_detail(pass_detail || capture_gpu == GpuSwitch::Detail);
    // `gpu_passes` and a capture's `--gpu` are measurements: they take every sample they can.
    renderer.set_pass_timing_gap(if gpu_passes || recording {
        Duration::ZERO
    } else {
        horizon_client::debug_overlay::GPU_TIMING_GAP
    });
}

impl Game<'_> {
    pub(super) fn preview_loading_overlay(&self, desired_ms: u32) -> bool {
        if desired_ms == 0
            || !self.options.is_client_start()
            || self.options.headless
            || self.loading_overlay_preview_active()
            || self.loading_overlay_preview_interrupted()
        {
            return false;
        }
        // Client setup can request this before any frame. Start the clock when it is drawn.
        self.loading_overlay_preview_finished.set(None);
        self.loading_overlay_preview_policy.set(None);
        self.loading_overlay_preview
            .set(Some(LoadingOverlayPreview::Queued(Duration::from_millis(
                u64::from(desired_ms),
            ))));
        true
    }

    pub(super) fn loading_overlay_preview_interrupted(&self) -> bool {
        self.pack_reload_busy()
            || self.integrated_starting.is_some()
            || self.pending_entry.is_some()
            || self.remote_screen_up()
            || self.pending_save.is_some()
            || self.error.is_some()
            || self.client_quit.get() != ClientQuit::Running
            || self.scripted_run()
    }

    pub(super) fn loading_overlay_preview_active(&self) -> bool {
        if self.loading_overlay_preview.get().is_none() {
            return false;
        }
        // A real load takes over permanently, rather than pausing a stale preview.
        if self.loading_overlay_preview_interrupted() {
            self.loading_overlay_preview.set(None);
            self.loading_overlay_preview_finished.set(None);
            self.loading_overlay_preview_policy.set(None);
            return false;
        }
        true
    }

    pub(super) fn loading_overlay_preview_blocks_input(&self) -> bool {
        self.loading_overlay_preview_active()
            && self
                .loading_overlay_preview_policy
                .get()
                .is_none_or(|rep| rep.block_input)
    }

    pub(super) fn finish_opaque_overlay_batch(&mut self, hud: &mut HudBatch) {
        hud.dynamic_commands = self.dynamic_textures.take_commands();
        hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
    }

    pub(super) fn prepare_loading_overlay_preview_input(&mut self) {
        if !matches!(
            self.loading_overlay_preview.get(),
            Some(LoadingOverlayPreview::Queued(_))
        ) {
            return;
        }
        let input = &mut self.loading_overlay_preview_input;
        input.keys.extend(self.physical_keys.drain());
        input.buttons.extend(self.physical_buttons.drain());
        self.keys.clear();
        self.native_input.mappings.release_all();
        self.debug_keys.reset();
        self.left = false;
        self.right = false;
        self.drag_button = None;
        self.dragging = false;
        self.inv_clicks.cancel_drag();
        self.mouse = Default::default();
    }

    pub(super) fn dismiss_loading_overlay_preview(&self) {
        // Do not let the dismissal or a second input reach the screen before it is shown again.
        self.loading_overlay_preview_finished.set(None);
        self.loading_overlay_preview_policy.set(None);
        self.loading_overlay_preview
            .set(Some(LoadingOverlayPreview::Closing));
    }

    pub(super) fn try_reload_overlay_v2(
        &self,
        size: [u32; 2],
        state: mod_api::ReloadOverlayState,
        line: &str,
    ) -> Option<(HudBatch, mod_api::ReloadOverlayReplacement)> {
        if !mod_api::__private::listened(mod_api::HookId::ReloadOverlayV2) {
            return None;
        }
        let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let mut replacement = None;
        self.native_reload_overlay_v2(state, line, &mut batch, &mut replacement);
        replacement.map(|rep| (batch, rep))
    }

    pub(super) fn clear_held_inputs_for_overlay(&mut self) {
        self.keys.clear();
        self.physical_keys.clear();
        self.left = false;
        self.right = false;
    }

    pub(super) fn loading_overlay_preview_frame(&self) -> Option<(f32, LoadingOverlayPreview)> {
        match self.loading_overlay_preview.get()? {
            LoadingOverlayPreview::Queued(duration) => Some((
                0.0,
                LoadingOverlayPreview::Showing {
                    start: Instant::now(),
                    duration,
                },
            )),
            showing @ LoadingOverlayPreview::Showing { start, duration } => {
                let elapsed = start.elapsed();
                if elapsed >= duration {
                    Some((1.0, LoadingOverlayPreview::Closing))
                } else {
                    Some((
                        (elapsed.as_secs_f64() / duration.as_secs_f64()) as f32,
                        showing,
                    ))
                }
            }
            LoadingOverlayPreview::Closing => None,
        }
    }

    pub(super) fn render(&mut self) -> Result<bool> {
        if self.screenshot_sequence.is_some() {
            return self.render_sequence_frame();
        }
        self.render_frame()
    }
    /// Render the frame, then its two moments after that: `render_frame_post` whatever
    /// became of it, `flip_frame` once it was presented.
    pub(super) fn render_and_flip(&mut self, elapsed: Duration) -> Result<bool> {
        let rendered = match self.render() {
            // The callback can fire during this frame; rebuild on
            // the next redraw rather than exiting on its error.
            Err(_) if self.renderer.as_ref().is_some_and(Renderer::device_lost) => false,
            result => result?,
        };
        self.finish_render_frame(elapsed);
        if rendered && self.safe_start_proof.presented(Instant::now()) {
            horizon_client::gfx::safe_start::clear(&Self::options_path());
        }
        if rendered {
            // The submit thread may still hold the frame: a listener hears it after the
            // present, and with none the next frame keeps overlapping it.
            if mod_api::__private::listened(mod_api::HookId::FlipFrame)
                && let Some(renderer) = &mut self.renderer
            {
                renderer.wait_submissions();
            }
            self.native_flip_frame();
        }
        Ok(rendered)
    }
    pub(super) fn render_frame(&mut self) -> Result<bool> {
        self.render_with(|renderer, frame| {
            horizon_client::spans::time("renderer", || renderer.render(frame))
        })
    }

    /// The bend every world shader is built with (`gfx::world_warp::WarpShape`): none, in
    /// vanilla. A mod whose world is drawn bent replaces this with a `[[native.mixin]]`; it is
    /// asked once at start, before the first renderer (`mods::register_world_warp`).
    pub(crate) fn world_warp_shape()
    -> Option<&'static dyn horizon_client::gfx::world_warp::WarpShape> {
        None
    }

    /// The parameters this frame bends the world with, seen from the camera at `camera`: the
    /// installed shape's four (`gfx::WorldWarp::params`), or `None` for a flat frame. Never, in
    /// vanilla. A mod that installs a shape replaces this with a `[[native.mixin]]`; culling and
    /// every world shader follow its answer.
    pub(super) fn frame_world_warp(&self, camera: glam::DVec3) -> Option<[f32; 4]> {
        let _ = camera;
        None
    }
    /// Build the complete frame before handing its borrowed geometry and lighting to
    /// the consumer. Tests use the same boundary as GPU submission.
    pub(super) fn render_with(
        &mut self,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        let mut pointer = None;
        let drawn = self.render_frame_with(&mut pointer, consume);
        self.end_pointer_for_frame(pointer);
        drawn
    }
    fn render_frame_with(
        &mut self,
        pointer: &mut Option<[GuiPointer; 2]>,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        self.shader_overlay_frame = false;
        self.reload_overlay_draw = None;
        self.session_joins.frame_start();
        // Every read of `hud_layer_bounds` in this frame sees the last HUD pass's boxes.
        self.hud_layers_drawn.frame_start();
        self.begin_frame_draws();
        let prepare = spans::guard("prepare");
        let mut pr = spans::laps();
        self.prepare_frame_resources();
        // What the screen's hooks just asked of the pointer shows in this frame.
        *pointer = self.pointer_for_frame();
        if self.integrated_starting.is_some()
            || (self.pending_entry.is_some() && !self.graphics_api_shown())
        {
            return self.render_entry_progress(prepare, &mut pr);
        }
        let merges_distant =
            self.streaming.distant_detail.from > 0 || self.streaming.distant_light.from > 0;
        let Some(size) = self.renderer.as_mut().map(|r| {
            r.set_distant_merging(merges_distant);
            [r.config.width, r.config.height]
        }) else {
            return Ok(false);
        };
        self.blur_regions.begin_frame();
        let (reload_frame, v2_opaque) = self.prepare_reload_overlay(size);
        if let Some(mut hud) = v2_opaque {
            self.finish_opaque_overlay_batch(&mut hud);
            pr.lap("pr_loading");
            drop(prepare);
            let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
            self.hud_throttle.frame_ended(matches!(result, Ok(true)));
            return result;
        }
        if let Some((frame, style, logo, line)) = &reload_frame
            && frame.is_opaque(style)
        {
            let mut hud = HudBatch::new(size, self.settings.gui_scale_inputs());
            frame.draw_with_line(&mut hud, &self.gui.atlas, style, logo, line);
            pr.lap("pr_loading");
            drop(prepare);
            let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
            self.hud_throttle.frame_ended(matches!(result, Ok(true)));
            return result;
        }
        if let Some((progress, next)) = self.loading_overlay_preview_frame() {
            let now = Instant::now();
            let elapsed_ms = match self.loading_overlay_preview.get() {
                Some(LoadingOverlayPreview::Showing { start, .. }) => {
                    now.duration_since(start).as_secs_f32() * 1000.0
                }
                _ => 0.0,
            };
            let finishing = matches!(next, LoadingOverlayPreview::Closing);
            if finishing {
                if self.loading_overlay_preview_finished.get().is_none() {
                    self.loading_overlay_preview_finished.set(Some(now));
                }
            } else {
                self.loading_overlay_preview_finished.set(None);
            }
            let finishing_ms = self
                .loading_overlay_preview_finished
                .get()
                .map(|at| now.duration_since(at).as_secs_f32() * 1000.0);
            let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            let (style, _) = Self::native_loading_overlay_brand(
                self.settings.file.bool("darkMojangStudiosBackground"),
                gui.width,
                gui.height,
                mod_api::LoadingOverlayPhase::Preview,
                progress,
            );
            let v2_state = mod_api::ReloadOverlayState::new(
                mod_api::ReloadOverlayCause::Preview,
                progress,
                style,
            )
            .with_timing(progress, elapsed_ms, self.frame_ticks * 50.0, finishing_ms);
            if let Some((mut hud, rep)) = self.try_reload_overlay_v2(size, v2_state, "") {
                let was_blocked = self.loading_overlay_preview_blocks_input();
                self.loading_overlay_preview_policy.set(Some(rep));
                if !was_blocked && rep.block_input {
                    self.clear_held_inputs_for_overlay();
                }
                let keep_alive = finishing_ms.is_some_and(|ms| {
                    rep.keep_alive && ms < mod_api::MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS as f32
                });
                let clear_finished = !keep_alive && finishing;
                let advance = if keep_alive {
                    self.loading_overlay_preview.get()
                } else {
                    Some(next)
                };
                if rep.opaque {
                    self.finish_opaque_overlay_batch(&mut hud);
                    pr.lap("pr_loading");
                    drop(prepare);
                    let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
                    self.frame_drawn = matches!(result, Ok(true));
                    self.hud_throttle.frame_ended(self.frame_drawn);
                    if self.frame_drawn {
                        if clear_finished {
                            self.loading_overlay_preview_finished.set(None);
                        }
                        self.loading_overlay_preview.set(advance);
                    }
                    return result;
                }
                if clear_finished {
                    self.loading_overlay_preview_finished.set(None);
                }
                self.reload_overlay_draw = Some(hud);
                self.loading_overlay_preview.set(advance);
            } else {
                self.loading_overlay_preview_finished.set(None);
                self.loading_overlay_preview_policy.set(None);
                let mut hud = HudBatch::new(size, self.settings.gui_scale_inputs());
                Self::draw_native_loading_overlay(
                    &mut hud,
                    &self.gui.atlas,
                    "",
                    progress,
                    self.settings.file.bool("darkMojangStudiosBackground"),
                    mod_api::LoadingOverlayPhase::Preview,
                );
                pr.lap("pr_loading");
                drop(prepare);
                let result = consume(self.renderer.as_mut().unwrap(), &loading_frame(&hud));
                self.frame_drawn = matches!(result, Ok(true));
                self.hud_throttle.frame_ended(self.frame_drawn);
                if self.frame_drawn {
                    self.loading_overlay_preview.set(Some(next));
                }
                return result;
            }
        }
        pr.lap("pr_setup");
        if mod_api::__private::listened(mod_api::HookId::RenderFrame)
            && self.title.is_none()
            && self.player.is_some()
            && !self.remote_screen_up()
            && self
                .remote
                .as_ref()
                .is_none_or(|remote| remote.reconfiguring.is_none())
            && self.pending_save.is_none()
        {
            let mut gui_only = false;
            self.native_render_frame(&mut gui_only);
            if gui_only {
                self.native_camera_frame = None;
                self.locator_camera = None;
                self.screen_blur_requested.set(false);
                // The inventory preview in the HUD below draws the player model,
                // so this frame's poses are extracted before it, as in the world pass.
                self.extract_arm_poses();
                let mut hud = self.prepare_frame_hud(size, reload_frame);
                hud.dynamic_store = Some(self.dynamic_textures.gpu_store());
                hud.dynamic_commands = self.dynamic_textures.take_commands();
                hud.patches.append(&mut self.map_patches);
                hud.patches.append(self.text_patches.get_mut());
                pr.lap("pr_hud");
                drop(prepare);
                return self.draw_gui_only_frame(hud, consume);
            }
        }
        self.render_scene_with(size, reload_frame, prepare, pr, consume)
    }

    pub(super) fn prepare_frame_resources(&mut self) {
        // The window's GPU holds the atlas: its copy in memory is kept
        // compressed (a no-op once it is).
        if self.renderer.is_some() {
            self.gui.atlas.pack_pixels();
            self.pack.render.pixels.pack();
        }
        // Before any text of this frame: a full glyph region starts over.
        self.gui.atlas.font.begin_frame();
        if self.clock.still() {
            // Obfuscated text picks the same glyphs in a frame of the same world tick.
            self.gui.atlas.font.reseed(self.visual_ticks() as i64);
        }
        self.glint_frame = self.capture_glint_frame();
        if self.renderer.as_mut().is_some_and(|r| r.display_changed()) {
            self.apply_ui_settings();
        }
        self.follow_frame();
        // Begin compiling the selected shader pack while the world-opening screen is still
        // covering the frame. Otherwise the first gameplay frame can be shown without the pack
        // while its pipelines compile in the background.
        if self.title.is_none() && self.player.is_some() && !self.shader_toggle_pending {
            self.tick_shader_pack_loading();
        }
        self.observe_screen();
        // `Gui.setScreen` clears the focus of the screen it leaves: a menu
        // that comes back starts with no widget highlighted.
        self.drop_left_screen_focus();
        if self.loading_overlay_preview_blocks_input() {
            self.prepare_loading_overlay_preview_input();
        }
    }

    pub(super) fn render_entry_progress(
        &mut self,
        prepare: spans::Guard,
        pr: &mut spans::Laps,
    ) -> Result<bool> {
        // Minecraft.doWorldLoad: the LevelLoadingScreen while single player's
        // server starts, with the server's chunk map and progress.
        if let Some(starting) = &self.integrated_starting {
            // WorldOpenFlows.upgradeAndOpenWorld: the server's file fixers run on
            // FileFixerProgressScreen, before the LevelLoadingScreen has progress.
            let upgrade = starting.handle.upgrade();
            if upgrade.is_file_fixing() {
                horizon_client::widgets::begin_screen(|| {
                    horizon_client::widgets::ScreenInfo::new(
                        "file_fixer",
                        screen_info::tr("upgradeWorld.title", &[]),
                    )
                });
                if let Some(renderer) = &mut self.renderer {
                    let mut hud = HudBatch::new(
                        [renderer.config.width, renderer.config.height],
                        self.settings.gui_scale_inputs(),
                    );
                    horizon_client::level_loading::draw_file_fixer(
                        &mut hud,
                        &self.gui.atlas,
                        upgrade,
                        self.cursor.pixel(),
                    );
                    pr.lap("pr_loading");
                    drop(prepare);
                    return renderer.render(&loading_frame(&hud));
                }
                return Ok(false);
            }
            // The server's progress once it has some (`hasProgress`).
            let progress = Some(starting.handle.load_view())
                .filter(|v| v.has_progress())
                .map(|v| v.server_progress());
            let view = starting.handle.load_view().clone();
            let drawn_progress = view.has_progress().then_some(self.loading_progress);
            let mut style = mod_api::LevelLoadingStyle::new();
            self.native_level_loading_style(
                mod_api::DimensionTransitionReason::Other,
                drawn_progress,
                &mut style,
            );
            horizon_client::widgets::begin_screen(|| {
                screen_info::level_loading(progress, &screen_info::tr)
            });
            if let Some(renderer) = &mut self.renderer {
                let mut hud = HudBatch::new(
                    [renderer.config.width, renderer.config.height],
                    self.settings.gui_scale_inputs(),
                );
                let (w, h) = (hud.width, hud.height);
                horizon_client::ui::menu_background(
                    &mut hud,
                    &self.gui.atlas,
                    0.0,
                    0.0,
                    w,
                    h,
                    false,
                );
                // The chunk map and progress are the server thread's.
                let status = |x: i32, z: i32| view.status(x, z);
                horizon_client::level_loading::draw(
                    &mut hud,
                    &self.gui.atlas,
                    Some(&status),
                    drawn_progress,
                    &style,
                );
                pr.lap("pr_loading");
                drop(prepare);
                return renderer.render(&loading_frame(&hud));
            }
            return Ok(false);
        }
        if let (Some(renderer), Some(loader)) = (&mut self.renderer, &self.rest_loader) {
            horizon_client::widgets::begin_screen(|| {
                screen_info::level_loading(Some(loader.progress.fraction()), &screen_info::tr)
            });
            let mut hud = HudBatch::new(
                [renderer.config.width, renderer.config.height],
                self.settings.gui_scale_inputs(),
            );
            horizon_client::level_loading::draw_progress(
                &mut hud,
                &self.gui.atlas,
                loader.progress.line(),
                loader.progress.fraction(),
            );
            pr.lap("pr_loading");
            drop(prepare);
            return renderer.render(&loading_frame(&hud));
        }
        Ok(false)
    }

    pub(super) fn prepare_reload_overlay(
        &mut self,
        size: [u32; 2],
    ) -> (Option<ReloadOverlayFrame>, Option<HudBatch>) {
        // A pack reload covers the frame with its progress (`LoadingOverlay`)
        // until its fade-out finishes, unless a mod hides it in
        // `reload_overlay`: then the frame below draws the world or screen as
        // usual, input stays live (the input gate reads `reload_overlay_hidden`),
        // and the mod's draw rides on its HUD.
        //
        // `LoadingOverlay.extractRenderState`: draw the actual screen underneath
        // during both transitions. Skip preparing the world only when fully covered.
        let reload_checkpoint = self.pack_reload.as_ref().map(packs::PackReload::checkpoint);
        let mut v2_opaque: Option<HudBatch> = None;
        let reload_frame = if let Some((line, progress, stage)) = reload_checkpoint {
            self.shader_reload_overlay = None;
            self.shader_toggle_pending = false;
            let now = Instant::now();
            let frame =
                self.pack_reload
                    .as_mut()
                    .unwrap()
                    .overlay
                    .frame(now, progress, self.frame_ticks);
            let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
            let (style, logo) = Self::native_loading_overlay_brand(
                self.settings.file.bool("darkMojangStudiosBackground"),
                gui.width,
                gui.height,
                mod_api::LoadingOverlayPhase::Reload,
                frame.progress,
            );
            let overlay = &self.pack_reload.as_ref().unwrap().overlay;
            let v2_state = mod_api::ReloadOverlayState::new(
                mod_api::ReloadOverlayCause::ResourceReload,
                progress,
                style,
            )
            .with_stage(Some(stage))
            .with_timing(
                frame.progress,
                overlay.elapsed_ms(now),
                self.frame_ticks * 50.0,
                overlay.finishing_ms(now),
            );
            if let Some((batch, rep)) = self.try_reload_overlay_v2(size, v2_state, line) {
                let was_blocked = self.reload_overlay_shown();
                self.reload_overlay_v2_policy = Some(rep);
                self.reload_overlay_hidden = !rep.opaque && !rep.block_input;
                if !was_blocked && rep.block_input {
                    self.clear_held_inputs_for_overlay();
                }
                if rep.opaque {
                    v2_opaque = Some(batch);
                } else {
                    self.reload_overlay_draw = Some(batch);
                }
                None
            } else {
                let was_blocked = self.reload_overlay_shown();
                self.reload_overlay_v2_policy = None;
                let mut canceled = false;
                let mut draw = None;
                if mod_api::__private::listened(mod_api::HookId::ReloadOverlay) {
                    let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
                    self.native_reload_overlay(progress, stage, line, &mut batch, &mut canceled);
                    draw = canceled.then_some(batch);
                }
                self.reload_overlay_hidden = canceled;
                self.reload_overlay_draw = draw;
                if !was_blocked && !canceled {
                    // Input blocking resumed (from v1 cancel or a non-blocking v2 replacement):
                    // let go of what was pressed while it was live (`KeyMapping.releaseAll`).
                    self.clear_held_inputs_for_overlay();
                }
                (!canceled).then_some((frame, style, logo, String::new()))
            }
        } else if self.title.is_some() || self.screen != Screen::Playing || self.player.is_none() {
            // A menu hides the overlay, but the same build keeps running. Resume its
            // progress rather than starting the enter animation over on every Escape.
            if self.title.is_some() || self.player.is_none() || !self.shader_overlay_needed() {
                self.shader_reload_overlay = None;
            }
            self.reload_overlay_v2_policy = None;
            self.shader_toggle_pending = false;
            None
        } else {
            let shaders_loading = self.shader_toggle_pending || self.shader_overlay_needed();
            if shaders_loading
                && self
                    .shader_reload_overlay
                    .as_ref()
                    .is_none_or(|o| o.is_finished())
            {
                self.reload_overlay_v2_policy = None;
                let spec = self.reload_transition_spec().for_shader_compile();
                self.shader_reload_overlay = Some(
                    horizon_client::level_loading::ReloadOverlay::with_spec(spec),
                );
            }
            let now = Instant::now();
            let mut active = None;
            if let Some(overlay) = &mut self.shader_reload_overlay {
                if !shaders_loading
                    && !overlay.is_finished()
                    && (self.reload_overlay_v2_policy.is_some() || overlay.ready_to_finish(now))
                {
                    overlay.finish(now);
                }
                let complete = match self.reload_overlay_v2_policy {
                    Some(rep) => packs::v2_overlay_complete(overlay, now, rep),
                    None => overlay.complete(now),
                };
                if complete {
                    self.shader_reload_overlay = None;
                    self.reload_overlay_v2_policy = None;
                } else {
                    let (actual, line) = if shaders_loading {
                        shader_compile_status(
                            self.renderer.as_ref().and_then(Renderer::shader_job_counts),
                        )
                    } else {
                        (1.0, String::new())
                    };
                    let frame = overlay.frame(now, actual, self.frame_ticks);
                    self.shader_overlay_frame = shaders_loading;
                    active = Some((
                        frame,
                        actual,
                        line,
                        overlay.elapsed_ms(now),
                        overlay.finishing_ms(now),
                    ));
                }
            }
            if let Some((frame, actual, line, elapsed_ms, finishing_ms)) = active {
                let gui = Self::gui_metrics(size, self.settings.gui_scale_inputs());
                let (style, logo) = Self::native_loading_overlay_brand(
                    self.settings.file.bool("darkMojangStudiosBackground"),
                    gui.width,
                    gui.height,
                    mod_api::LoadingOverlayPhase::Startup,
                    frame.progress,
                );
                let v2_state = mod_api::ReloadOverlayState::new(
                    mod_api::ReloadOverlayCause::ShaderCompile,
                    actual,
                    style,
                )
                .with_timing(
                    frame.progress,
                    elapsed_ms,
                    self.frame_ticks * 50.0,
                    finishing_ms,
                );
                if let Some((batch, rep)) = self.try_reload_overlay_v2(size, v2_state, &line) {
                    let was_blocked = self.reload_overlay_shown();
                    self.reload_overlay_v2_policy = Some(rep);
                    if !was_blocked && rep.block_input {
                        self.clear_held_inputs_for_overlay();
                    }
                    if rep.opaque {
                        v2_opaque = Some(batch);
                    } else {
                        self.reload_overlay_draw = Some(batch);
                    }
                    None
                } else {
                    self.reload_overlay_v2_policy = None;
                    Some((frame, style, logo, line))
                }
            } else {
                None
            }
        };
        if self.shader_toggle_pending
            && (self.reload_overlay_v2_policy.is_some_and(|rep| {
                let elapsed = self
                    .shader_reload_overlay
                    .as_ref()
                    .map_or(350.0, |o| o.elapsed_ms(Instant::now()));
                packs::shader_toggle_v2_ready(rep, elapsed)
            }) || matches!(
                &reload_frame,
                Some((frame, style, _, _))
                    if frame.is_opaque(style)
                        || !matches!(
                            frame.phase,
                            horizon_client::level_loading::OverlayPhase::Enter { .. }
                        )
            ))
        {
            self.shader_toggle_pending = false;
            if self.title.is_none() && self.player.is_some() {
                self.tick_shader_pack_loading();
            }
        }
        (reload_frame, v2_opaque)
    }

    /// Takes `hud_batch` for this frame's HUD; the frame gives it back when it ends.
    pub(super) fn prepare_frame_hud(
        &mut self,
        size: [u32; 2],
        reload: Option<ReloadOverlayFrame>,
    ) -> HudBatch {
        let mut hud = std::mem::replace(&mut self.hud_batch, HudBatch::scratch([1, 1]));
        // A reload overlay draws this frame only, so neither reuse nor cache its batch.
        let transient_overlay = reload.is_some() || self.reload_overlay_draw.is_some();
        // Past a few hundred fps the HUD is the same batch frame after frame.
        if !transient_overlay && self.reuse_hud(&mut hud, size) {
            return hud;
        }
        self.screen_state.build.clear_drawn_widgets();
        self.screen_state.build.widget_render_canceled.set(false);
        horizon_client::spans::time("hud", || self.hud_into(size, &mut hud));
        if transient_overlay {
            self.screen_state.build.clear_drawn_widgets();
        }
        self.flush_ime(&mut hud);
        self.native_gui_render_post(&mut hud, self.ui.hide_gui, self.focused);
        // A mod hiding the reload overlay drew over this frame in
        // `reload_overlay`; its vertices ride on top of the HUD and screen.
        if let Some(mut draw) = self.reload_overlay_draw.take() {
            hud.append(&mut draw);
        }
        // Last, so no mod draws over the question or relabels its buttons.
        self.draw_session_join_prompt(&mut hud);
        // A loading overlay drawn below goes over it.
        self.session_join_shown(reload.is_some());
        if self.session_joins.asking() {
            // A controller's pointer belongs over it.
            self.draw_pad_over_hud(&mut hud);
        }
        self.resolve_inline_profiles(&hud.inline_profiles);
        if let Some((frame, style, logo, line)) = reload {
            frame.draw_with_line(&mut hud, &self.gui.atlas, &style, &logo, &line);
        }
        self.hud_built(&hud, size, !transient_overlay);
        hud
    }

    pub(super) fn frame_timing(&self) -> Option<horizon_client::gfx::pack_uniforms::FrameTiming> {
        self.screenshot_sequence
            .as_ref()
            .map(screenshot_sequence::Sequence::timing)
            .or_else(|| self.export.as_ref().map(export::Session::timing))
    }

    pub(super) fn draw_gui_only_frame(
        &mut self,
        hud: HudBatch,
        consume: impl FnOnce(&mut Renderer, &Frame<'_>) -> Result<bool>,
    ) -> Result<bool> {
        let mut frame = loading_frame(&hud);
        frame.title = false;
        frame.gui_only = true;
        frame.ticks = self.texture_clock();
        frame.glint_alpha = self.glint_frame.alpha;
        frame.glint_ticks = self.glint_frame.scroll_ticks();
        frame.pack.frame_timing = self.frame_timing();
        frame.menu_blur = self.menu_blur();
        let debug_passes = self.debug_lists_gpu_passes() || self.slowdown.times_passes();
        let renderer = self
            .renderer
            .as_mut()
            .expect("renderer checked before GUI preparation");
        configure_frame_timing(
            renderer,
            self.profile.gpu(),
            debug_passes,
            self.gpu_passes,
            self.gpu_pass_detail,
        );
        let result = consume(renderer, &frame);
        self.frame_drawn = matches!(result, Ok(true));
        self.hud_throttle.frame_ended(self.frame_drawn);
        drop(frame);
        self.hud_batch = hud;
        result
    }
}
