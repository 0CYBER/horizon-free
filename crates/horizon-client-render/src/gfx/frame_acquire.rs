//! Acquire the frame's image and error scopes before recording any world or GUI passes.

use super::*;
use std::ops::ControlFlow;

/// The acquired image, commands and scopes travel together until submission or abandonment.
/// Section copies still have to be submitted when the frame itself is abandoned.
pub(super) struct Acquired {
    pub(super) laps: crate::spans::Laps,
    pub(super) started: Instant,
    /// Keep the mod's request for the motion input, even if the present thread falls back.
    pub(super) by_mod: bool,
    pub(super) fg_frames: Option<frame_gen::Frames>,
    pub(super) surface_frame: Option<wgpu::SurfaceTexture>,
    pub(super) reconfigure: bool,
    pub(super) backstop: Option<GpuChecks>,
    pub(super) size: [u32; 2],
    pub(super) target_texture: wgpu::Texture,
    pub(super) copies: Option<wgpu::CommandBuffer>,
    pub(super) encoder: wgpu::CommandEncoder,
}

struct Generation {
    enabled: bool,
    by_mod: bool,
}

impl Renderer {
    pub(super) fn acquire_frame(
        &mut self,
        frame: &Frame,
        screenshot: bool,
    ) -> Result<ControlFlow<NotDrawn, Acquired>> {
        // Its steps as spans (HORIZON_SPIKES): each lap names the step that just ended.
        let mut laps = crate::spans::laps();
        let landed = self.settle_previous_frame();
        self.prepare_frame_layout(frame);
        if let Err(why) = self.reserve_frame_targets(frame, screenshot) {
            return Ok(ControlFlow::Break(why));
        }
        let started = Instant::now();
        if self.first_frame == FirstFrame::Acquire {
            // Once: a minimized window acquires nothing for a while.
            startup_step(format_args!("acquiring the first frame"));
            self.first_frame = FirstFrame::Submit;
        }
        if (self.surface_unconfigured || (cfg!(windows) && self.configure_failed))
            && let Some(surface) = &self.surface
        {
            // Acquiring from it would panic: configure it again, or skip the
            // frame. A lost device never configures it.
            if self.device_lost.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("the graphics device was lost".into());
            }
            self.frame_gen.stop_to_configure();
            if self.frame_gen.surface_busy() {
                return Ok(ControlFlow::Break(NotDrawn::AcquireTimeout));
            }
            if Self::configure(
                &self.device,
                surface,
                &self.surface_config(),
                self.hdr.as_ref(),
                self.on_wayland(),
                &self.device_lost,
            )
            .is_err()
            {
                if cfg!(windows) && !self.device_lost() {
                    let previous = self.surface_retry;
                    self.surface_retry = previous.failed(Instant::now(), self.surface_drawable());
                    if self.surface_recovery_failed() {
                        return Err("the replacement window surface could not be configured".into());
                    }
                    if matches!(previous, SurfaceRetry::Original(_))
                        && matches!(self.surface_retry, SurfaceRetry::Replacement(_))
                    {
                        self.recreate_surface()
                            .inspect_err(|_| self.surface_retry = SurfaceRetry::Failed)?;
                    }
                }
                return Ok(ControlFlow::Break(NotDrawn::Unconfigured));
            }
            self.surface_configured();
        }
        laps.lap("r_prepare");
        let generation = self.prepare_generation(frame);
        // Waits for the submit thread since the last frame's present (this frame's uploads).
        let queued = self.queue.take_waited();
        let acquire = Instant::now();
        // Its frames and world target are made here, before the frame is drawn: without the room
        // for them (#13624) whoever makes them is off until the surface is configured again.
        let fg_frames = if generation.enabled {
            self.generated_frames(generation.by_mod)
        } else {
            None
        };
        // A timed-out present may need the window loop to run. Never acquire
        // concurrently with it, even on the first frame of the fallback.
        if self.frame_gen.surface_busy() {
            return Ok(ControlFlow::Break(NotDrawn::AcquireTimeout));
        }
        // The present thread failed: this frame acquires as without frame generation.
        let fg = fg_frames.is_some();
        let acquired = if fg {
            None
        } else {
            let asked = Instant::now();
            let acquired = self.surface.as_ref().map(|s| s.get_current_texture());
            // With VSync it waits for the display; OpenGL does that in the present instead.
            if !self.unpaced() && self.info.backend != wgpu::Backend::Gl {
                self.blocked += asked.elapsed();
            }
            acquired
        };
        self.last_wait = landed + queued + acquire.elapsed();
        // Inside the acquire's time already.
        self.queue.take_waited();
        let (surface_frame, reconfigure) = match acquired {
            None => (None, false),
            Some(wgpu::CurrentSurfaceTexture::Success(f)) => (Some(f), false),
            Some(wgpu::CurrentSurfaceTexture::Suboptimal(f)) => (Some(f), true),
            Some(wgpu::CurrentSurfaceTexture::Timeout) => {
                return Ok(ControlFlow::Break(NotDrawn::AcquireTimeout));
            }
            Some(wgpu::CurrentSurfaceTexture::Occluded) => {
                return Ok(ControlFlow::Break(NotDrawn::Occluded));
            }
            Some(wgpu::CurrentSurfaceTexture::Outdated) => {
                self.configure_surface();
                return Ok(ControlFlow::Break(NotDrawn::Outdated));
            }
            Some(wgpu::CurrentSurfaceTexture::Lost) => {
                self.recreate_surface()?;
                return Ok(ControlFlow::Break(NotDrawn::Lost));
            }
            Some(wgpu::CurrentSurfaceTexture::Validation) => {
                // Acquire caught a validation error: the swapchain cannot be
                // used as configured (wgpu reports a configuration raced with
                // a submission this way). Give it a fresh configuration like
                // an Outdated one, and once that has not helped, reattach the
                // window like a Lost one — a fullscreen loading screen then
                // skips frames instead of failing every one of them.
                if self.acquire_validation_failures == 0 {
                    self.configure_surface();
                } else {
                    self.recreate_surface()?;
                }
                self.acquire_validation_failures =
                    self.acquire_validation_failures.saturating_add(1);
                return Ok(ControlFlow::Break(NotDrawn::Validation));
            }
        };
        if surface_frame.is_some() {
            self.acquire_validation_failures = 0;
            self.frame_gen.paused = false;
        }
        // A window frame's own scopes, read before its commands are finished (`frame_lost`):
        // where something no fallback of its own covers runs out of memory (#13624), the frame
        // is given up rather than submitted with what failed. Native error scopes resolve at
        // once.
        let backstop = (!screenshot).then(|| GpuChecks::push(&self.device));
        let size = [self.config.width, self.config.height];
        let target_texture = self.frame_image(surface_frame.as_ref(), fg_frames.as_ref(), size)?;
        // The section copies staged since the last frame, in a command buffer of their own
        // submitted before the frame's: a frame given up (`abandon_frame`) still submits them.
        let copies = self.take_section_copies();
        let encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Horizon frame"),
            });
        // Horizon's own passes are timed like a shader pack's, from the frame's first pass.
        if self.own_timing.is_some() != self.pass_timing {
            self.own_timing = self
                .pass_timing
                .then(|| pack_timing::PassTiming::new(&self.device, &self.queue))
                .flatten();
        }
        if let Some(t) = &mut self.own_timing {
            t.gap = self.pass_timing_gap;
            t.keep_frames(self.keep_timed_frames);
            t.set_detail(self.pass_detail);
            t.begin(&self.device, &self.queue);
        }
        Ok(ControlFlow::Continue(Acquired {
            laps,
            started,
            by_mod: generation.by_mod,
            fg_frames,
            surface_frame,
            reconfigure,
            backstop,
            size,
            target_texture,
            copies,
            encoder,
        }))
    }

    fn prepare_generation(&mut self, frame: &Frame) -> Generation {
        // Frame generation: its present thread acquires and presents, this frame draws
        // into frames of its own. Not over menus that blur the frame, a shader pack's own post
        // passes (an Iris-style pack's; a native pack draws inside the frame's passes, so the
        // offscreen frames carry it and it is allowed unless HORIZON_FRAMEGEN_NATIVE_PACK=0),
        // HDR output without the HUD's layer (or the float frame HDR was started with) or
        // the title screen.
        let fg = !frame.gui_only
            && self.frame_export.is_none()
            && !(self.frame_gen.stalled() || self.frame_gen.paused || self.frame_gen.refused)
            // Without HDR, the frame is the surface's format, except a native pack's float
            // frame, which draws through a readback stand-in.
            && (self.hdr.as_ref()).map_or(
                self.executor.is_some()
                    || self.output.frame.format == self.config.format.remove_srgb_suffix(),
                hdr::Hdr::layered,
            )
            && !frame.title
            && frame.menu_blur.is_none()
            && frame.hud.blur_regions(0..u32::MAX).next().is_none()
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && (self.executor.is_none() || frame_gen::native_pack_allowed())
            && (self.surface.is_none()
                || self.config.usage.contains(wgpu::TextureUsages::COPY_DST));
        // A mod's frames, whatever the player's setting is, else Horizon's own. HDR's last pass
        // and a bent world's motion are not what a mod is told it gets.
        let mod_can = fg && self.hdr.is_none() && frame.world_warp.is_none();
        let by_mod = self.frame_gen.ask_mod(&self.device, &self.config, mod_can) > 0;
        let own = self.frame_gen.on && self.frame_gen.supported && !self.frame_gen.no_room;
        let fg = fg && (by_mod || own);
        // Why frame generation stayed off while the player asked for it, once per
        // condition change: a wrong-looking refusal is otherwise invisible.
        if !fg && self.frame_gen.on && self.frame_export.is_none() && !frame.title {
            let reason = if !self.frame_gen.supported {
                Some("this GPU/backend does not support frame generation compute")
            } else if self.frame_gen.stalled()
                || self.frame_gen.paused
                || self.frame_gen.refused
                || self.frame_gen.no_room
            {
                None // Its own state; it said so when it changed.
            } else if self.hdr.as_ref().is_some_and(|h| !h.layered()) {
                Some("HDR output without the HUD's layer")
            } else if self.hdr.is_none()
                && self.executor.is_none()
                && self.output.frame.format != self.config.format.remove_srgb_suffix()
            {
                Some("the float frame HDR was started with")
            } else if frame.menu_blur.is_some()
                || frame.hud.blur_regions(0..u32::MAX).next().is_some()
            {
                None // Transient: the pause menu's blur, or a mod's region blur.
            } else if self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) {
                Some("a shaders/ pack's own post passes")
            } else if self.executor.is_some() && !frame_gen::native_pack_allowed() {
                Some("HORIZON_FRAMEGEN_NATIVE_PACK=0")
            } else if !(self.surface.is_none()
                || self.config.usage.contains(wgpu::TextureUsages::COPY_DST))
            {
                Some("the surface cannot be copied to")
            } else {
                None
            };
            if let Some(reason) = reason
                && self.frame_gen.logged_refusal.as_deref() != Some(reason)
            {
                log::info!("Horizon renderer: frame generation off while enabled ({reason})");
                self.frame_gen.logged_refusal = Some(reason.to_owned());
            }
        }
        if fg {
            self.frame_gen.logged_refusal = None;
        } else {
            self.frame_gen.stop();
        }
        Generation {
            enabled: fg,
            by_mod,
        }
    }

    fn generated_frames(&mut self, by_mod: bool) -> Option<frame_gen::Frames> {
        let config = self.surface_config();
        // The world target takes the frame's format: a pack's output pass draws
        // its composed picture onto it directly, and the engine's resolve does
        // the same without a pack.
        let format = self.output.frame.format;
        let (device, frame_gen) = (&self.device, &mut self.frame_gen);
        let kind = if by_mod {
            frame_targets::Kind::ModFrameGeneration
        } else {
            frame_targets::Kind::FrameGeneration
        };
        let made = frame_targets::made(device, kind, || {
            let frames = frame_gen.frames(
                device,
                &self.queue,
                self.surface.as_ref().zip(self.window.as_ref()),
                self.offscreen.as_ref(),
                &config,
            );
            if frames.as_ref().is_some_and(|f| !f.by_mod) {
                frame_gen.world(device, &config, format, self.hdr.is_some());
            }
            frames
        });
        if made.is_none() {
            self.frame_gen.out_of_room();
        }
        made.flatten()
    }

    fn frame_image(
        &mut self,
        surface: Option<&wgpu::SurfaceTexture>,
        fg_frames: Option<&frame_gen::Frames>,
        size: [u32; 2],
    ) -> Result<wgpu::Texture> {
        Ok(match (surface, &mut self.hdr) {
            (_, Some(hdr)) => hdr.frame(&self.device, size),
            _ if let Some(frames) = fg_frames => self
                .readback
                .target(
                    &self.device,
                    &frames.real.texture,
                    self.output.frame.format,
                    false,
                )
                .unwrap_or_else(|| frames.real.texture.clone()),
            // A screenshot of a swapchain without COPY_SRC (OpenGL), and a float frame
            // with HDR off, draw into a texture of their own, then onto the swapchain or
            // the offscreen target.
            (f, None) => {
                let image = match f {
                    Some(f) => f.texture.clone(),
                    None => self.offscreen.clone().ok_or("no offscreen target")?,
                };
                self.readback
                    .target(
                        &self.device,
                        &image,
                        self.output.frame.format,
                        self.screenshot.is_some(),
                    )
                    .unwrap_or(image)
            }
        })
    }

    /// Clear the world target before the presentation path draws the GUI.
    pub(super) fn record_gui(
        &mut self,
        frame: &Frame,
        encoder: &mut wgpu::CommandEncoder,
        target_texture: &wgpu::Texture,
        size: [u32; 2],
    ) -> wgpu::TextureView {
        self.frame_serial += 1;
        self.show_stats(self.frame_serial, [0; 3]);
        self.hud
            .prepare(&self.device, &mut self.uploads, encoder, frame.hud, size);
        if let Some(timer) = &mut self.gpu_timer {
            timer.begin(encoder);
        }
        let view_target = target_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.output.frame.format),
            ..Default::default()
        });
        // Clear the actual frame, including the world-light target under the layered
        // HDR HUD. No previous world pixels can show through.
        let color_attachments = [Some(wgpu::RenderPassColorAttachment {
            view: &view_target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        drop(
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("GUI background"),
                timestamp_writes: self
                    .own_timing
                    .as_mut()
                    .and_then(|t| t.writes("GUI background")),
                color_attachments: &color_attachments,
                ..Default::default()
            }),
        );
        view_target
    }
}
