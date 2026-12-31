//! Loading, installing and unloading shader packs, of either kind.

use super::*;

impl Renderer {
    /// Runs `post` over the world from now on (`None`: no pack), for the dimension `dimension`;
    /// `block_ids` gives each source state its model and fluid material ids (two values
    /// per state); emission and ownership come from the mesher's quad records.
    /// Returns the programs that run and the notes of loading them, or why the pack can't run:
    /// the dimension then runs without a pack.
    pub fn set_shader_pack(
        &mut self,
        dimension: i32,
        pack: Option<horizon_shaders::Post>,
        block_ids: &[i32],
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        if pack.is_none() {
            self.pack_atlases.release();
        }
        let input = self.pack_terrain_input();
        let sprite_rects = self
            .pack_atlases
            .colour
            .as_ref()
            .filter(|_| input != TerrainInput::Attributes)
            .map_or_else(Vec::new, |a| a.rects_table());
        let post = pack.map(|post| {
            let world = pack_post::World {
                atlas: self
                    .pack_atlases
                    .colour
                    .as_ref()
                    .map(|a| (a.view.clone(), a.size())),
                sprite_rects: &sprite_rects,
                material_maps: self
                    .pack_atlases
                    .materials
                    .as_ref()
                    .map(|a| [a[0].view.clone(), a[1].view.clone()]),
                lightmap: self.lightmap_view.clone(),
                gui_size: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map_or([1, 1], |t| [t.width(), t.height()]),
                terrain: self
                    .pack_atlases
                    .colour
                    .as_ref()
                    .map(|_| pack_post::Geometry {
                        buffers: input.buffers(),
                        table: self
                            .flat
                            .as_ref()
                            .filter(|_| input == TerrainInput::Flat)
                            .map(|f| &f.draw_layout),
                        depth_write: true,
                        atlas: None,
                        material_maps: true,
                        ids: None,
                        cull: true,
                    }),
                block_ids,
                celestial: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map(|t| t.create_view(&Default::default())),
                clouds: Some(&self.cloud_bindings),
                weather: true,
                hand: true,
            };
            pack_post::PackPost::new(
                &self.device,
                &self.queue,
                &self.adapter,
                post,
                self.output.frame.format,
                world,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .map(|p| p.with_attribute_ids(|| block_ids.to_vec()))
        });
        self.retire_pack_loading();
        self.install_shader_pack(dimension, post.transpose())
    }
    /// Runs the pack `set_shader_pack` or `load_shader_pack` built (`None`: no pack), or none when
    /// it can't run, for the dimension `dimension`; the programs that run and their notes.
    fn install_shader_pack(
        &mut self,
        dimension: i32,
        post: std::result::Result<Option<pack_post::PackPost>, pack_post::Refused>,
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        let mut post = match post {
            Ok(post) => post,
            Err(e) => {
                self.replace_pack_post(Some((dimension, None)));
                self.pack_atlases.release();
                return Err(e);
            }
        };
        if let Some(post) = post.as_mut() {
            post.set_paged_maps(
                (self.shared_material_maps.each_ref())
                    .map(|t| t.as_ref().map(|t| t.create_view(&Default::default()))),
            );
            // A pack built on its own thread, or before the option changed, starts with the
            // atlas sampler the player's anisotropic filtering asks for (#23294).
            post.set_texture_filtering(&self.device, self.texture_filtering, self.max_anisotropy);
        }
        let report = post.as_ref().map(|p| {
            let programs = p.programs().into_iter().map(str::to_owned).collect();
            (programs, p.notes.clone())
        });
        self.replace_pack_post(Some((dimension, post)));
        if self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) {
            self.replace_executor(None);
        }
        Ok(report)
    }

    /// The attribute stream replaces the source records and its resolved ids belong to
    /// one pack. Rebuild on entry, replacement and exit, before any more tile uploads.
    fn replace_pack_post(&mut self, post: Option<(i32, Option<pack_post::PackPost>)>) {
        self.pack_post = post;
        self.pack_loads = self.pack_loads.wrapping_add(1);
        let attributes = self
            .pack_post
            .as_ref()
            .is_some_and(|(_, p)| p.as_ref().is_some_and(|p| p.attribute_ids.is_some()));
        if !attributes && !self.arena.attributes() {
            return;
        }
        self.sections_dropped |=
            !self.sections.is_empty() || !self.lods.is_empty() || self.lod_pending.is_some();
        self.clear_sections(self.layout);
        if attributes {
            self.terrain_encoding = terrain_layout::TerrainLayout::select(
                false,
                self.visbuf.is_some(),
                self.terrain_encoding.looks,
                false,
            );
            self.terrain_encoding.publish();
        }
        self.arena.set_attributes(attributes);
        if let Some(arena) = &mut self.translucent_arena {
            arena.set_attributes(attributes);
        }
    }

    /// Sets the external shader pipeline world frames call (`external`), or none. Why it was
    /// refused, if it was (`ExternalPipeline::take_over`): then the one that ran keeps running,
    /// unless it can't.
    pub fn set_external_pipeline(
        &mut self,
        pipeline: Option<Box<dyn external::ExternalPipeline>>,
    ) -> Option<String> {
        self.replace_executor(pipeline)
    }
    /// Makes the running shader pack, of either kind, forget what it kept from earlier frames:
    /// the next frame draws as a freshly loaded pack's first. Nothing to do without a pack.
    pub fn reset_shader_pack_history(&mut self) {
        // A frame still on the submit thread uses the targets and readbacks replaced
        // here.
        self.land_frame();
        if let Some(pipeline) = &mut self.external {
            pipeline.reset_history();
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.reset_history(&self.device);
        }
        // `[frame] jitter` advances TAA's Halton phase: a restarted pack starts it again.
        self.world_post.reset_temporal_sequence();
        if let Some(guide) = &mut self.motion_guide {
            guide.forget();
        }
    }
    /// Whether the running Horizon pack moves the world by TAA's offset under its own post
    /// chain (`[frame] jitter`), the player's TAA on or off.
    pub fn pack_jitters(&self) -> bool {
        self.executor.is_some_and(|c| c.jitter)
    }
    /// Changes with every install or drop of a shader pack, a reload for a changed option
    /// among them: times measured before and after may not compare.
    pub fn pack_loads(&self) -> u32 {
        self.pack_loads
    }
    /// The running shader pack's kind: `iris` (a `shaders/` pack) or `native` (one of
    /// Horizon's own).
    pub fn shader_pack_kind(&self) -> Option<&'static str> {
        match (&self.pack_post, self.executor) {
            (Some((_, Some(_))), _) => Some("iris"),
            (_, Some(_)) => Some("native"),
            _ => None,
        }
    }
    /// Mod pipeline slots handled by a compiled shader-pack program in the active pack.
    pub fn pack_bound_mod_slots(&self) -> &[usize] {
        self.pack_post
            .as_ref()
            .and_then(|(_, post)| post.as_ref())
            .map_or(&[], pack_post::PackPost::bound_mod_slots)
    }
    /// Whether the running Horizon pack's terrain takes the quads' looks.
    pub(super) fn native_looks(&self) -> bool {
        self.executor.is_some_and(|c| c.looks)
    }
    /// Whether sections carry their quads' looks: the game meshes the world again when it
    /// changes. Their buffers are made empty or dropped only then; a renderer that takes the
    /// world (`take_world`) takes them with it, and one that doesn't starts without looks, with
    /// every section meshed again.
    pub fn terrain_looks(&self) -> bool {
        self.terrain_encoding.looks.terrain
    }
    /// Before a world frame, the arenas' looks follow the pack that runs: a pack replaced by
    /// another that takes them too (the picker drops one and loads the other in a frame) leaves
    /// them as they are.
    pub(super) fn follow_terrain_looks(&mut self, looks: terrain_layout::Looks) {
        if looks.terrain != self.terrain_encoding.looks.terrain {
            self.set_terrain_looks(looks.terrain);
        }
        let rays = looks.rays;
        if rays != self.terrain_encoding.looks.rays {
            // Off: the sections' copies go now, not each with its next mesh.
            let mut dropped = 0;
            for (_, s, _) in self.sections.iter_mut().filter(|_| !rays) {
                dropped += s.ray_looks.iter().map(|l| size_of_val(&**l)).sum::<usize>();
                s.ray_looks = Default::default();
            }
            log::info!(
                "Horizon renderer: ray scene looks {}",
                if rays {
                    "on".to_owned()
                } else {
                    format!("off, {dropped} bytes of section copies dropped")
                }
            );
        }
    }
    /// Whether the ray scene keeps the terrain's looks (`ray_looks`): the game meshes the world
    /// again when it changes, as for `terrain_looks`.
    pub fn ray_looks(&self) -> bool {
        self.terrain_encoding.looks.rays
    }
    /// Sections uploaded from now on carry their quads' looks (`on`), or none; the arenas'
    /// pages get or lose their buffers of looks. The game meshes the world again. Where an
    /// arena's pages no longer hold (`Arena::set_looks`: their most changes, as a translucent
    /// page's does with looks, or a page got no looks), every section goes now, as on a change
    /// of layout, and new pages keep to the limit. So do they when looks turn on: a resident
    /// section's looks are the new buffers' zeros (face 0, down), and this frame draws before the
    /// game meshes the world again.
    fn set_terrain_looks(&mut self, on: bool) {
        log::info!(
            "Horizon renderer: terrain quad looks {}",
            if on { "on" } else { "off" }
        );
        self.look_groups = (self.looks_layout.clone())
            .filter(|_| on)
            .map(|layout| looks::LookGroups::new(&self.device, layout));
        let mut holds = self.arena.set_looks(&self.device, on);
        if let Some(arena) = &mut self.translucent_arena {
            holds &= arena.set_looks(&self.device, on);
        }
        if !holds || on {
            self.sections_dropped |=
                !self.sections.is_empty() || !self.lods.is_empty() || self.lod_pending.is_some();
            self.clear_sections(self.layout);
            // Flat draws size a translucent page's table by it when they make the table: it
            // changes with `clear_sections`, which drops the tables.
            if let (Some(flat), Some(arena)) = (&mut self.flat, &self.translucent_arena) {
                flat.set_translucent_page_vertices(arena.page_vertices());
            }
        }
    }
    /// The running Horizon pack's name, from its manifest.
    pub fn native_pack_name(&self) -> Option<&str> {
        self.pack_metadata.as_ref().map(|pack| pack.name.as_str())
    }
    /// The running Horizon pack's `[[entity_materials]]` id for `name` as what `kind` draws (an
    /// entity type, a block entity's block, an item); 0 without one.
    pub fn native_entity_material(&self, name: &str, kind: native_entity::EntityKind) -> u32 {
        self.pack_metadata.as_ref().map_or(0, |pack| {
            let materials = &pack.entity_materials;
            horizon_shader_api::manifest::entity_material(materials, name, kind as u32)
        })
    }
    /// The running Horizon pack names block entities in `[[entity_materials]]`: they are drawn
    /// one by one each frame then, for their ids, rather than kept on the GPU.
    pub fn native_block_entity_materials(&self) -> bool {
        (self.pack_metadata.as_ref()).is_some_and(|pack| {
            pack.entity_materials
                .iter()
                .any(|m| !m.block_entities.is_empty())
        })
    }
    /// `screenshot-sequence`: waits (30 seconds at most) for the frame just drawn to finish on
    /// the GPU, and takes the centre depth a `shaders/` pack copied in it, which its next frame
    /// reads: that frame's, or an error, never an older one. The last frame's PNG has already
    /// waited for it, without a limit, as `screenshot` does.
    pub fn finish_sequence_frame(&mut self) -> Result<()> {
        gpu_wait::wait(&self.device, None, Some(std::time::Duration::from_secs(30)))
            .map_err(|e| format!("the frame didn't finish on the GPU: {e}"))?;
        if self.device_lost() {
            return Err("the graphics device was lost".into());
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.take_center_depth(&self.device)?;
        }
        Ok(())
    }
    /// As `set_shader_pack` with a pack, but its pipelines build on a thread of their own while
    /// the game keeps drawing without one: the driver compiles a big pack's programs for seconds.
    /// `poll_shader_pack` runs it once they are built. `label` and `started` come back with it.
    pub fn load_shader_pack(
        &mut self,
        dimension: i32,
        pack: horizon_shaders::Post,
        block_ids: Vec<i32>,
        label: String,
        started: std::time::Instant,
    ) {
        let device = self.device.clone();
        let queue = self.queue.clone();
        let adapter = self.adapter.clone();
        let format = self.output.frame.format;
        let atlas = self
            .pack_atlases
            .colour
            .as_ref()
            .map(|a| (a.view.clone(), a.size()));
        let input = self.pack_terrain_input();
        let sprite_rects = self
            .pack_atlases
            .colour
            .as_ref()
            .filter(|_| input != TerrainInput::Attributes)
            .map_or_else(Vec::new, |a| a.rects_table());
        let material_maps = self
            .pack_atlases
            .materials
            .as_ref()
            .map(|a| [a[0].view.clone(), a[1].view.clone()]);
        let lightmap = self.lightmap_view.clone();
        let gui_size = self
            .hud
            .atlas_texture
            .as_ref()
            .map_or([1, 1], |t| [t.width(), t.height()]);
        let celestial = self
            .hud
            .atlas_texture
            .as_ref()
            .map(|t| t.create_view(&Default::default()));
        let table = (self.flat.as_ref())
            .filter(|_| input == TerrainInput::Flat)
            .map(|f| f.draw_layout.clone());
        let terrain = self.pack_atlases.colour.is_some();
        let clouds = self.cloud_bindings.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = cancel.clone();
        let progress = Arc::new(pack_post::CompileProgress::default());
        let worker_progress = progress.clone();
        let build = move || {
            let world = pack_post::World {
                atlas,
                sprite_rects: &sprite_rects,
                material_maps,
                lightmap,
                gui_size,
                terrain: terrain.then(|| pack_post::Geometry {
                    buffers: input.buffers(),
                    table: table.as_ref(),
                    depth_write: true,
                    atlas: None,
                    material_maps: true,
                    ids: None,
                    cull: true,
                }),
                block_ids: &block_ids,
                celestial,
                clouds: Some(&clouds),
                weather: true,
                hand: true,
            };
            pack_post::PackPost::with_progress(
                &device,
                &queue,
                &adapter,
                pack,
                format,
                world,
                (&cancelled, &worker_progress),
            )
            .map(|p| p.with_attribute_ids(|| block_ids))
        };
        // A pack is not the game's code: a panic building it turns the pack off (#3525).
        // Video memory running out under it is neither's fault, whatever else failed after it:
        // nothing it built is kept (error scopes are each thread's own).
        let scoped = self.device.clone();
        let build = move || {
            let memory = scoped.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let built = crate::crash::contain(build);
            match pollster::block_on(memory.pop()) {
                Some(_) => Ok(Err(pack_post::Refused::no_room())),
                None => built,
            }
        };
        self.retire_pack_loading();
        // wgpu validates each of the pack's modules again, and runs its backend, on this thread.
        #[cfg(feature = "test-support")]
        let fail = FAIL_CLASSIC_PACK_THREAD.with(|flag| flag.replace(false));
        #[cfg(not(feature = "test-support"))]
        let fail = false;
        let thread = if fail {
            Err(std::io::Error::other("injected shader pack thread failure"))
        } else {
            horizon_shaders::spawn_on_glsl_stack("Shader pack", build)
        };
        match thread {
            Ok(thread) => {
                // The last pack doesn't draw this dimension meanwhile.
                self.replace_pack_post(None);
                self.pack_loading = Some(PackLoading {
                    dimension,
                    thread,
                    label,
                    started,
                    progress,
                    _cancel: CancelOnDrop(cancel),
                });
            }
            Err(e) => {
                log::error!("shader pack {label}: no thread to build it on: {e}");
                // Off for this dimension, as a pack that fails, not tried again every frame.
                self.replace_pack_post(Some((dimension, None)));
            }
        }
    }
    /// The pack `load_shader_pack` builds, once its thread is done: it runs from now on, as
    /// `set_shader_pack` would run it. Its dimension, label, start and what `set_shader_pack`
    /// returns.
    pub fn poll_shader_pack(
        &mut self,
    ) -> Option<(
        i32,
        String,
        std::time::Instant,
        std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused>,
    )> {
        self.retired_pack_builds.reap_finished();
        if !self.pack_loading.as_ref()?.thread.is_finished() {
            return None;
        }
        let loading = self.pack_loading.take()?;
        let built = match loading.thread.join() {
            Ok(Ok(built)) => built,
            Ok(Err(panic)) => Err(pack_post::Refused {
                reason: format!("building it panicked: {panic}"),
                notes: Vec::new(),
            }),
            Err(_) => Err(pack_post::Refused {
                reason: "its thread panicked".into(),
                notes: Vec::new(),
            }),
        };
        let report = self.install_shader_pack(loading.dimension, built.map(Some));
        Some((loading.dimension, loading.label, loading.started, report))
    }
    /// Whether a shader pack (either `shaders/` or Horizon native) is still building in the
    /// background.
    pub fn shader_pack_loading(&self) -> bool {
        self.pack_loading.is_some() || self.native_pack_loader.is_loading()
    }

    /// Finished and scheduled pipelines, once a classic pack has planned its jobs.
    pub fn shader_job_counts(&self) -> Option<(usize, usize)> {
        self.pack_loading.as_ref()?.progress.counts()
    }

    /// Whether the classic shader pack has a running build.
    pub fn classic_shader_pack_loading(&self) -> bool {
        self.pack_loading.is_some()
    }
    /// Whether a Horizon native shader pack is still building in the background
    /// (`load_native_shader_pack`).
    pub fn native_pack_loading(&self) -> bool {
        self.native_pack_loader.is_loading()
    }
    /// Cancels any queued or in-flight background build of a Horizon native shader pack.
    pub fn cancel_native_shader_pack(&mut self) {
        self.native_pack_loader.cancel();
    }
    /// The finalized classic pack's material-map demand, even while no maps are loaded.
    pub fn shader_pack_material_maps(&self) -> bool {
        self.pack_post
            .as_ref()
            .and_then(|(_, post)| post.as_ref())
            .is_some_and(pack_post::PackPost::needs_material_maps)
    }
    /// The game won't give this renderer the pack whose world it holds (`world_held`): its
    /// load failed. Unless a pack of Horizon's runs, the world follows no pack again.
    pub fn release_world(&mut self) {
        if self.external.is_none() {
            self.world_held = false;
        }
    }
    /// Drops the running shader pack, of either kind.
    pub fn drop_shader_packs(&mut self) {
        self.unload_shader_pack();
        self.pack_atlases.release();
    }
    /// Moves any active classic pack build into `retired_pack_builds`, cancelling it without
    /// detaching its thread.
    fn retire_pack_loading(&mut self) {
        if let Some(loading) = self.pack_loading.take() {
            self.retired_pack_builds.retire(loading);
        }
    }
    /// Cancels and joins all active or retired shader pack build threads (classic and native)
    /// before tearing down the renderer's GPU queue, surface, and device.
    pub(super) fn join_pack_builds(&mut self) {
        self.retire_pack_loading();
        self.retired_pack_builds.join_all();
        self.native_pack_loader.shutdown();
    }
    /// Drops the running shader pack for its `shaders/` pack to be loaded again (its options or
    /// the tags its ids read changed). The block atlases stay: they are made from the game's
    /// sprites, not from the pack, and `pack_inputs` makes them again only where those changed.
    pub fn unload_shader_pack(&mut self) {
        self.world_held = false;
        self.retire_pack_loading();
        self.native_pack_loader.cancel();
        self.replace_pack_post(None);
        self.replace_executor(None);
        self.separate_ao = false;
    }
    /// Drops the running `shaders/` pack for the next frame to load it again with atlases made
    /// for the current options, without cancelling a Horizon pack's background build or its
    /// running pipeline (#23294).
    pub(super) fn unload_classic_shader_pack(&mut self) {
        self.world_held = false;
        self.retire_pack_loading();
        self.pack_post = None;
        self.pack_loads = self.pack_loads.wrapping_add(1);
        self.separate_ao = false;
    }
    /// Sets whether shader pack terrain inputs pass vertex alpha to `hz_Color.a` (`separateAo=true`).
    pub fn set_separate_ao(&mut self, separate_ao: bool) {
        if self.separate_ao != separate_ao {
            self.separate_ao = separate_ao;
            if let Some(atlas) = &mut self.pack_atlases.colour {
                atlas.separate_ao = separate_ao;
            }
        }
    }
    /// Lava's sprite layers (still and flowing), whose faces a pack's solid terrain draws.
    pub fn set_pack_lava_layers(&mut self, layers: Vec<u16>) {
        self.pack_lava_layers = layers;
    }
    /// Builds one of Horizon's own shader packs on a background worker thread while the
    /// currently running pack (if any) keeps drawing. A newer call supersedes and cancels any
    /// earlier in-flight build (latest-wins).
    ///
    /// `prepare` runs on the worker thread and produces the checked pack data plus caller metadata
    /// `M`, or `Err(problems)`. Poll with [`Self::poll_native_shader_pack`] or block
    /// deterministically with [`Self::wait_native_shader_pack`].
    pub fn load_native_shader_pack<C, M, F>(
        &mut self,
        context: C,
        prepare: F,
    ) -> std::result::Result<(), (C, String)>
    where
        C: Send + 'static,
        M: Send + 'static,
        F: FnOnce(
                &std::sync::atomic::AtomicBool,
            ) -> std::result::Result<(NativePackData, M), Vec<String>>
            + Send
            + 'static,
    {
        let device = self.device.clone();
        let queue = self.queue.clone();
        let adapter = self.adapter.clone();
        let native_pbr = self.native_pbr_maps();
        let owned = native_pack_async::OwnedTerrainShape {
            globals: self.terrain_layout.clone(),
            flat: self.flat.as_ref().map(|f| f.draw_layout.clone()),
            sprites: self.terrain_sprites,
            sprite_views: self.sprite_views.clone(),
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            overlay: self.output.frame.overlay_format,
            msaa: self.msaa.built(),
            entities: self.entity_bindings.clone(),
            retained_entities: self.static_entity_pipeline.get_bind_group_layout(1),
            weather_groups: [
                self.weather.entity_layout.clone(),
                self.weather.time_layout.clone(),
            ],
            pbr: native_pbr,
            entity_maps: self.shared_material_maps.clone(),
            looks_layout: self.looks_layout.clone(),
            mesh: self
                .mesh_terrain
                .as_ref()
                .map(|m| m.mesh_shape(&self.device)),
            indirect: self
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION),
        };
        let snapshot = self.native_build_snapshot();
        self.native_pack_loader
            .submit(context, move |cancel| {
                use std::sync::atomic::Ordering;
                if cancel.load(Ordering::Relaxed) {
                    return native_pack_async::WorkerOutcome::Cancelled;
                }
                let (
                    (report, constants, sprite_tags, sprite_materials, sprite_textures, lights),
                    meta,
                ) = match prepare(cancel) {
                    Ok(prepared) => prepared,
                    Err(_) if cancel.load(Ordering::Relaxed) => {
                        return native_pack_async::WorkerOutcome::Cancelled;
                    }
                    Err(problems) => {
                        return native_pack_async::WorkerOutcome::Refused(problems);
                    }
                };
                if cancel.load(Ordering::Relaxed) {
                    return native_pack_async::WorkerOutcome::Cancelled;
                }
                let terrain_looks = match looks::wanted(&adapter, report.looks()) {
                    Ok(wanted) => wanted,
                    Err(why) => return native_pack_async::WorkerOutcome::Refused(vec![why]),
                };
                let looks_layout = terrain_looks.then(|| {
                    owned
                        .looks_layout
                        .clone()
                        .unwrap_or_else(|| looks::layout(&device))
                });
                let metadata = native_pack::Metadata::of(&report);
                let terrain = owned.as_shape(
                    &sprite_tags,
                    &sprite_materials,
                    &sprite_textures,
                    looks_layout.as_ref(),
                );
                match native_pack::NativePack::new_cancellable(
                    &device, &queue, &terrain, report, &constants, lights, cancel,
                ) {
                    Ok((pack, labels)) => native_pack_async::WorkerOutcome::Ready {
                        built: Box::new(native_pack_async::BuiltNativePack {
                            pack,
                            labels,
                            metadata,
                            looks_layout,
                            snapshot,
                        }),
                        meta: Box::new(meta),
                    },
                    Err(native_pack::BuildError::Cancelled) => {
                        native_pack_async::WorkerOutcome::Cancelled
                    }
                    Err(native_pack::BuildError::Refused(why)) => {
                        native_pack_async::WorkerOutcome::Refused(vec![why])
                    }
                }
            })
            .map_err(|(context, e)| (context, format!("no thread to build shader pack on: {e}")))
    }
    fn native_build_snapshot(&self) -> native_pack_async::BuildSnapshot {
        native_pack_async::BuildSnapshot {
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            sprite_views_generation: self.sprite_views_generation,
        }
    }
    /// Non-blocking poll for a finished background native shader pack build. Installs the pack
    /// into the renderer when ready.
    pub fn poll_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
    ) -> Option<NativePackOutcome<C, M>> {
        let done = self.native_pack_loader.poll()?;
        Some(self.finish_native_shader_pack(done))
    }
    /// Waits for any in-flight background native shader pack build to finish and installs it.
    /// Returns `None` if no native pack build is in flight.
    pub fn wait_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
    ) -> Option<NativePackOutcome<C, M>> {
        let done = self.native_pack_loader.wait()?;
        Some(self.finish_native_shader_pack(done))
    }
    fn finish_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
        done: native_pack_async::CompletedJob,
    ) -> NativePackOutcome<C, M> {
        let context = *done
            .context
            .downcast::<C>()
            .expect("native shader pack context type");
        let outcome = match done.outcome {
            Ok(outcome) => outcome,
            Err(panic) => {
                return NativePackOutcome::Refused {
                    context,
                    problems: vec![format!("building it panicked: {panic}")],
                };
            }
        };
        match outcome {
            native_pack_async::WorkerOutcome::Cancelled => NativePackOutcome::Cancelled,
            native_pack_async::WorkerOutcome::Refused(problems) => {
                NativePackOutcome::Refused { context, problems }
            }
            native_pack_async::WorkerOutcome::Ready { built, meta } => {
                let meta = *meta
                    .downcast::<M>()
                    .expect("native shader pack metadata type");
                if built.snapshot != self.native_build_snapshot() {
                    return NativePackOutcome::Stale;
                }
                self.world_held = false;
                if self.output.frame.format != LINEAR_FRAME
                    && !std::mem::replace(&mut self.frame_kept_logged, true)
                {
                    log::info!(
                        "Horizon renderer: the {:?} frame stays until the renderer is made again; a shader pack picked or dropped since runs on it",
                        self.output.frame.format
                    );
                }
                if let Some(layout) = built.looks_layout {
                    self.looks_layout.get_or_insert(layout);
                }
                if let Some(refused) = self.replace_executor(Some(Box::new(built.pack))) {
                    return NativePackOutcome::Refused {
                        context,
                        problems: vec![refused],
                    };
                }
                self.pack_metadata = Some(built.metadata);
                self.replace_pack_post(None);
                self.pack_atlases.release();
                NativePackOutcome::Installed {
                    context,
                    labels: built.labels,
                    meta,
                }
            }
        }
    }
    /// Runs the sky, material and post stages of one of Horizon's own shader packs from now
    /// on (`None`: no pack), with its options' values; replaces a `shaders/` pack. Returns the
    /// stages' labels; on an error the pack that ran keeps running.
    pub fn set_native_shader_pack(
        &mut self,
        pack: Option<NativePackData>,
    ) -> std::result::Result<Vec<String>, String> {
        self.native_pack_loader.cancel();
        self.world_held = false;
        let linear = pack.is_some();
        if (linear || self.output.frame.format == LINEAR_FRAME)
            && linear != (self.output.frame.format == LINEAR_FRAME)
            && !std::mem::replace(&mut self.frame_kept_logged, true)
        {
            log::info!(
                "Horizon renderer: the {:?} frame stays until the renderer is made again; a shader pack picked or dropped since runs on it",
                self.output.frame.format
            );
        }
        let Some((report, constants, sprite_tags, sprite_materials, sprite_textures, lights)) =
            pack
        else {
            self.replace_executor(None);
            return Ok(Vec::new());
        };
        let terrain_looks = looks::wanted(&self.adapter, report.looks())?;
        if terrain_looks && self.looks_layout.is_none() {
            self.looks_layout = Some(looks::layout(&self.device));
        }
        let native_pbr = self.native_pbr_maps();
        let mesh_shape = self
            .mesh_terrain
            .as_ref()
            .map(|m| m.mesh_shape(&self.device));
        let terrain = native_material::TerrainShape {
            globals: &self.terrain_layout,
            flat: self.flat.as_ref().map(|f| &f.draw_layout),
            sprites: self.terrain_sprites,
            sprite_views: &self.sprite_views,
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            overlay: self.output.frame.overlay_format,
            msaa: self.msaa.built(),
            sprite_tags: &sprite_tags,
            sprite_materials: &sprite_materials,
            sprite_textures: &sprite_textures,
            entities: &self.entity_bindings,
            retained_entities: &self.static_entity_pipeline.get_bind_group_layout(1),
            weather_groups: [&self.weather.entity_layout, &self.weather.time_layout],
            pbr: native_pbr.as_ref(),
            entity_maps: self.shared_material_maps.each_ref().map(Option::as_ref),
            looks: self.looks_layout.as_ref().filter(|_| terrain_looks),
            mesh: mesh_shape.as_ref(),
            indirect: self
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION),
        };
        let metadata = native_pack::Metadata::of(&report);
        let (pack, labels) = native_pack::NativePack::new(
            &self.device,
            &self.queue,
            &terrain,
            report,
            &constants,
            lights,
        )?;
        if let Some(refused) = self.replace_executor(Some(Box::new(pack))) {
            return Err(refused);
        }
        self.pack_metadata = Some(metadata);
        self.replace_pack_post(None);
        self.pack_atlases.release();
        Ok(labels)
    }

    pub(super) fn pack_terrain_input(&self) -> TerrainInput {
        if self.pack_terrain_flat {
            TerrainInput::Flat
        } else if self.pack_terrain_storage {
            TerrainInput::Section
        } else {
            TerrainInput::Attributes
        }
    }

    /// Translate against the geometry the renderer can actually bind. A pack that
    /// fills the vertex storage budget with its own buffers needs attribute inputs.
    pub fn translate_pack(
        &mut self,
        pack: &horizon_shaders::Pack,
        folder: &str,
        properties: &horizon_shaders::Properties,
        macros: &horizon_shaders::Macros,
    ) -> std::result::Result<horizon_shaders::Post, pack_post::Refused> {
        let translate =
            |inputs: &_| horizon_shaders::load_post(pack, folder, properties, macros, inputs);
        let post = translate(&self.pack_inputs()?);
        if self.pack_terrain_input() == TerrainInput::Section
            && self
                .device
                .features()
                .contains(wgpu::Features::VERTEX_WRITABLE_STORAGE)
            && !TerrainInput::fits(
                &post,
                self.device.limits().max_storage_buffers_per_shader_stage,
            )
        {
            drop(post);
            self.pack_terrain_storage = false;
            let terrain = self
                .pack_atlases
                .colour
                .as_ref()
                .map(|atlas| atlas.terrain_inputs(TerrainInput::Attributes));
            return Ok(translate(&self.pack_program_inputs(terrain)));
        }
        Ok(post)
    }

    /// What a shader pack's gbuffers programs read from Horizon's geometry: the sky's, and
    /// terrain's in the pack's block atlas (made here when missing; none when it does not fit).
    /// Refused where video memory has no room for the atlas: none is kept then.
    /// Use `translate_pack` to also account for the pack's own storage bindings.
    pub fn pack_inputs(
        &mut self,
    ) -> std::result::Result<horizon_shaders::GameInputs, pack_post::Refused> {
        let terrain = self.pack_terrain_inputs()?;
        Ok(self.pack_program_inputs(terrain))
    }

    fn pack_program_inputs(
        &self,
        terrain: Option<horizon_shaders::GbuffersInputs>,
    ) -> horizon_shaders::GameInputs {
        // A geometry stage reads flat draws' vertices itself, through their index buffer.
        let terrain_geometry = terrain
            .as_ref()
            .filter(|_| self.pack_terrain_flat)
            .cloned()
            .map(|mut inputs| {
                inputs.declarations.push_str(
                    "layout(set = 5, binding = 0) readonly buffer HzIndices { uint hz_indices[]; };\n",
                );
                horizon_shaders::GeometryInputs {
                    inputs,
                    // Flat terrain inputs pull their own vertex (`PULL_FLAT`, `gl_VertexIndex` → `hz_vertex_index`).
                    pull: String::new(),
                    index: "hz_indices[@]".to_owned(),
                }
            });
        horizon_shaders::GameInputs {
            split_terrain_parts: tiled_solid_gpu(&self.info),
            terrain_geometry,
            entity_geometry: Some(pack_entities::geometry_inputs()),
            sky: Some(pack_sky::inputs()),
            celestial: Some(pack_sky::celestial_inputs()),
            entities: Some(pack_entities::inputs()),
            clouds: Some(pack_entities::cloud_inputs()),
            weather: Some(pack_weather::inputs()),
            lines: Some(pack_lines::inputs()),
            lines_widened_by_pack: Some(pack_lines::widened_by_pack()),
            hand: Some(pack_hand::inputs()),
            mod_programs: crate::mod_pipelines::pack_program_requests(),
            ..pack_atlas::game_terrain(terrain, &self.pack_lava_layers, true)
        }
    }

    fn pack_terrain_inputs(
        &mut self,
    ) -> std::result::Result<Option<horizon_shaders::GbuffersInputs>, pack_post::Refused> {
        let flat = self.flat.is_some() && self.flat_on;
        // Vanilla's padding counts the anisotropy bit only with anisotropic filtering.
        let anisotropy_bit = pack_anisotropy_bit(self.texture_filtering, self.max_anisotropy);
        let sprites = pack_atlas::Sprites {
            arrays: &self.sprite_textures,
            split: self.sprite_split,
            native: &self.sprite_native,
            maps: self.pbr_maps.as_deref(),
            flat,
            mip_option: self.mipmap_option,
            anisotropy_bit,
        };
        // The queue first waits for the frame on the submit thread, so the device can be
        // waited for.
        let queue: &wgpu::Queue = &self.queue;
        if !self.pack_atlases.ready(&self.device, queue, &sprites) {
            return Err(pack_post::Refused::no_room());
        }
        self.pack_terrain_flat = flat;
        self.pack_terrain_storage = flat || TerrainInput::can_pull(&self.adapter, &self.device);
        let input = self.pack_terrain_input();
        let separate_ao = self.separate_ao;
        Ok(self.pack_atlases.colour.as_mut().map(|atlas| {
            atlas.separate_ao = separate_ao;
            atlas.terrain_inputs(input)
        }))
    }
    /// The macros this renderer gives shader packs: the GL extensions this device has
    /// (subgroups, when it has them), and the vendor, renderer and mipmap levels
    /// (`Macros::define_renderer`).
    pub fn define_pack_macros(&self, macros: &mut horizon_shaders::Macros) {
        macros.define_renderer(self.mipmaps);
        if self.device.features().contains(wgpu::Features::SUBGROUP) {
            for ext in [
                "basic",
                "vote",
                "arithmetic",
                "ballot",
                "shuffle",
                "shuffle_relative",
            ] {
                macros.define(format!("MC_GL_KHR_shader_subgroup_{ext}"), "");
            }
        }
    }

    /// The running `shaders/` pack has found no room in video memory for what it draws into for
    /// too many frames in a row (`PackPost::out_of_room`): the game turns it off
    /// (`set_shader_pack` without a pack), which frees what it holds, before the frames given
    /// up end the game (`frame_given_up`).
    pub fn shader_pack_out_of_room(&self) -> bool {
        matches!(&self.pack_post, Some((_, Some(post))) if post.out_of_room())
    }
    /// The dimension the shader pack was last set for.
    pub fn shader_pack_dimension(&self) -> Option<i32> {
        let loading = self.pack_loading.as_ref().map(|l| l.dimension);
        loading.or_else(|| self.pack_post.as_ref().map(|p| p.0))
    }
}
