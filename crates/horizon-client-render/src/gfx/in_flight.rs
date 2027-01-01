//! Frames in flight: the readbacks a submission starts, landing frames the submit thread
//! submitted, keeping frames no swapchain paces one or two ahead of the GPU, and a
//! screenshot's copy.

use crate::low_latency::{self, Mode};

use super::{Renderer, ScreenshotRequest, copy_frame, gpu_wait, submit};

impl Drop for Renderer {
    fn drop(&mut self) {
        // Wait for any active or retired shader pack builds before draining the
        // submit thread and dropping `surface` / `device`.
        self.join_pack_builds();
        // `surface` is declared before `queue` in `Renderer`: drain any in-flight
        // submission/present on the submit thread before `surface` destroys the swapchain.
        self.queue.wait();
        let spare = self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.surface.is_some() || spare.is_some() {
            gpu_wait::before_surface_change(&self.device);
        }
    }
}

impl Renderer {
    /// The frame's readbacks to start right after its submission (on the submit thread when
    /// the frame goes there): occlusion culling's results (`cull`) and GPU culling's
    /// statistics. GPU frames leave occlusion culling off, so a frame has one at most.
    pub(super) fn after_submit(&mut self) -> Option<submit::AfterSubmit> {
        let cull = self.cull.as_mut().and_then(|c| c.submitted());
        let gpu = self.gpu_culling.as_mut().and_then(|g| g.submitted());
        match (cull, gpu) {
            (Some(c), Some(g)) => Some(Box::new(move || {
                c();
                g();
            })),
            (Some(c), None) => Some(Box::new(c)),
            (None, Some(g)) => Some(Box::new(g)),
            (None, None) => None,
        }
    }
    /// Frame `frame`'s statistics shown, unless a newer frame's are: a CPU frame's as it is
    /// drawn, a GPU frame's when its counts come back (`GpuCulling::collect`).
    pub(super) fn show_stats(&mut self, frame: u64, [sections, draws, calls]: [usize; 3]) {
        if frame > self.stats_frame {
            self.stats_frame = frame;
            (
                self.drawn_sections,
                self.section_draws,
                self.section_draw_calls,
            ) = (sections, draws, calls);
        }
    }
    /// Frames between the last one drawn and the one whose statistics are shown: 0 after a
    /// CPU frame, one to three in GPU frames, while their counts are on their way back.
    pub fn stats_lag(&self) -> u64 {
        self.frame_serial - self.stats_frame
    }
    /// Take in the frame the submit thread submitted: start its readbacks and, when no
    /// swapchain paces it, keep at most two frames ahead of the GPU, as a frame submitted
    /// in place does.
    pub(super) fn land_frame(&mut self) {
        let Some(unpaced) = self.deferred.take() else {
            return;
        };
        let submission = self.queue.landed();
        if let Some(timer) = &mut self.gpu_timer {
            timer.submitted(&self.queue);
            timer.collect(&self.device, &mut self.gpu_times);
        }
        self.pack_timing_submitted();
        if let Some(timer) = &mut self.own_timing {
            timer.submitted(&self.queue);
        }
        if unpaced && let Some(submission) = submission {
            self.in_flight.push_back(submission);
            if !self.paced_elsewhere {
                self.wait_frames();
            }
        }
    }
    /// No swapchain paces offscreen frames: keep two on the GPU at most.
    pub fn wait_in_flight(&mut self) {
        self.land_frame();
        self.wait_frames();
    }
    /// The frame on the submit thread submitted: a surface reconfigure waits for the
    /// device and breaks if a frame is submitted while it waits, and the compositor
    /// copies views after them. (The end of a frame already lands the frames of the
    /// turn before; this is the turn's own.)
    pub fn wait_submissions(&mut self) {
        self.queue.wait();
    }
    /// Frames presented without VSync: no swapchain pacing holds them back (the swapchain
    /// keeps more images only for direct scanout, `output_apply::frame_latency`), so
    /// `wait_frames` keeps at most two on the GPU here.
    pub(super) fn unpaced(&self) -> bool {
        self.config.present_mode != wgpu::PresentMode::Fifo
    }
    /// How long to wait before the next frame reads its input, after a frame that was drawn
    /// (`drawn`) or not. Frame generation, splitscreen and video export pace their frames
    /// themselves and keep two queued. `low_latency`: the setting.
    pub fn hold_next_frame(&mut self, drawn: bool, low_latency: bool) -> std::time::Duration {
        let mode = low_latency::mode(low_latency);
        let own_pace = drawn && !self.paced_elsewhere && !self.frame_gen.shown();
        let paced = own_pace && mode != Mode::Off;
        self.queue_one = paced && mode == Mode::On;
        let blocked = std::mem::take(&mut self.blocked);
        if !own_pace || !self.queue.threaded() {
            self.early_wait = Default::default();
        } else if self
            .early_wait
            .frame(blocked + self.pacer.delay(), self.queue.worked())
        {
            // The frames after it have another room.
            self.pacer.reset();
        }
        let thread_blocked = std::mem::take(&mut self.thread_blocked);
        self.held = if !paced {
            self.pacer.reset();
            self.thread_pacer.reset();
            std::time::Duration::ZERO
        } else if self.early_wait.on() || !self.queue.threaded() {
            self.thread_pacer.reset();
            self.pacer.frame(blocked)
        } else {
            self.pacer
                .frame(blocked)
                .max(self.thread_pacer.frame(thread_blocked))
        };
        self.held
    }
    /// The last frame's waits for the GPU and the display, before its input was read and after.
    /// Only until `hold_next_frame` is asked about the frame after it.
    pub fn waited(&self) -> std::time::Duration {
        self.held + self.last_wait
    }
    pub(super) fn wait_frames(&mut self) {
        let most = if self.queue_one { 1 } else { 2 };
        while self.in_flight.len() > most {
            let index = self.in_flight.pop_front();
            // Work for finished frames (callbacks, freeing) first, so only the wait is timed.
            let _ = self.device.poll(wgpu::PollType::Poll);
            let waiting = std::time::Instant::now();
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: index,
                timeout: Some(std::time::Duration::from_secs(5)),
            });
            self.blocked += waiting.elapsed();
        }
    }
    /// Take a screenshot request: queue the frame's copy, or report why the
    /// frame cannot be read back.
    pub(super) fn take_readback(
        &mut self,
        request: ScreenshotRequest,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Option<(ScreenshotRequest, wgpu::Buffer)> {
        // The copy and PNG writer both assume 8-bit pixels; a float surface would make
        // the row stride too small for the copy and abort in validation.
        if self.config.format.block_copy_size(None) == Some(4) {
            let size = [self.config.width, self.config.height];
            let texture = self.sdr_capture_source(encoder, texture, request.size.is_some());
            Some((request, copy_frame(&self.device, encoder, &texture, size)))
        } else {
            let error = format!(
                "screenshots need a 32-bit surface format, not {:?}",
                self.config.format
            );
            self.screenshot_result = Some(Err(error));
            None
        }
    }

    /// The post-tone-map picture in the screenshot's SDR encoding, before any
    /// copy made for the offscreen compositor.
    pub(super) fn sdr_capture_source(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        world_only: bool,
    ) -> wgpu::Texture {
        let format = self.config.format.remove_srgb_suffix();
        self.hdr
            .as_mut()
            .and_then(|hdr| hdr.sdr_screenshot(&self.device, encoder, format, world_only))
            .or_else(|| {
                (texture.format() != format && texture.format() == self.output.frame.format).then(
                    || {
                        self.readback
                            .unorm_copy(&self.device, encoder, texture, format)
                    },
                )
            })
            .unwrap_or_else(|| texture.clone())
    }
}
