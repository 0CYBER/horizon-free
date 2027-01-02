//! Surface lifecycle, resize, HDR/display settings, GPU culling controls, and retired shader pack threads.

use super::*;

impl Renderer {
    pub(super) fn offscreen_target(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Offscreen frame"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: config.usage,
            view_formats: &config.view_formats,
            texture_binding_view_dimension: None,
        })
    }

    pub(super) fn finish_surface_work(&mut self) {
        self.frame_gen.stop();
        self.stop_display_reader();
        self.queue.wait();
    }

    /// Android destroys the native window after the suspend callback. Drop both
    /// surface slots and join any threads holding the old surface before returning.
    #[cfg(target_os = "android")]
    pub fn suspend_android_surface(&mut self) {
        self.finish_surface_work();
        let spare = self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop_android_surfaces(&mut self.surface, spare, || {
            gpu_wait::before_surface_change(&self.device);
        });
        self.suspended = true;
    }

    /// Winit's Android Window resolves its handle through the activity's current
    /// native window. Only the swapchain and size-dependent targets need updating.
    #[cfg(target_os = "android")]
    pub fn resume_android_surface(&mut self) -> Result<Arc<Window>> {
        let window = self.window.clone().ok_or("no Android window to resume")?;
        if self.device_lost() {
            // The caller can recover the device once the window is active again.
            return Ok(window);
        }
        if self.offscreen.is_none() {
            self.surface = Some(Arc::new(self.instance.create_surface(window.clone())?));
            // Even when the extent is unchanged, the new swapchain needs configuring.
            self.surface_unconfigured = true;
        }
        // An offscreen export keeps its own fixed extent (`resize` skips it).
        self.suspended = false;
        let size = window.inner_size();
        self.resize(size.width, size.height);
        if !self.suspended && !self.configure_failed {
            self.surface_unconfigured = false;
        }
        if self.surface.is_some() {
            self.surface_recreated();
        }
        Ok(window)
    }

    /// Reattach a window after surface loss or a failed renderer replacement.
    pub fn recreate_surface(&mut self) -> Result<()> {
        self.queue.wait();
        if self.offscreen.is_some() {
            return Ok(());
        }
        self.frame_gen.stop_to_configure();
        if self.frame_gen.surface_busy() {
            self.surface_unconfigured = true;
            return Ok(());
        }
        // The surface set aside for a replacement that failed, else a new one
        // (Wayland allows only one tearing-control object per window surface,
        // so the old one goes first).
        let spare = self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.stop_display_reader();
        gpu_wait::before_surface_change(&self.device);
        self.surface = None;
        let surface = match spare {
            Some(surface) => surface,
            None => self
                .instance
                .create_surface(self.window.clone().ok_or("missing surface window")?)?,
        };
        let configured = Self::configure(
            &self.device,
            &surface,
            &self.surface_config(),
            self.hdr.as_ref(),
            self.on_wayland(),
            &self.device_lost,
        );
        if let Err(e) = &configured {
            log::warn!(
                "Horizon renderer: the new window surface did not configure ({e}); retrying"
            );
            self.surface_unconfigured = true;
        } else {
            self.surface_configured();
        }
        self.surface = Some(Arc::new(surface));
        self.surface_recreated();
        Ok(())
    }
    /// The world's depth, which occlusion culling's test and post effects may read.
    pub(super) fn depth(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
    ) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Horizon depth"),
                size: wgpu::Extent3d {
                    width: config.width,
                    height: config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                // TEXTURE_BINDING: a post effect may read the depth buffer.
                // COPY_SRC: improved transparency and a native shader pack's
                // `opaque_depth` copy it.
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default())
    }
    /// Makes the window's depth again at its size. The old one is let go first, occlusion
    /// culling's binding of it too, so the two are never held together. Without the room for it
    /// (#13624) there is none, and window frames are skipped until a try finds room.
    pub(super) fn remake_depth(&mut self) -> bool {
        self.depth = None;
        if let Some(cull) = &mut self.cull {
            cull.forget_depth();
        }
        self.depth = frame_targets::made(&self.device, frame_targets::Kind::Depth, || {
            Self::depth(&self.device, &self.config)
        });
        self.depth.is_some()
    }
    /// VSync on presents with Fifo first, capped to the display's refresh
    /// rate in a window and in fullscreen alike; Horizon's present-mode
    /// setting applies only with VSync off (`window::chosen_present_mode`).
    pub fn set_present_mode(&mut self, vsync: bool, mode: crate::graphics::PresentMode) {
        use crate::graphics::PresentMode as P;
        use crate::window::{PresentMode, chosen_present_mode};
        let supported: Vec<PresentMode> = self
            .present_modes
            .iter()
            .filter_map(|m| match m {
                wgpu::PresentMode::Fifo => Some(PresentMode::Fifo),
                wgpu::PresentMode::Mailbox => Some(PresentMode::Mailbox),
                wgpu::PresentMode::Immediate => Some(PresentMode::Immediate),
                _ => None,
            })
            .collect();
        let setting = match mode {
            P::Auto => None,
            P::Fifo => Some(PresentMode::Fifo),
            P::Mailbox => Some(PresentMode::Mailbox),
            P::Immediate => Some(PresentMode::Immediate),
        };
        let mode = match chosen_present_mode(&supported, vsync, setting) {
            Some(PresentMode::Mailbox) => wgpu::PresentMode::Mailbox,
            Some(PresentMode::Immediate) => wgpu::PresentMode::Immediate,
            Some(PresentMode::Fifo) => wgpu::PresentMode::Fifo,
            // No known mode is offered (an offscreen renderer was given
            // none): keep the configured mode instead of forcing a Fifo
            // the surface may not offer (#21436).
            None => return,
        };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            // With no surface yet the mode is kept in the config, so the
            // surface takes it when one is made, instead of dropping the
            // caller's choice until the settings next apply.
            if self.surface.is_some() {
                self.configure_surface();
            }
        }
    }
    /// Follows the window to `width` x `height`. A size the swapchain can't take
    /// ([`drawable_size`]) keeps the last one and draws nothing until the next.
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.frame_export.is_some() {
            return;
        }
        let max = self.device.limits().max_texture_dimension_2d;
        self.suspended = !drawable_size(width, height, max);
        if self.surface_retry != SurfaceRetry::Idle && !self.surface_drawable() {
            self.surface_retry = SurfaceRetry::Idle;
        }
        if self.suspended {
            return;
        }
        if !resize_needs_reconfigure(
            [self.config.width, self.config.height],
            [width, height],
            self.surface_unconfigured || self.configure_failed,
            // A depth target that failed to allocate is retried too (frame export relies on it).
            (self.surface.is_some() || self.offscreen.is_some()) && self.depth.is_some(),
        ) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if self.surface.is_some() {
            self.configure_surface();
        } else {
            self.offscreen = Some(Self::offscreen_target(&self.device, &self.config));
        }
        self.remake_depth();
        // Effects that had no room try again at the new size (#13624).
        self.frame_gen.no_room = false;
        self.frame_gen.mod_no_room = false;
        if let Some(oit) = &mut self.oit {
            oit.no_room = false;
        }
        if let Some(pipeline) = &mut self.external {
            pipeline.resize([width, height]);
        }
    }
    /// Whether sections are drawn as one index list per frame (`flat`).
    pub fn flat_draws(&self) -> bool {
        self.flat_on
    }
    /// Switches between flat and per-section draws, for A/B checks.
    pub fn set_flat_draws(&mut self, on: bool) -> Result<()> {
        if on && self.flat.is_none() {
            return Err("flat section draws are off on this device".into());
        }
        self.flat_on = on;
        Ok(())
    }
    /// Whether the running pack's passes read the blocks around the camera (`blocks = true`).
    pub fn reads_blocks(&self) -> bool {
        self.external.as_ref().is_some_and(|p| p.reads_blocks())
    }
    /// Each block state's texel of the blocks around the camera the running pack reads
    /// (`block_grid::word`).
    pub fn set_block_words(&mut self, words: block_grid::Words) {
        if let Some(pipeline) = &mut self.external {
            pipeline.set_block_words(words);
        }
    }
    /// The world's blocks around the player's `camera` this frame, for a pack that reads them,
    /// with their revision (blocks, loaded chunks).
    pub fn feed_blocks(
        &mut self,
        camera: DVec3,
        chunks: &crate::chunk_map::ChunkMap,
        revision: (u64, u64),
    ) {
        if let Some(pipeline) = self.external.as_mut().filter(|p| p.reads_blocks()) {
            pipeline.feed_blocks(&self.queue, camera, chunks, revision);
        }
    }
    /// Whether one of Horizon's own packs reads the water mirror, which needs the frame's
    /// `water_plane`.
    pub fn wants_water_plane(&self) -> bool {
        self.executor.is_some_and(|c| c.reflection)
    }
    /// Whether solid quads facing away from the eye are left out.
    pub fn section_sides(&self) -> bool {
        self.sides_on
    }
    /// Switches leaving out solid quads facing away, for A/B checks.
    pub fn set_section_sides(&mut self, on: bool) {
        self.sides_on = on;
    }
    /// Whether solid sections are occlusion culled (`cull`).
    pub fn section_cull(&self) -> bool {
        self.cull_on
    }
    /// Switches occlusion culling, for A/B checks.
    pub fn set_section_cull(&mut self, on: bool) -> Result<()> {
        if on && self.cull.is_none() {
            return Err("occlusion culling is off on this device".into());
        }
        self.cull_on = on;
        Ok(())
    }
    /// Of the boxes occlusion culling's last test read back drew, how many
    /// it did not see and how many it drew, and the share of solid indices
    /// it hid.
    pub fn culled_sections(&self) -> Option<([usize; 2], f32)> {
        if self.gpu_frame {
            // GPU culling's own test, on Vulkan.
            let gpu = self.gpu_culling.as_ref().filter(|_| self.cull_on);
            return gpu.and_then(|g| g.hidden());
        }
        self.cull
            .as_ref()
            .filter(|_| self.cull_on)
            .map(|c| c.hidden)
    }
    /// Whether the near solid sections are culled and drawn on the GPU where
    /// frames allow it (`gpu_culling`).
    pub fn gpu_culling(&self) -> bool {
        self.gpu_culling.is_some()
    }
    /// Whether the last frame GPU culling drew ran its occlusion test.
    pub fn gpu_occluding(&self) -> bool {
        self.gpu_frame && self.gpu_culling.as_ref().is_some_and(|g| g.occluding())
    }
    /// Whether the last frame drew them so.
    pub fn gpu_frame(&self) -> bool {
        self.gpu_frame
    }
    /// Last frame usable by Auto: eligible CPU baseline or completed GPU pass.
    pub fn gpu_culling_sample(&self) -> Option<bool> {
        (self.gpu_baseline || self.gpu_frame).then_some(self.gpu_frame)
    }
    /// Of the sections GPU culling keeps records of, those it leaves to the CPU
    /// while they fade (`SectionGpu::gpu_fading`); `None` while it is off.
    pub fn gpu_fading(&self) -> Option<u32> {
        self.gpu_culling.as_ref().map(|g| g.records.fading())
    }
    /// Switches GPU culling: the GPU Culling setting sets it (`apply_ui_settings`, after
    /// every settings change and every new renderer), and so does the control word. It
    /// turns on only where it is offered (`gpu_culling_offer`); unchanged, it does nothing.
    /// Its pass, its records of the resident sections and their flags while they
    /// fade are made when it is switched on (the next world frame decides the
    /// flags, `mark_fades`) and dropped when it is switched off, with the walk
    /// marks the flags gave: nothing is kept for it while it is off but the
    /// sections' other walk marks (`SectionGpu::listed`) and the cave-culling
    /// graph's bits (`occlusion::Reach`), which are the same either way.
    pub fn set_gpu_culling(&mut self, on: bool) -> Result<()> {
        if !on {
            if self.gpu_culling.take().is_some() {
                forget_records(&mut self.sections, self.layout.sections());
            }
            self.gpu_frame = false;
            return Ok(());
        }
        if self.gpu_culling.is_some() {
            return Ok(());
        }
        if let Some(why) = self.gpu_culling_offer.reason() {
            return Err(why.into());
        }
        let gpu = match self.cull.as_ref().and_then(|c| c.hiz_read_layout()) {
            Some(hiz_layout) => gpu_culling::GpuCulling::new_hiz(&self.device, hiz_layout),
            None => {
                let test = self
                    .cull
                    .as_ref()
                    .filter(|c| c.early())
                    .map(|_| self.output.frame.format);
                gpu_culling::GpuCulling::new(&self.device, test)
            }
        };
        let Some(mut gpu) = gpu else {
            // Not offered from now on: its switch greys out.
            self.offer_gpu_culling(crate::graphics::GpuCullingOffer::Unsupported);
            return Err("GPU culling could not be set up on this device".into());
        };
        let sections = self.layout.sections();
        for (key, s, bounds) in self.sections.iter_mut() {
            if s.gpu_recorded(key, sections) {
                s.gpu_id = Some(gpu.records.insert(s.record(key, bounds)));
            }
        }
        self.gpu_culling = Some(gpu);
        #[cfg(debug_assertions)]
        {
            self.gpu_checks = 0;
        }
        Ok(())
    }
    /// GPU culling offered or not from now on, here and in the settings' switch.
    pub(super) fn offer_gpu_culling(&mut self, offer: crate::graphics::GpuCullingOffer) {
        self.gpu_culling_offer = offer;
        crate::graphics::offer_gpu_culling(offer);
    }
    /// Whether GPU culling is offered here, and why not (the status's `gpu_culling_offer`).
    pub fn gpu_culling_offer(&self) -> crate::graphics::GpuCullingOffer {
        self.gpu_culling_offer
    }
    /// Debug builds: GPU culling's records are the sections' as they are now,
    /// compaction's moves included: each section it keeps a record of
    /// (`SectionGpu::gpu_recorded`) has its own, no record is left without its
    /// section, and each page they count is the arena's. A record left behind
    /// would draw another section's quads, or from a freed page. And each
    /// section's walk mark is `SectionGpu::listed`: one unmarked that should be
    /// would leave its translucent quads, or all of it, undrawn. And the bits
    /// the pass copies of the cave-culling graph are its cells'
    /// (`occlusion::Reach`): one off would hide a section the walk shows. And,
    /// at `f.now`, a recorded section draws faded only while it is flagged
    /// (`SectionGpu::gpu_fading`, its record's `FADING`), and an end is waited
    /// for while it is unless it leaves or is held: one the pass drew whole
    /// would pop in, one flagged for good would cost the CPU its draws.
    #[cfg(debug_assertions)]
    pub(super) fn check_gpu_records(&self, f: FadeInputs<'_>) {
        let Some(gpu) = &self.gpu_culling else {
            return;
        };
        assert!(
            self.occlusion.reach_is_exact(),
            "the reach bits are the graph's cells"
        );
        let (records, sections) = (&gpu.records, self.layout.sections());
        let pending: crate::fast_hash::FxHashSet<SectionKey> = gpu.fades.pending().collect();
        let mut pages = vec![0; records.page_sections().len()];
        let (mut live, mut flagged) = (0, 0);
        for (key, s, bounds) in self.sections.iter() {
            let recorded = s.gpu_recorded(key, sections);
            assert_eq!(s.gpu_id.is_some(), recorded, "{key:?}: a record");
            let marked = self.sections.is_marked(key);
            assert_eq!(marked, s.listed(key, sections), "{key:?}: its walk mark");
            assert!(
                !s.gpu_fading || s.gpu_id.is_some(),
                "{key:?}: flagged without a record"
            );
            assert!(
                s.gpu_id.is_none() || s.gpu_fading || !s.drawn_faded(key, f),
                "{key:?}: GPU culling draws it whole while it fades"
            );
            assert!(
                !s.gpu_fading || s.fade_end(key, f).is_none() || pending.contains(&key),
                "{key:?}: flagged, with no end waited for"
            );
            if let Some(id) = s.gpu_id {
                let record = s.record(key, bounds);
                assert_eq!(records.at(id), Some(&record), "{key:?}: its record {id}");
                pages[s.page as usize] += 1;
                live += 1;
                flagged += u32::from(s.gpu_fading);
            }
        }
        assert_eq!(records.live(), live, "records of sections gone");
        assert_eq!(records.fading(), flagged, "flagged records");
        assert_eq!(records.page_sections(), pages, "records per page");
        for (page, &n) in pages.iter().enumerate() {
            assert!(
                n == 0 || self.arena.has_page(page as u32),
                "records on freed page {page}"
            );
        }
    }
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }
    /// Whether the running native pack gives any block a `[[lights]]` colour.
    pub fn has_light_colors(&self) -> bool {
        self.pack_metadata
            .as_ref()
            .is_some_and(|pack| !pack.light_colors.is_empty())
    }
    /// The running native pack's `[[lights]]` colour of the block `name`.
    pub fn light_color(&self, name: &str) -> Option<[f32; 3]> {
        let pack = self.pack_metadata.as_ref()?;
        horizon_shader_api::manifest::light_color(&pack.light_colors, name)
    }
    /// The running native pack's `[[particle_lights]]`.
    pub fn particle_lights(&self) -> Option<&[horizon_shader_api::manifest::ParticleLight]> {
        (self.pack_metadata.as_ref()).map(|n| n.particle_lights.as_slice())
    }
    /// The running native pack's `frame.biome_key` for the biome `name`: the first
    /// `[[biomes]]` entry naming it, or 0 when none does or no pack runs.
    pub fn biome_key(&mut self, name: Option<&str>) -> u32 {
        self.pack_metadata
            .as_mut()
            .map_or(0, |pack| pack.biome_key(name))
    }
    /// What a shader pack's shadow pass draws of the entities this frame: (entities or block
    /// entities other than the player, so those Horizon's culling hides from the camera are
    /// kept for it; the local player, so its model is built in first person too). (false,
    /// false) without a pack or its shadow pass.
    pub fn pack_shadow_casters(&self) -> (bool, bool) {
        let Some((_, Some(post))) = &self.pack_post else {
            return (false, false);
        };
        let c = post.shadow_casters();
        ((c.entities && !c.only_player) || c.blocks, c.entities)
    }

    /// Horizon's resolution scale (world pixels per window pixel) and FXAA.
    /// Configures `surface` and, while HDR output is on, sends its HDR metadata
    /// again: a new swapchain starts without it. Errs when `surface` was left
    /// unconfigured (a validation error, or a lost device, which wgpu reports
    /// to no error scope).
    pub(super) fn configure(
        device: &wgpu::Device,
        surface: &wgpu::Surface<'_>,
        config: &wgpu::SurfaceConfiguration,
        hdr: Option<&hdr::Hdr>,
        direct_scanout: bool,
        device_lost: &std::sync::atomic::AtomicBool,
    ) -> std::result::Result<(), String> {
        // Every configuration goes through here, so the frames ahead always follow the mode
        // (and the compositor, #23086): the first setup, a resize or HDR switch, and the
        // retry after a refusal or a lost device all configure the same way.
        let config = &wgpu::SurfaceConfiguration {
            desired_maximum_frame_latency: output_apply::frame_latency(
                config.present_mode,
                direct_scanout,
            ),
            ..config.clone()
        };
        // A lost device never configures it (wgpu errs before its own wait).
        if !device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            gpu_wait::before_surface_change(device);
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        {
            let _queries = output_apply::SURFACE_QUERY
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            surface.configure(device, config);
        }
        let memory = pollster::block_on(memory.pop());
        if let Some(e) = memory.or(pollster::block_on(validation.pop())) {
            return Err(e.to_string());
        }
        if device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the graphics device was lost".into());
        }
        if let Some(hdr) = hdr {
            let (peak, black) = hdr.metadata();
            horizon_hdr::set_metadata(device, surface, peak, black);
        }
        surface_setup::log_configured(config, None);
        Ok(())
    }
    /// Startup must reject a failed resize or VSync change too: DXGI can
    /// lose the swapchain even after the initial setup succeeded (#31915).
    pub fn surface_needs_configure(&self) -> bool {
        self.surface_unconfigured || self.configure_failed
    }

    pub(super) fn surface_drawable(&self) -> bool {
        !self.suspended
            && self.window.as_ref().is_some_and(|window| {
                let size = window.inner_size();
                size.width > 0 && size.height > 0 && window.is_minimized() != Some(true)
            })
    }

    pub(super) fn surface_configured(&mut self) {
        self.surface_unconfigured = false;
        if cfg!(windows) {
            self.configure_failed = false;
            self.surface_retry = SurfaceRetry::Idle;
        }
    }

    pub fn surface_recovery_failed(&self) -> bool {
        self.surface_retry == SurfaceRetry::Failed
    }

    /// Reconfigure the existing window surface. DXGI can lose the swapchain
    /// on failure, so Windows must retry before acquiring another frame.
    pub(super) fn configure_surface(&mut self) {
        self.frame_gen.stop_to_configure();
        if self.frame_gen.surface_busy() {
            self.surface_unconfigured = true;
            return;
        }
        // The submit thread may still present to the old swapchain.
        self.queue.wait();
        let Some(surface) = &self.surface else {
            return;
        };
        let configured = Self::configure(
            &self.device,
            surface,
            &self.surface_config(),
            self.hdr.as_ref(),
            self.on_wayland(),
            &self.device_lost,
        );
        self.configure_failed = configured.is_err();
        if let Err(e) = configured {
            log::warn!("Horizon renderer: the window surface did not configure ({e})");
            self.frame_gen.refused = true;
            self.surface_refused();
        } else if cfg!(windows) {
            self.surface_configured();
        }
    }
    /// HDR calibration's test picture (`crate::hdr_calibration`) while it runs, else None.
    pub fn set_hdr_calibration(&mut self, calibration: Option<HdrCalibration>) {
        let Some(hdr) = &mut self.hdr else {
            return;
        };
        if hdr.calibration == calibration {
            return;
        }
        let declared = hdr.declared_peak();
        hdr.calibration = calibration;
        if hdr.declared_peak() != declared {
            self.send_hdr_metadata();
        }
    }
    pub(super) fn send_hdr_metadata(&self) {
        if let (Some(surface), Some(hdr)) = (&self.surface, &self.hdr) {
            let (peak, black) = hdr.metadata();
            horizon_hdr::set_metadata(&self.device, surface, peak, black);
        }
    }
    /// This renderer's output as applied, with what its destination offers and reports.
    pub fn output(&self) -> output::EffectiveOutput {
        output::EffectiveOutput {
            cacheable_shadows: self.executor.is_some_and(|c| c.shadow_keepable)
                || self
                    .pack_post
                    .as_ref()
                    .and_then(|(_, post)| post.as_ref())
                    .is_some_and(pack_post::PackPost::can_cache_shadows),
            // A chain resolve copies TAA history without the sharpening pass.
            pack_sharpens: self
                .executor
                .is_some_and(|c| c.engine_resolve && c.engine_upscale),
            pack_enlarges: (self.pack_post.as_ref())
                .and_then(|(_, post)| post.as_ref())
                .is_some_and(pack_post::PackPost::enlarges),
            no_gpu_timer: self.gpu_timer.is_none(),
            no_anisotropy: !self.anisotropic_filtering,
            msaa: self.msaa_offered(),
            api: self.active_backend(),
            ..self.output_with_rays()
        }
    }
    /// What this renderer's display last reported: a renderer made again for the window
    /// starts from it (`Renderer::new`'s `display`).
    pub fn display_reading(&self) -> output::DisplayReading {
        self.reading
    }
    /// The selectable GPU graphics API this renderer is currently running on, if any.
    /// Software adapters (`Cpu`) return `None` so recovery does not treat WARP/llvmpipe as a GPU match.
    pub fn graphics_api(&self) -> Option<GraphicsApi> {
        if self.info.device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        self.active_backend()
    }
    /// The API displayed in settings, including a software adapter's backend.
    pub fn active_backend(&self) -> Option<GraphicsApi> {
        match self.info.backend {
            wgpu::Backend::Vulkan => Some(GraphicsApi::Vulkan),
            wgpu::Backend::Dx12 => Some(GraphicsApi::Dx12),
            wgpu::Backend::Gl => Some(GraphicsApi::OpenGl),
            _ => None,
        }
    }
    /// Whether this renderer draws with `api`, on a GPU or in software.
    pub fn runs_api(&self, api: GraphicsApi) -> bool {
        matches!(
            (api, self.info.backend),
            (GraphicsApi::Vulkan, wgpu::Backend::Vulkan)
                | (GraphicsApi::Dx12, wgpu::Backend::Dx12)
                | (GraphicsApi::OpenGl, wgpu::Backend::Gl)
        )
    }
    /// Whether HDR output is on: the setting, where the display offers it.
    pub fn hdr_on(&self) -> bool {
        self.output.hdr_on()
    }
    /// The F3 screen's HDR line while the setting is on: the swapchain HDR presents to with
    /// its paper white and peak, or that the surface offers none.
    pub fn hdr_line(&self) -> String {
        match &self.hdr {
            Some(hdr) => format!(
                "HDR: {}, {}/{} nits",
                hdr.output.name(),
                hdr.paper_white.round(),
                hdr.peak.round()
            ),
            None => "HDR: not offered by this display".into(),
        }
    }
    /// Whether the Look setting is Horizon's (`Hdr::look`).
    pub fn set_hdr_lighting(&mut self, on: bool) {
        self.hdr_lighting_setting = on;
        if let Some(hdr) = &mut self.hdr {
            hdr.look = on;
        }
    }
    /// Applies the player's `rayTracing` setting (`Graphics::ray_tracing`), dropping or building
    /// `RayScene` immediately when the device supports hardware ray queries.
    pub fn set_ray_tracing(&mut self, mode: crate::graphics::RayTracingMode) {
        if self.ray_tracing_mode == mode {
            return;
        }
        self.ray_tracing_mode = mode;
        let traces = self.executor.is_some_and(|c| c.ray_scene);
        let had = self.ray_scene.is_some();
        rt::scene::follow(
            &mut self.ray_scene,
            &self.device,
            rt::query::wanted(rt::query::switch_with(mode), traces),
        );
        // The pack's trace groups hold the dropped scene's buffers: they go with it, so a later
        // scene, whose generations start over, never draws with them.
        if had
            && self.ray_scene.is_none()
            && let Some(native) = &mut self.external
        {
            native.bind_scene(&self.device, None, glam::DVec3::ZERO);
        }
    }

    /// The made frames for each real one while frame generation runs, and whether a mod makes
    /// them.
    pub fn frame_generation_share(&self) -> Option<(f32, bool)> {
        self.frame_gen
            .made_share
            .map(|share| (share, self.frame_gen.by_mod()))
    }
    /// Frame generation on or off (FSR 3.1's frame interpolation).
    pub fn set_frame_generation(&mut self, on: bool) {
        if !on {
            self.frame_gen.stop();
        }
        self.frame_gen.on = on;
    }
    /// `upscale`: output pixels per rendered pixel, for TAA to rebuild (1: native).
    /// `sharpness`: how much TAA's upscaled picture is sharpened, 0..=1.
    pub fn set_world_post(
        &mut self,
        scale: f32,
        antialias: bool,
        taa: bool,
        upscale: f32,
        sharpness: f32,
    ) {
        self.world_post.set_sharpness(&self.device, sharpness);
        let taa = taa && self.world_post.supports_taa();
        self.world_post.scale = scale.clamp(0.25, 2.0);
        self.world_post.antialias = antialias && !taa;
        self.world_post.taa = taa;
        self.world_post.upscale = if taa { upscale.clamp(1.0, 4.0) } else { 1.0 };
    }
    /// The Texture Filtering and Max Anisotropy options (`filtering`: 0 none, 1 RGSS, 2
    /// anisotropic; `bit`: `maxAnisotropyBit`). All take LevelRenderer's chunk layer sampler
    /// (linear, clamped, `bit` anisotropy when anisotropic) and terrain.wgsl's sampleNearest,
    /// or sampleRGSS for RGSS. A classic pack's block atlas takes the anisotropy too (#23294):
    /// its sampler follows the change, and the pack reloads when its stitched atlas's padding
    /// for the anisotropy changes.
    pub fn set_texture_filtering(&mut self, filtering: i32, bit: i32) {
        let filtering = filtering.clamp(0, 2) as u32;
        let anisotropy = if filtering == 2 {
            sampler_anisotropy(bit)
        } else {
            1
        };
        if filtering == self.texture_filtering && anisotropy == self.max_anisotropy {
            return;
        }
        let (old_filtering, old_anisotropy) = (self.texture_filtering, self.max_anisotropy);
        self.texture_filtering = filtering;
        self.max_anisotropy = anisotropy;
        self.sprite_sampler = self
            .device
            .create_sampler(&sprite_sampler_descriptor(anisotropy));
        self.rebuild_terrain_group();
        if anisotropy != old_anisotropy {
            self.update_pack_texture_filtering(old_filtering, old_anisotropy);
        }
    }
    /// A classic pack samples its block atlas with the player's anisotropy and its atlas was
    /// stitched with an anisotropy padding: update the running pack's sampler where the atlas
    /// layout stays, and unload it where the atlas must be stitched again (#23294).
    pub(super) fn update_pack_texture_filtering(
        &mut self,
        old_filtering: u32,
        old_anisotropy: u16,
    ) {
        let padding_moves = pack_atlas_padding_changes(
            old_filtering,
            old_anisotropy,
            self.texture_filtering,
            self.max_anisotropy,
        );
        // Only a changed stitched layout makes the atlas on hand wrong: a pack still building
        // gets the current sampler when it is installed (`install_shader_pack`), and a running
        // pack's sampler is updated below, so only a padding move needs the pack reloaded.
        let reload = padding_moves
            && (self.pack_loading.is_some()
                || self.pack_post.as_ref().is_some_and(|p| p.1.is_some()));
        if reload {
            self.unload_classic_shader_pack();
        } else if let Some((_, Some(post))) = &mut self.pack_post {
            post.set_texture_filtering(&self.device, self.texture_filtering, self.max_anisotropy);
        }
    }
    pub(super) fn rebuild_terrain_group(&mut self) {
        self.sprite_views = sprite_views(
            &self.sprite_textures,
            &self.sprite_unused,
            Some(self.mipmaps + 1),
            self.sprite_arrays,
        );
        self.sprite_views_generation = self.sprite_views_generation.wrapping_add(1);
        self.group = terrain_group(
            &self.device,
            "Horizon terrain resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.sprite_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
        self.fluid_group = terrain_group(
            &self.device,
            "Still fluid resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.fluid_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
        self.terrain_model_group = terrain_group(
            &self.device,
            "Native terrain model resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.terrain_model_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
    }
    /// Block sprite layers per array on this device: a sprite's array is its layer over it, its
    /// layer in that array the rest (`block_sprites::Lookup`).
    pub fn sprite_split(&self) -> u32 {
        self.sprite_split
    }
    /// The Mipmap Levels option: block textures sample at most `levels`
    /// reduced copies (0: none).
    pub fn set_mipmap_levels(&mut self, levels: u32) {
        self.mipmap_option = levels;
        let levels = crate::sprites::sprite_mipmap_limit(
            levels,
            self.sprite_textures[0].width(),
            self.sprite_minimum_size,
            self.mip_levels,
        );
        if levels == self.mipmaps {
            return;
        }
        self.mipmaps = levels;
        self.rebuild_terrain_group();
    }
    /// The views `render` draws `frame` from.
    pub fn views(&self, frame: &Frame) -> ViewSet {
        ViewSet::single(self.screen_view(
            frame.fov_degrees,
            frame.yaw,
            frame.pitch,
            frame.depth_far,
        ))
    }
    /// The section columns meshed around the camera of the last world draw, and whether one
    /// of their sections was in its view (`DebugEntryChunkSectionStatus`).
    pub fn section_columns(&self) -> Option<SectionColumns> {
        let (camera, radius, view) = &self.section_view?;
        let column = |k: &SectionKey| (k.0, k.2);
        let mut meshed: crate::fast_hash::FxHashMap<(i32, i32), bool> = self
            .sections
            .iter()
            .map(|(key, ..)| (column(&key), false))
            .collect();
        let mut visible = Vec::new();
        let reachable = self.occlusion.reach().is_some();
        self.sections.visible(
            *camera,
            *radius,
            view,
            |k| !reachable || self.occlusion.contains(k),
            |_, _| false,
            &mut visible,
        );
        meshed.extend(visible.iter().map(|v| (column(&v.key), true)));
        Some(SectionColumns {
            center: (
                (camera.x.floor() as i32) >> 4,
                (camera.z.floor() as i32) >> 4,
            ),
            radius: *radius,
            meshed,
        })
    }

    /// This frame's world warp (`Frame::world_warp`), set before the culls made outside its
    /// draw (`camera_frustum`, `camera_frustum_with_jitter`) so they bend each box as the draw
    /// will; the draw sets it again from its frame.
    pub fn set_world_warp(&mut self, warp: Option<WorldWarp>) {
        self.world_warp = warp.filter(WorldWarp::is_valid);
    }
    /// A conservative view for geometry built before TAA chooses this frame's
    /// jitter. Cover a whole rendered pixel on each side, at the configured
    /// resolution scale/upscale, rather than borrowing the previous frame's size.
    /// With `camera_frustum`'s world views.
    pub fn camera_frustum_with_jitter(
        &self,
        fov_degrees: f32,
        yaw: f32,
        pitch: f32,
        bob: Mat4,
        depth_far: f32,
    ) -> JoinedFrusta {
        let views = ViewSet::single(self.screen_view(fov_degrees, yaw, pitch, depth_far));
        let size = self
            .world_post
            .taa_render_size([self.config.width, self.config.height]);
        self.asked_world_views(
            taa_frustum(views.cull().view_proj(bob), size).warped(self.world_warp),
        )
    }
    pub(super) fn screen_view(&self, fov_degrees: f32, yaw: f32, pitch: f32, far: f32) -> View {
        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        View::screen(yaw, pitch, fov_degrees, aspect, far)
    }
}

/// Window frames are drawn only once their depth is made (`remake_depth`).
pub(super) const WINDOW_DEPTH: &str = "the window's depth is made before its frames";
/// Window frames given up in a row for want of video memory before the game ends (#13624):
/// about two seconds.
pub(super) const GIVEN_UP_LIMIT: u32 = 120;
/// Out-of-memory and validation error scopes, popped together: the first error either caught.
pub(super) struct GpuChecks {
    // Dropped (popped) in this order, the reverse of `push`'s: wgpu panics on any other.
    pub(super) validation: wgpu::ErrorScopeGuard,
    pub(super) memory: wgpu::ErrorScopeGuard,
}
impl GpuChecks {
    pub(super) fn push(device: &wgpu::Device) -> Self {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        Self { memory, validation }
    }
    pub(super) fn pop(self) -> Option<wgpu::Error> {
        let (memory, validation) = self.errors();
        memory.or(validation)
    }
    /// The out-of-memory scope's error and the validation scope's.
    pub(super) fn errors(self) -> (Option<wgpu::Error>, Option<wgpu::Error>) {
        let validation = pollster::block_on(self.validation.pop());
        let memory = pollster::block_on(self.memory.pop());
        (memory, validation)
    }
}

/// A Windows display change can reject both HDR and SDR for several frames.
/// Give each surface its own interval of uninterrupted failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfaceRetry {
    Idle,
    Original(Instant),
    Replacement(Instant),
    Failed,
}

impl SurfaceRetry {
    pub(super) fn failed(self, now: Instant, drawable: bool) -> Self {
        const GRACE: Duration = Duration::from_secs(2);
        if !drawable {
            return Self::Idle;
        }
        match self {
            Self::Idle => Self::Original(now),
            Self::Original(start) if now - start >= GRACE => Self::Replacement(now),
            Self::Replacement(start) if now - start >= GRACE => Self::Failed,
            _ => self,
        }
    }
}

/// Whether [`Renderer::resize`] has to reconfigure the surface (or rebuild the offscreen
/// target) and its depth/shader buffers. Same-size resizes on an already-configured target
/// (e.g. restoring from minimize) return early; acquire still handles `Outdated`/`Lost`.
pub(super) fn resize_needs_reconfigure(
    current: [u32; 2],
    next: [u32; 2],
    surface_unconfigured: bool,
    has_target: bool,
) -> bool {
    current != next || surface_unconfigured || !has_target
}

#[cfg(any(target_os = "android", test))]
pub(super) fn drop_android_surfaces<T, U>(
    active: &mut Option<T>,
    spare: &mut Option<U>,
    finish: impl FnOnce(),
) {
    if active.is_some() || spare.is_some() {
        finish();
        *active = None;
        *spare = None;
    }
}

/// 1x1 transparent RGBA8 texel used when an optional texture exceeds the device limit.
pub(super) const FALLBACK_TEXEL: &[u8] = &[0; 4];

pub(super) fn texture_within_limit(label: &str, width: u32, height: u32, limit: u32) -> bool {
    if width > 0 && height > 0 && width <= limit && height <= limit {
        true
    } else {
        log::warn!(
            "Horizon: {label} texture {width}x{height} exceeds device limit {limit}px or is empty; using 1x1 fallback"
        );
        false
    }
}

pub(super) type PackBuildResult =
    std::result::Result<std::result::Result<pack_post::PackPost, pack_post::Refused>, String>;

/// A `shaders/` pack building on its own thread (`Renderer::load_shader_pack`): the dimension it
/// is for, the thread (a panic in it contained), and what the game named it with and when.
/// Retiring it (another pack, none, or another dimension) cancels the build and keeps its
/// `JoinHandle` in [`RetiredPackBuilds`] so teardown can wait for the thread to exit.
pub(super) struct PackLoading {
    pub(super) dimension: i32,
    /// Held to be dropped on retire: that cancels the build.
    pub(super) _cancel: CancelOnDrop,
    pub(super) progress: Arc<pack_post::CompileProgress>,
    pub(super) thread: std::thread::JoinHandle<PackBuildResult>,
    pub(super) label: String,
    pub(super) started: std::time::Instant,
}

/// Retired classic shader pack build threads whose results are no longer needed, kept so
/// renderer teardown joins them before dropping GPU resources and reaped opportunistically
/// as they finish.
#[derive(Default)]
pub(super) struct RetiredPackBuilds {
    pub(super) handles: Vec<std::thread::JoinHandle<PackBuildResult>>,
}

impl RetiredPackBuilds {
    /// Cancels `loading`, discards its result, and tracks its thread until it exits.
    pub(super) fn retire(&mut self, loading: PackLoading) {
        self.reap_finished();
        let PackLoading {
            _cancel, thread, ..
        } = loading;
        drop(_cancel);
        if thread.is_finished() {
            let _ = thread.join();
        } else {
            self.handles.push(thread);
        }
    }

    /// Joins and removes any retired threads that have already finished, discarding results
    /// and ignoring panics.
    pub(super) fn reap_finished(&mut self) {
        let mut i = 0;
        while i < self.handles.len() {
            if self.handles[i].is_finished() {
                let _ = self.handles.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
    }

    /// Blocks until every retired build thread has exited, discarding results and ignoring panics.
    pub(super) fn join_all(&mut self) {
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for RetiredPackBuilds {
    fn drop(&mut self) {
        self.join_all();
    }
}

/// Sets its flag when dropped: `PackLoading`'s cancel, which `PackPost::new` checks per program.
pub(super) struct CancelOnDrop(pub(super) std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
