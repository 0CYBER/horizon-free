//! Frame presentation, scaled screenshots, overlay/HUD drawing, and frame readback helpers.

use super::*;

impl Renderer {
    /// Why the last frame was not drawn; `None` when it was (#19436).
    pub fn not_drawn(&self) -> Option<NotDrawn> {
        self.not_drawn
    }
    /// A frame's way out before it was drawn, named.
    pub(super) fn refuse(&mut self, why: NotDrawn) -> Result<bool> {
        self.refusal = Some(why);
        Ok(false)
    }
    /// The largest side of a texture the active device can allocate.
    pub fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }
    /// Whether the device's loss callback has fired. A surface reconfigure
    /// alone cannot restore resources belonging to a lost device.
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// The frame size of the pending `scaled` screenshot when it is larger than the
    /// window: the window's times the Resolution Scale (when above 100%) and
    /// `screenshot_quality`, cut down to what one texture and one readback buffer hold,
    /// and halved for each time it ran out of video memory.
    pub(super) fn screenshot_size(&self) -> Option<[u32; 2]> {
        let request = self.screenshot.as_ref()?;
        if !request.scaled || request.size.is_some() || self.suspended {
            return None;
        }
        let window = [self.config.width, self.config.height];
        let limits = self.device.limits();
        let factor = scaled_screenshot_factor(
            window,
            self.world_post.scale,
            self.screenshot_quality,
            limits.max_texture_dimension_2d,
            limits.max_buffer_size,
        ) / 2f32.powi(self.screenshot_halvings as i32);
        (factor > 1.0).then(|| window.map(|side| (side as f32 * factor) as u32))
    }
    /// Draws one frame at `size` into a texture of its own, for the pending screenshot:
    /// every pass sizes itself by `config`, which says `size` for this frame, the HUD
    /// keeps its layout at a larger scale, and the world is drawn at `size` (a Resolution
    /// Scale below 100% stays as low). The window keeps its last frame.
    pub(super) fn draw_scaled_frame(&mut self, frame: &Frame, size: [u32; 2]) -> Result<bool> {
        let window = [self.config.width, self.config.height];
        let mut config = self.config.clone();
        [config.width, config.height] = size;
        config.usage |= wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        // A frame the overlays draw on past 8 bits (the layered float frame), read
        // back through an 8-bit copy (`take_readback`). A 0.2 pack's float frame in SDR keeps
        // the swapchain's format here, which its picture finishes on (`Readback::finish`).
        if self.output.frame.overlay_format != config.format.remove_srgb_suffix() {
            config.format = self.output.frame.format;
            config.view_formats = vec![self.output.frame.format];
            config.usage |= wgpu::TextureUsages::TEXTURE_BINDING;
        }
        // The layered float frame keeps HDR: its world's light and HUD layer make the picture
        // (`Hdr::sdr_screenshot`), in HDR's own targets at `size`; it presents nothing, as the
        // swapchain is set aside. Other frames draw without HDR, into a target of their own.
        let output = self.output.scaled_screenshot();
        let layered = output.hdr_on();
        // Out of video memory (an invalid texture's view is a validation error):
        // tried again at half the size next frame; the window keeps its last one.
        let checks = GpuChecks::push(&self.device);
        let target = (!layered).then(|| Self::offscreen_target(&self.device, &config));
        let depth = Self::depth(&self.device, &config);
        if let Some(e) = checks.pop() {
            log::warn!(
                "Horizon renderer: no memory for a {}x{} screenshot ({e}); trying half the size",
                size[0],
                size[1]
            );
            self.screenshot_halvings += 1;
            return self.refuse(NotDrawn::ScreenshotNoMemory);
        }
        let scale = self.world_post.scale;
        self.world_post.scale = scale / scale.max(1.0);
        self.hud.zoom = size[0] as f32 / window[0] as f32;
        [self.config.width, self.config.height] = size;
        // Frame generation's present thread shows the window's frames, not this one: it stops,
        // and the window's next frame starts it again.
        self.frame_gen.stop();
        let surface = self.surface.take();
        let hdr = self.hdr.take_if(|_| !layered);
        let offscreen = std::mem::replace(&mut self.offscreen, target);
        let window_depth = self.depth.replace(depth);
        // The frame's own targets at `size` can run out of memory too.
        let drawn = frame_targets::in_screenshot(|| {
            self.draw_frame(frame, Some(GpuChecks::push(&self.device)), output)
        });
        self.depth = window_depth;
        self.offscreen = offscreen;
        match hdr {
            Some(hdr) => self.hdr = Some(hdr),
            // Not kept for the window, which makes its own at its size next frame.
            None => {
                if let Some(hdr) = &mut self.hdr {
                    hdr.release_targets();
                }
            }
        }
        self.surface = surface;
        [self.config.width, self.config.height] = window;
        self.hud.end_capture();
        self.world_post.scale = scale;
        drawn
    }

    pub(super) fn present_frame(&mut self, present: PresentFrame<'_, '_>) -> Result<bool> {
        let PresentFrame {
            frame,
            overlay,
            target_texture,
            view_target,
            mut encoder,
            mut copies,
            surface_frame,
            reconfigure,
            fg_frames,
            mut fg_made,
            checks,
            backstop,
            started,
            mut laps,
            world,
        } = present;
        let by_mod = fg_frames.as_ref().filter(|f| f.by_mod);
        // A 0.2 pack in SDR: its picture finishes on 8 bits before the hand, the camera overlays
        // and the HUD draw over it (`overlay_format`). With frame generation the finish lands
        // on its real frame, whose format is the surface's.
        let finished = (self.output.frame.overlay_format != self.output.frame.format)
            .then(|| {
                let image = surface_frame.as_ref().map(|f| &f.texture);
                image
                    .or(fg_frames.as_ref().map(|f| &f.real.texture))
                    .or(self.offscreen.as_ref())
            })
            .flatten()
            .and_then(|image| {
                let screenshot = self.screenshot.is_some();
                self.readback
                    .finish(&self.device, &mut encoder, image, screenshot)
            });
        let (mut target_texture, mut view_target, overlay_format) = match finished {
            Some(texture) => {
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.output.frame.overlay_format),
                    ..Default::default()
                });
                (texture, view, self.output.frame.overlay_format)
            }
            None => (target_texture, view_target, self.output.frame.format),
        };
        if let Some(frames) = by_mod {
            (self.frame_gen).keep_world(&mut encoder, &frames.real.texture);
        }
        let readback = self.draw_overlay(
            &mut encoder,
            frame,
            &mut view_target,
            &mut target_texture,
            &overlay,
        );
        if let Some(frames) = by_mod {
            fg_made = self.generate_by_mod(&mut encoder, frames);
        }
        if let Some(world) = &world {
            if world.culling
                && let Some(cull) = &mut self.cull
            {
                cull.end(&self.device, &mut encoder);
            }
            // GPU culling's counts once its world passes are done (phase 2's too).
            if let Some((serial, cpu)) = world.gpu_stats
                && let Some(gpu) = &mut self.gpu_culling
            {
                gpu.copy_stats(&mut encoder, serial, cpu);
            }
        }
        if let Some(timer) = &mut self.gpu_timer {
            timer.end(&self.device, &mut encoder, (&view_target, overlay_format));
        }
        laps.lap("r_passes");
        // The clipped picture for offscreen SDR presentation. Layered screenshots reconstruct
        // their SDR picture in take_readback without changing this or the HDR display targets.
        let sdr_texture = self
            .hdr
            .as_ref()
            .and_then(|h| h.hud())
            .cloned()
            .unwrap_or_else(|| target_texture.clone());
        // Under `HORIZON_FRAMEGEN_DEBUG=generated` a screenshot is the made frame.
        let shown_texture = match &fg_frames {
            Some(frames) if fg_made > 0 && frame_gen::generated_only() => &frames.made[0].texture,
            _ => &sdr_texture,
        };
        let readback = readback.or_else(|| {
            self.screenshot
                .take_if(|request| !frame.gui_only || request.size.is_none())
                .and_then(|request| self.take_readback(request, &mut encoder, shown_texture))
        });
        let export = self.encode_export(&mut encoder, shown_texture);
        if let Some(image) = surface_frame
            .as_ref()
            .map(|f| &f.texture)
            .or(self.offscreen.as_ref())
        {
            self.readback.present(&self.device, &mut encoder, image);
        }
        // With frame generation on a window, its real frame.
        let shown = surface_frame.as_ref().map(|f| &f.texture);
        let shown = shown.or(fg_frames
            .as_ref()
            .filter(|_| self.surface.is_some())
            .map(|f| &f.real.texture));
        match (&self.hdr, shown) {
            (Some(hdr), Some(texture)) => hdr.present_staged(
                &mut self.uploads,
                &mut encoder,
                texture,
                self.own_timing.as_mut(),
            ),
            // Offscreen nothing shows HDR: the target gets the frame as SDR shows it, for
            // splitscreen's compositor.
            (Some(_), None) => {
                if let Some(image) = &self.offscreen {
                    self.readback
                        .draw_onto(&self.device, &mut encoder, &sdr_texture, image);
                }
            }
            (None, _) => {}
        }
        // With HDR on, a full-frame screenshot gets an HDR10 copy beside it.
        let hdr_readback = readback
            .as_ref()
            .filter(|(request, _)| request.size.is_none())
            .zip(self.hdr.as_ref())
            .and_then(|(_, hdr)| {
                let texture = hdr.capture(&self.device, &self.queue, &mut encoder)?;
                let size = [self.config.width, self.config.height];
                Some(copy_frame(&self.device, &mut encoder, &texture, size))
            });
        if let Some(backstop) = backstop {
            let (memory, validation) = backstop.errors();
            if frame_targets::frame_lost(memory, validation) {
                self.discard_export(export);
                return self.abandon_frame(frame_targets::Abandoned {
                    encoder: None,
                    copies,
                    surface: surface_frame,
                    generated: fg_frames,
                    screenshot: readback.map(|(request, _)| request),
                    backstop: None,
                });
            }
        }
        // After everything the frame makes and its scopes' verdict: a frame given up drops its
        // encoder, and the belt's chunks would not come back from it.
        self.uploads.finish(&encoder);
        let first_frame = self.first_frame == FirstFrame::Submit;
        // Finished, submitted and presented on the submit thread when nothing after the
        // submission needs this one: screenshots' readbacks, the error scopes (one per
        // thread), the first frame's startup log, VSync's frame callback, a reconfigure.
        // Frame generation presents its own frames (`frame_gen.present` below).
        // A `screenshot-sequence` frame is submitted here, so it can wait for it to
        // finish.
        // Background screenshots read back on an earlier frame are collected on every frame:
        // below, a frame without a readback of its own goes to the submit thread and returns
        // before the collection after the submission, so a finished screenshot waited for the
        // next screenshot's frame (#19213).
        if self.screenshot_result.is_none() {
            self.screenshot_result = self.screenshot_readbacks.poll();
        }
        if let Some(probe) = &self.latency_probe
            && let Some(input) = self.input_read.take()
        {
            probe.frame(&encoder, input);
        }
        // What an external upscaler runs ahead of the encoder's rest.
        let mut head = self.world_post.take_head();
        let (encoder, surface_frame, after) = if export.is_none()
            && readback.is_none()
            && !self.cube.has_drawn()
            && frame.pack.frame_timing.is_none()
            && fg_frames.is_none()
            && hdr_readback.is_none()
            && checks.is_none()
            && !first_frame
            && !reconfigure
            && self.hdr_marker.is_none()
            && (surface_frame.is_none() || self.config.present_mode != wgpu::PresentMode::Fifo)
        {
            let offscreen = surface_frame.is_none();
            // Occlusion culling's results, GPU culling's statistics and a shader pack's centre
            // depth are read back as soon as the frame is submitted, as here.
            let culling = self.after_submit();
            let center = match &mut self.pack_post {
                Some((_, Some(post))) => post.submitted(),
                _ => None,
            };
            let after = (culling.is_some() || center.is_some()).then(|| {
                Box::new(move || {
                    if let Some(read) = culling {
                        read();
                    }
                    if let Some(read) = center {
                        read();
                    }
                }) as submit::AfterSubmit
            });
            let job = submit::Job {
                head: std::mem::take(&mut head),
                encoder,
                surface: surface_frame,
                after,
            };
            // The section copies are submitted ahead of the frame on the submit thread.
            match self
                .queue
                .submit_frame(job, copies.take(), Some(&self.device))
            {
                Ok(()) => {
                    self.deferred = Some(offscreen || self.unpaced());
                    self.handed_off = true;
                    self.handed_patches.clone_from(&frame.hud.patches);
                    // The frame's waits for the previous one on the submit thread.
                    self.last_wait += self.queue.take_waited();
                    self.last_encode = started.elapsed().saturating_sub(self.last_wait);
                    self.restore_drawn_world(world);
                    // no face was drawn in this frame (`has_drawn`): reads those drawn before
                    self.cube_submitted();
                    if self.early_wait.on() {
                        let landing = Instant::now();
                        self.land_frame();
                        self.last_wait += landing.elapsed();
                        // Inside the landing's time already.
                        self.queue.take_waited();
                    }
                    return Ok(true);
                }
                Err((back, first)) => {
                    copies = first;
                    head = back.head;
                    (back.encoder, back.surface, back.after)
                }
            }
        } else {
            (encoder, surface_frame, None)
        };
        // Finishing the commands can run out of memory too (#13624); a screenshot's frame has
        // its own scopes (`checks`) still open.
        let finishing = checks.is_none().then(|| GpuChecks::push(&self.device));
        let commands = crate::spans::time("encode", || encoder.finish());
        if let Some(finishing) = finishing {
            let (memory, validation) = finishing.errors();
            if frame_targets::frame_lost(memory, validation) {
                self.discard_export(export);
                // The belt's chunks closed on the dropped commands are freed, not recalled.
                // Readbacks taken for the submit thread start all the same, as there: one
                // never started would hold its slot for good.
                if let Some(read) = after {
                    read();
                }
                return self.abandon_frame(frame_targets::Abandoned {
                    encoder: None,
                    copies,
                    surface: surface_frame,
                    generated: fg_frames,
                    screenshot: readback.map(|(request, _)| request),
                    backstop: None,
                });
            }
        }
        if first_frame {
            startup_step(format_args!("submitting the first frame"));
            self.first_frame = FirstFrame::Drawn;
        }
        let submission = crate::spans::time("submit", || {
            self.queue
                .submit(copies.into_iter().chain(head).chain([commands]))
        });
        let export_result = export.transpose().and_then(|copy| match copy {
            Some(copy) => self
                .frame_export
                .as_ref()
                .unwrap()
                .submitted(copy, submission.clone()),
            None => Ok(()),
        });
        if let Some(read) = after.or_else(|| self.after_submit()) {
            read();
        }
        self.cube_submitted();
        if let Some(timer) = &mut self.gpu_timer {
            timer.submitted(&self.queue);
            timer.collect(&self.device, &mut self.gpu_times);
        }
        self.pack_timing_submitted();
        if let Some(timer) = &mut self.own_timing {
            timer.submitted(&self.queue);
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            let read = post.submitted();
            let copied_depth = read.is_some();
            if let Some(read) = read {
                read();
            }
            if self.frame_export.is_some() && copied_depth {
                post.await_export_center_depth();
            }
        }
        if checks.is_none() {
            self.given_up = 0;
        }
        let screenshot = checks.is_some();
        let failed = checks.and_then(GpuChecks::pop);
        // A pack's image or storage buffer of a size of its own, made in this frame without
        // scopes of its own, stays invalid where the frame's scopes failed (#13624).
        if screenshot && let Some((_, Some(post))) = &mut self.pack_post {
            post.screenshot_checked(failed.is_some());
        }
        let accepted = failed.is_none();
        if !accepted {
            self.refusal = Some(NotDrawn::ScreenshotNoMemory);
            // A scaled screenshot's encoder hit a GPU error and may have been rejected:
            // invalidate incremental caches and re-upload on the next frame.
            self.frame_lost = true;
            // The block pipelines and instance buffer have their own error scopes.
            // The skull draws may have been made under the screenshot's scopes.
            self.skull_draws = None;
            if let Some(vis) = &mut self.visbuf {
                vis.forget();
            }
            if let Some(mesh_terrain) = &mut self.mesh_terrain {
                mesh_terrain.forget_uploads();
            }
        }
        if let Some((request, buffer)) = readback {
            // Out of memory on the way: the PNG would be black; taken again at half the size.
            if let Some(e) = failed {
                log::warn!(
                    "Horizon renderer: a {}x{} screenshot failed ({e}); trying half the size",
                    self.config.width,
                    self.config.height
                );
                self.screenshot_halvings += 1;
                self.screenshot = Some(request);
            } else {
                self.screenshot_halvings = 0;
                let reader = screenshot_readback::Reader {
                    device: self.device.clone(),
                    config: self.config.clone(),
                    submission: submission.clone(),
                };
                if request.background {
                    if let Err(error) =
                        self.screenshot_readbacks
                            .start(reader, request, buffer, hdr_readback)
                    {
                        self.screenshot_result = Some(Err(error.to_string()));
                    }
                } else {
                    self.screenshot_result = Some(
                        reader
                            .read_screenshot(&request, &buffer, hdr_readback.as_ref())
                            .map_err(|e| e.to_string()),
                    );
                }
            }
        }
        if self.screenshot_result.is_none() {
            self.screenshot_result = self.screenshot_readbacks.poll();
        }
        // The frame's own waits for the submit thread (its queue writes and passes).
        self.last_wait += self.queue.take_waited();
        let present = Instant::now();
        if let Some(surface_frame) = surface_frame {
            self.pre_present();
            if first_frame {
                startup_step(format_args!("presenting the first frame"));
                device::log_presenting(&self.instance, &self.info, self.config.present_mode);
            }
            self.queue.present(surface_frame);
            if self.hdr.is_some()
                && let Some(marker) = self.hdr_marker.take()
            {
                let _ = std::fs::remove_file(marker);
                log::info!("Horizon renderer: HDR output presented its first frame");
            }
            if reconfigure {
                self.configure_surface();
            }
        } else if let Some(frames) = fg_frames {
            self.present_generated(frames, fg_made, submission.clone());
        }
        if self.surface.is_none() || self.unpaced() {
            // No swapchain paces these frames: keep two on the GPU at most.
            if let Some(submission) = submission {
                self.in_flight.push_back(submission);
            }
            if !self.paced_elsewhere {
                self.wait_in_flight();
            }
        }
        self.last_wait += present.elapsed();
        // Inside the present's time already.
        self.queue.take_waited();
        self.last_encode = started.elapsed().saturating_sub(self.last_wait);
        let _ = self.started;
        self.restore_drawn_world(world);
        export_result.map(|()| accepted)
    }

    pub(super) fn restore_drawn_world(&mut self, world: Option<DrawnWorld>) {
        if let Some(world) = world {
            self.visible = world.visible;
            self.visible_lods = world.visible_lods;
            self.shadow_lods = world.shadow_lods;
            self.shadow_visible = world.shadow_visible;
        }
    }

    /// Draws `range` of the HUD batch, blurring at each [`HudBatch::blur_region`] in it what
    /// was drawn before it.
    ///
    /// [`HudBatch::blur_region`]: crate::hud::HudBatch::blur_region
    pub(super) fn draw_hud_range(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surfaces: &HudSurfaces<'_>,
        range: std::ops::Range<u32>,
        mut timing: Option<&mut pack_timing::PassTiming>,
    ) {
        let hud = surfaces.hud;
        let size = [self.config.width, self.config.height];
        let mut drawn = range.start;
        for (run, strength) in hud.blur_regions(range.clone()) {
            self.hud.draw_range(
                encoder,
                surfaces.hud_target,
                surfaces.coverage,
                self.depth.as_ref().expect(WINDOW_DEPTH),
                hud,
                size,
                drawn..run.start,
                timing.as_deref_mut(),
            );
            drawn = run.end;
            if !self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) {
                continue;
            }
            let (vertices, zoom) = self.hud.prepared_vertices();
            let pixels_per_gui = hud.scale * zoom;
            let bounds = hud.vertices[run.start as usize..run.end as usize]
                .iter()
                .fold(
                    [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
                    |[x0, y0, x1, y1], v| {
                        let [x, y] = v.pos.map(|p| p * pixels_per_gui);
                        [x0.min(x), y0.min(y), x1.max(x), y1.max(y)]
                    },
                );
            // An offscreen region cannot affect a pixel, so do not composite or allocate.
            if bounds[2] <= 0.0
                || bounds[3] <= 0.0
                || bounds[0] >= size[0] as f32
                || bounds[1] >= size[1] as f32
            {
                continue;
            }
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let blur = self
                .region_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            // No room for the targets (#13624): the panel draws over a sharp frame.
            if !blur.ready(device, size) {
                continue;
            }
            let region = crate::menu_blur::Region {
                target: surfaces.view_target,
                size,
                bounds,
                strength,
                vertices,
                range: run,
                pixels_per_gui,
            };
            match self.hdr.as_ref().filter(|_| surfaces.layered) {
                // As the menu blur: the picture so far, the HUD over the world's light,
                // becomes the world, and the HUD starts again over it.
                Some(hdr) => {
                    let (_, source) = blur.source(device, size);
                    hdr.composite(encoder, &source, timing.as_deref_mut());
                    blur.copy_source(device, &self.queue, encoder, surfaces.view_target, size);
                    blur.region(device, &self.queue, encoder, &region, timing.as_deref_mut());
                    hdr.hud_backdrop(encoder, timing.as_deref_mut());
                    if let Some(view) = surfaces.coverage {
                        hud_coverage::clear(encoder, view);
                    }
                }
                None => {
                    blur.copy_region(device, encoder, surfaces.target_texture, &region);
                    blur.region(device, &self.queue, encoder, &region, timing.as_deref_mut());
                }
            }
        }
        self.hud.draw_range(
            encoder,
            surfaces.hud_target,
            surfaces.coverage,
            self.depth.as_ref().expect(WINDOW_DEPTH),
            hud,
            size,
            drawn..range.end,
            timing,
        );
    }
    /// The world's depth for the post chains: the window's, or 4x MSAA's resolved one where it
    /// drew at the window's size (100% scale); a smaller one doesn't fit the frame.
    pub(super) fn post_depth(&self, overlay: &Overlay) -> Option<&wgpu::TextureView> {
        if overlay.world_depth {
            return Some(self.depth.as_ref().expect(WINDOW_DEPTH));
        }
        self.world_post
            .depth_at([self.config.width, self.config.height])
            .filter(|_| overlay.msaa_depth)
    }

    /// Runs a resource pack's own `entity_outline` chain over the world and the silhouettes.
    /// Returns false while it compiles, or when it failed to.
    pub(super) fn pack_outline(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        (target_texture, view_target): (&wgpu::Texture, &wgpu::TextureView),
        overlay: &Overlay,
        mut timing: Option<&mut pack_timing::PassTiming>,
    ) -> bool {
        let mut post = self
            .post_effects
            .take()
            .unwrap_or_else(|| crate::post_chain::PostEffects::new(&self.device));
        post.preload(
            &self.device,
            &self.queue,
            frame.post_effects.root,
            std::iter::once(crate::post_chain::OUTLINE).chain(crate::spectator_shaders::chains()),
            frame.post_effects.extras,
            target_texture.format(),
        );
        let outline = self.entity_outline.silhouettes(
            encoder,
            &self.entity_group,
            &self.indices,
            &self.entity_buffer,
            timing.as_deref_mut(),
        );
        let ran = outline.is_some_and(|outline| {
            post.apply_outline(
                &self.device,
                &self.queue,
                encoder,
                (target_texture, view_target),
                [self.config.width, self.config.height],
                self.post_depth(overlay),
                outline,
                &frame.post_effects,
                timing,
            )
        });
        self.post_effects = Some(post);
        ran
    }
    /// What draws over the world, on the real frame and frame generation's made one:
    /// the hand, entity outlines, post effects, screen effects, the debug crosshair and
    /// the HUD. Returns the world icon's readback, taken on the real frame.
    pub(super) fn draw_overlay(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        view_target: &mut wgpu::TextureView,
        target_texture: &mut wgpu::Texture,
        overlay: &Overlay,
    ) -> Option<(ScreenshotRequest, wgpu::Buffer)> {
        // Horizon's own pass timings (#5887) time the real frame's overlay only: a made frame's
        // would count the same passes twice.
        let mut timing = if overlay.real {
            self.own_timing.take()
        } else {
            None
        };
        // HDR output's layered frame takes the hand and the camera overlays as light, with the
        // world (`Hdr::layered`).
        let layered = self.hdr.as_ref().is_some_and(|h| h.layered());
        let world = !frame.title && !frame.gui_only;
        if let Some(hdr) = &self.hdr {
            hdr.begin_staged(&mut self.uploads, encoder, world);
        }
        // LevelRenderer.render: a pack's `entity_outline` chain, after the main pass and before
        // the hand. Until it has compiled, vanilla's own draws below.
        let packed_outline = world
            && target_texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
            && overlay.pack_outline
            && self.pack_outline(
                encoder,
                frame,
                (target_texture, view_target),
                overlay,
                timing.as_mut(),
            );
        if overlay.hand_quads > 0 {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: view_target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("First-person hand"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Hand")),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: self.depth.as_ref().expect(WINDOW_DEPTH),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: hand_depth_store(layered),
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let own = self.overlay_hand.as_ref().unwrap_or(&self.entity_pipeline);
            let stage = (self.external.as_deref())
                .filter(|_| overlay.stage_hand)
                .and_then(|n| n.entity_layers());
            let stage = stage.and_then(|l| l.hand(self.output.frame.overlay_format));
            external::set_entity_pipeline(&mut pass, stage, own, false, self.entity_quads.group());
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            let shade = stage
                .is_none()
                .then_some((own, hand_pipelines::Target::Overlay));
            self.draw_hand_runs(
                &mut pass,
                overlay.hand_quads,
                overlay.first_hand_vertex,
                shade,
            );
        }
        // A native mod's turn after the hand, on the real frame only.
        if overlay.real && world && native_render::hand_drawn_hooked() {
            native_render::hand_drawn(&mut native_render::HandDrawn {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut *encoder,
                color: target_texture,
                color_view: view_target,
                color_format: self.output.frame.overlay_format,
                size: [self.config.width, self.config.height],
                hand: if overlay.hand_drawn { frame.hand } else { &[] },
                view_proj: overlay.hand_view_proj,
                camera: frame.camera,
                atlas: self.hud.atlas_texture.as_ref(),
                quad_indices: &self.indices,
            });
        }
        // GameRenderer.render: LevelRenderer.blitEntityOutline after the level and the hand.
        if !frame.gui_only {
            self.entity_outline.draw(
                encoder,
                view_target,
                &self.entity_group,
                &self.indices,
                &self.entity_buffer,
                (self.post_effects.as_ref())
                    .filter(|_| packed_outline)
                    .and_then(|post| Some((&self.device, post.outline()?))),
                timing.as_mut(),
            );
        }
        // The world icon grabs here: after the level and the hand, before
        // the effects and the HUD draw over them (`tryTakeScreenshotIfNeeded`
        // runs right after `renderLevel`).
        let readback = self
            .screenshot
            .take_if(|request| !frame.gui_only && overlay.real && request.size.is_some())
            .and_then(|request| self.take_readback(request, encoder, target_texture));
        // GameRenderer.render: applyPostEffects, after the level and before the GUI.
        if world
            && !frame.post_effects.effects.is_empty()
            && target_texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
        {
            let device = &self.device;
            let mut post = self
                .post_effects
                .take()
                .unwrap_or_else(|| crate::post_chain::PostEffects::new(device));
            // The chains a spectated mob applies compile in the background from the
            // first frame in a world, not in the frame that first needs one.
            post.preload(
                &self.device,
                &self.queue,
                frame.post_effects.root,
                crate::spectator_shaders::chains(),
                frame.post_effects.extras,
                target_texture.format(),
            );
            let window = [self.config.width, self.config.height];
            post.apply(
                &self.device,
                &self.queue,
                encoder,
                target_texture,
                view_target,
                window,
                self.post_depth(overlay),
                &frame.post_effects,
                timing.as_mut(),
            );
            self.post_effects = Some(post);
        }
        // The layered frame's light eases into the peak, before the camera overlays draw on it,
        // unless a 0.2 pack's own `[tonemap]` did. `tonemap` swaps the ping-pong frame targets,
        // so refresh both handles for every subsequent pass and caller.
        let pack_tonemap = self.executor.is_some_and(|c| c.tone_curve);
        if horizon_tone_curve(layered, world, pack_tonemap)
            && let Some(hdr) = &mut self.hdr
            && let Some((texture, view)) = hdr.tonemap(encoder, timing.as_mut())
        {
            *target_texture = texture;
            *view_target = view;
        }
        if !frame.screen.is_empty() {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: view_target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Screen effects"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Screen effects")),
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.screen_buffer.slice(..));
            for (i, quad) in frame.screen.iter().enumerate() {
                if quad.water
                    && let Some(water) = &self.core_water
                {
                    water.draw(&mut pass);
                    pass.set_bind_group(0, &self.entity_group, &[]);
                    pass.set_vertex_buffer(0, self.screen_buffer.slice(..));
                    continue;
                }
                let pipeline = quad.blend as usize * 4 + (quad.sampling & 3) as usize;
                pass.set_pipeline(&self.screen_pipelines[pipeline]);
                pass.draw_indexed(0..6, (i * 4) as i32, 0..1);
            }
        }
        if let Some(hdr) = &self.hdr {
            hdr.hud_backdrop(encoder, timing.as_mut());
        }
        // What the HUD and menus draw on: the layered frame's HUD target, else the frame.
        let hud = self
            .hdr
            .as_ref()
            .and_then(|h| h.hud())
            .map(|t| t.create_view(&Default::default()));
        let hud_target = hud.as_ref().unwrap_or(view_target);
        let coverage = self.hdr.as_ref().and_then(|h| h.coverage_view());
        if let Some(view) = &coverage {
            hud_coverage::clear(encoder, view);
        }
        // GameRenderer.render3dHud: the debug crosshair after the hand and
        // the screen effects.
        if overlay.crosshair > 0 {
            let mut attachments: [Option<wgpu::RenderPassColorAttachment<'_>>; 2] = [
                Some(wgpu::RenderPassColorAttachment {
                    view: hud_target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                }),
                None,
            ];
            let attachment_len = if let Some(view) = &coverage {
                attachments[1] = Some(hud_coverage::attachment(view));
                2
            } else {
                1
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d crosshair"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Crosshair")),
                color_attachments: &attachments[..attachment_len],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: self.depth.as_ref().expect(WINDOW_DEPTH),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(match &coverage {
                Some(_) => self.debug_crosshair.as_ref().unwrap(),
                None => self
                    .overlay_crosshair
                    .as_ref()
                    .unwrap_or(&self.debug_lines_on_top),
            });
            pass.set_bind_group(0, &self.crosshair_group, &[]);
            pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
            let first = overlay.first_crosshair;
            pass.draw(0..4, first..first + overlay.crosshair);
        }
        let wants_blur = frame
            .menu_blur
            .filter(|_| self.config.usage.contains(wgpu::TextureUsages::COPY_SRC));
        // Without the room for its targets (#13624) the menu draws over the frame unblurred;
        // the next screen that blurs tries again.
        let mut menu_blur = wants_blur;
        if menu_blur.is_some() {
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let size = [self.config.width, self.config.height];
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            if !blur.ready(device, size) {
                menu_blur = None;
            }
        }
        let blur_at = menu_blur.map_or(0, |_| frame.hud.blur_at);
        let surfaces = HudSurfaces {
            hud: frame.hud,
            hud_target,
            coverage: coverage.as_ref(),
            view_target,
            target_texture,
            layered,
        };
        if let Some(blur) = &mut self.region_blur {
            blur.begin_regions();
        }
        self.draw_hud_range(encoder, &surfaces, 0..blur_at, timing.as_mut());
        if let Some(radius) = menu_blur {
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            let size = [self.config.width, self.config.height];
            match self.hdr.as_ref().filter(|_| layered) {
                // The blur keeps light above white: it blurs the picture so far, the HUD over
                // the world's light, which becomes the world the menu draws over.
                Some(hdr) => {
                    let (_, source) = blur.source(device, size);
                    hdr.composite(encoder, &source, timing.as_mut());
                    blur.blur(
                        device,
                        &self.queue,
                        encoder,
                        view_target,
                        size,
                        radius,
                        timing.as_mut(),
                    );
                    hdr.hud_backdrop(encoder, timing.as_mut());
                }
                None => blur.apply(
                    device,
                    &self.queue,
                    encoder,
                    target_texture,
                    view_target,
                    size,
                    radius,
                    timing.as_mut(),
                ),
            }
            if let Some(view) = &coverage {
                hud_coverage::clear(encoder, view);
            }
        } else if wants_blur.is_none()
            && let Some(blur) = &mut self.menu_blur
        {
            blur.release();
        }
        if frame.hud.blur_regions(0..u32::MAX).next().is_none()
            && let Some(blur) = &mut self.region_blur
        {
            blur.release();
        }
        let rest = blur_at..frame.hud.vertices.len() as u32;
        self.draw_hud_range(encoder, &surfaces, rest, timing.as_mut());
        if overlay.real {
            self.own_timing = timing;
        }
        readback
    }
}

/// Whether the blur is slow enough on this adapter to run at half size (`menu_blur`).
pub(super) fn blur_at_half_size(info: &wgpu::AdapterInfo) -> bool {
    is_software(info.device_type)
        || (info.device_type == wgpu::DeviceType::IntegratedGpu
            && !(info.backend == wgpu::Backend::Metal && info.name.starts_with("Apple")))
}

/// How many times the window's size a scaled screenshot is: the Resolution Scale
/// `world_scale` when above 1, times `quality`, as far as a side fits in
/// `max_side` pixels and the readback in `max_buffer` bytes.
pub(super) fn scaled_screenshot_factor(
    [width, height]: [u32; 2],
    world_scale: f32,
    quality: u32,
    max_side: u32,
    max_buffer: u64,
) -> f32 {
    let wanted = world_scale.max(1.0) * quality.max(1) as f32;
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let side = f64::from(max_side) / w.max(h);
    // padded_row(w * f) * h * f <= (4 * w * f + 256) * h * f <= max_buffer.
    let (a, b) = (4.0 * w * h, 256.0 * h);
    let buffer = ((b * b + 4.0 * a * max_buffer as f64).sqrt() - b) / (2.0 * a);
    wanted.min(side.min(buffer) as f32)
}
/// Bytes per row of a `width`-pixel frame read back at 4 bytes a pixel.
pub(super) fn padded_row(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}
/// Encodes the copy of `texture`'s `size` pixels into a mappable buffer.
pub(crate) fn copy_frame(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    [width, height]: [u32; 2],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Horizon screenshot"),
        size: u64::from(padded_row(width)) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    copy_frame_into(encoder, texture, &buffer, [width, height]);
    buffer
}

pub(super) fn copy_frame_into(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
    [width, height]: [u32; 2],
) {
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row(width)),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}
/// `screenshots/2026-10-28_12.00.00.png` -> `screenshots/2026-10-28_12.00.00-hdr.png`.
pub(super) fn hdr_screenshot_path(path: &std::path::Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem}-hdr.png"))
}
/// `Rgb10a2Unorm` pixels as 16-bit RGB, big-endian as PNG stores it: each 10-bit value
/// with its top bits repeated below, so 0 stays 0 and 1023 becomes 65535.
pub(super) fn hdr10_to_rgb16(pixels: &[[u8; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 6);
    for &px in pixels {
        let v = u32::from_le_bytes(px);
        for shift in [0, 10, 20] {
            let c = (v >> shift & 0x3ff) as u16;
            out.extend_from_slice(&(c << 6 | c >> 4).to_be_bytes());
        }
    }
    out
}
/// Centre-crop the frame to a square and average it down to `size`.
pub(crate) fn square_downscale(pixels: &[u8], width: u32, height: u32, size: [u32; 2]) -> Vec<u8> {
    let (side, cx, cy) = if width > height {
        (height, (width - height) / 2, 0)
    } else {
        (width, 0, (height - width) / 2)
    };
    let [tw, th] = size;
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let y0 = cy + ty * side / th;
        let y1 = cy + (ty + 1) * side / th;
        for tx in 0..tw {
            let x0 = cx + tx * side / tw;
            let x1 = cx + (tx + 1) * side / tw;
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = ((y * width + x) * 4) as usize;
                    r += u32::from(pixels[p]);
                    g += u32::from(pixels[p + 1]);
                    b += u32::from(pixels[p + 2]);
                }
            }
            let count = (x1 - x0) * (y1 - y0);
            let o = ((ty * tw + tx) * 4) as usize;
            out[o..o + 4].copy_from_slice(&[
                (r / count) as u8,
                (g / count) as u8,
                (b / count) as u8,
                255,
            ]);
        }
    }
    out
}
