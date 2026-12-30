//! Frame setup before acquiring a surface image, also used for scaled screenshots.
use super::{Frame, NotDrawn, Renderer, arena, flat, frame_targets, readback};
use std::time::{Duration, Instant};

impl Renderer {
    /// Time the previous frame's landing separately from recovering its lost uploads.
    pub(super) fn settle_previous_frame(&mut self) -> Duration {
        let landing = Instant::now();
        self.land_frame();
        // Waiting for the previous frame (offscreen: at most two on the GPU), not work.
        let landed = landing.elapsed();
        self.queue.take_waited();
        // The last frame, landed now, given up on the submit thread or not (#13624).
        if self.queue.copies_lost() {
            panic!(
                "Horizon renderer: video memory is full: the section copies could not be                  submitted, and their terrain cannot be drawn again (#13624)"
            );
        }
        let lost_there = self.queue.take_lost();
        if std::mem::take(&mut self.handed_off) && !lost_there {
            self.given_up = 0;
        }
        if lost_there {
            self.upload_handed_patches();
            self.frame_lost = true;
            self.frame_given_up();
        }
        if std::mem::take(&mut self.frame_lost) {
            self.upload_again();
        }
        landed
    }

    /// Update history and terrain storage even when the new frame will be refused.
    pub(super) fn prepare_frame_layout(&mut self, frame: &Frame) {
        if let Some(rt) = &mut self.ray_scene {
            rt.begin_frame();
        }
        // A GUI-only interval interrupts world history even if the surface refuses its frame.
        if frame.gui_only && !self.gui_only {
            self.world_post.reset_temporal_sequence();
            self.reset_shader_pack_history();
            if let Some(guide) = &mut self.motion_guide {
                guide.forget();
            }
        }
        self.gui_only = frame.gui_only;
        // World frames alone follow the shader pack: the game loads the picked one
        // before it draws one. Title frames draw no terrain and keep the layout
        // through a pack dropped (Shader Options) or not loaded yet (`Renderer::new`),
        // so the next world's sections, which the level loading screen uploads, stay.
        if !frame.title && !frame.gui_only {
            self.follow_terrain_looks();
            self.follow_translucent_layout();
            self.follow_packed_layout();
            self.follow_water_records();
        }
        let released = self.arena.trim();
        self.graveyard.add(released);
        self.grow_arenas_ahead();
        let left = self.compact_arena();
        if let Some(arena) = &mut self.translucent_arena {
            self.graveyard.add(arena.trim());
        }
        self.graveyard.add(self.sorted_indices.trim());
        arena::free_later(self.graveyard.advance());
        self.shrink_translucent(left);
        if let Some(flat) = &mut self.flat {
            let translucent = self.translucent_arena.as_ref();
            flat.trim(|key| match key.checked_sub(flat::TRANSLUCENT_KEYS) {
                Some(page) => translucent.is_some_and(|a| a.has_page(page)),
                None => self.arena.has_page(key),
            });
        }
        if let Some(vis) = &mut self.visbuf {
            vis.trim(|page| self.arena.has_page(page));
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.store.trim(|page| self.arena.has_page(page));
        }
    }

    pub(super) fn reserve_frame_targets(
        &mut self,
        frame: &Frame,
        scaled_screenshot: bool,
    ) -> Result<(), NotDrawn> {
        if self.suspended {
            return Err(NotDrawn::Suspended);
        }
        // A window frame without the room for a target it draws into is skipped before it takes
        // a swapchain image, and tried again on the next (#13624). A scaled screenshot's frame
        // is under its own error scopes, which take it again at half the size.
        frame_targets::begin_frame();
        if !self
            .hud
            .reserve_vertices(&self.device, frame.hud.vertices.len())
        {
            if scaled_screenshot {
                self.screenshot_halvings += 1;
                return Err(NotDrawn::ScreenshotNoMemory);
            }
            self.frame_given_up();
            return Err(NotDrawn::NoRoom);
        }
        if !scaled_screenshot {
            if self.depth.is_none() && !self.remake_depth() {
                // The over-pack depth is window-sized too: let go of it before trying again.
                if let Some(primitives) = &mut self.pack_primitives {
                    primitives.release();
                }
                self.frame_given_up();
                return Err(NotDrawn::NoRoom);
            }
            let size = [self.config.width, self.config.height];
            if let Some(hdr) = &mut self.hdr
                && !hdr.ready(&self.device, size)
            {
                self.frame_given_up();
                return Err(NotDrawn::NoRoom);
            }
            // Without HDR, the texture a float frame or a screenshot of a swapchain that can't
            // be copied from is drawn into, for the image the swapchain was configured to give.
            let image = match &self.offscreen {
                _ if self.surface.is_some() => Some(readback::Image {
                    size: wgpu::Extent3d {
                        width: self.config.width,
                        height: self.config.height,
                        depth_or_array_layers: 1,
                    },
                    format: self.config.format,
                    usage: self.config.usage,
                }),
                Some(offscreen) => Some(readback::Image {
                    size: offscreen.size(),
                    format: offscreen.format(),
                    usage: offscreen.usage(),
                }),
                None => None,
            };
            let (format, screenshot) = (self.output.frame.format, self.screenshot.is_some());
            if self.hdr.is_none()
                && let Some(image) = image
                && !self.readback.ready(&self.device, image, format, screenshot)
            {
                self.frame_given_up();
                return Err(NotDrawn::NoRoom);
            }
        }
        Ok(())
    }
}
