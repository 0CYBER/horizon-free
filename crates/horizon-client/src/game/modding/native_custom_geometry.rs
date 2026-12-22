//! The typed submission surface; renderer storage is never exposed to mods.
use super::Game;
use super::mods;
use glam::{DVec3, Mat4, Vec3};
use horizon_client::block_entity_render;
use horizon_client::mesher::Vertex;
use horizon_client::screen_effects::{CameraQuads, sampling};
use horizon_client::text::Text;
use horizon_client::world_geometry::{self, ModelBatch, WorldGeometry};
use horizon_client::world_primitives::{MAX_BEAM_HEIGHT, text_unit};
use mod_api::{
    DrawError, InstanceError, ModelInstance, ModelRef, PipelineDrawError, PipelineQuad,
    RenderLevelStage, RenderPipelineRef, WorldBeam, WorldDrawUsage, WorldLine, WorldQuad,
    WorldText,
};

impl Game<'_> {
    /// A camera-space quad in solid `argb`, of the atlas's white texel.
    pub(super) fn native_camera_quad(
        &self,
        draw: &mut CameraQuads,
        corners: [[f32; 3]; 4],
        argb: u32,
    ) -> bool {
        self.native_camera_sprite(draw, "horizon/white", corners, [[0.5; 2]; 4], argb)
    }
    /// A camera-space quad of sprite `name`, sampled as `ScreenEffects::build` samples it; false
    /// for an unknown sprite or a coordinate that is not finite.
    pub(super) fn native_camera_sprite(
        &self,
        draw: &mut CameraQuads,
        name: &str,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        argb: u32,
    ) -> bool {
        let Some(r) = self.gui.atlas.sprites.get(name) else {
            return false;
        };
        let flags = self.gui.atlas.flags.get(name).copied();
        let sampling = flags.map_or(0, sampling);
        draw.push(corners, uv, [r.u0, r.v0, r.u1, r.v1], argb, sampling)
    }
    /// `DebugRenderer.refreshRendererList`: the active renderers are replaced by those the mods
    /// push now whose entries are on. Runs at start, at login and when the selection changes.
    pub(in crate::game) fn refresh_debug_renderers(&mut self) {
        let renderers = mods::debug_renderers(self.options.execution_role);
        let reduced = self.reduced_debug_info();
        self.debug_renderers = self
            .debug_entries
            .active_renderers(renderers, self.debug, reduced);
    }
    /// `DebugRenderer.emitGizmos`'s first half: a selection the list has not seen refreshes it.
    fn follow_debug_selection(&mut self) {
        let version = self.debug_entries.enabled_version();
        if self.debug_renderers_version != Some(version) {
            self.debug_renderers_version = Some(version);
            self.refresh_debug_renderers();
        }
    }
    /// One view's geometry, the last view's gone first. `title` views draw no world: the
    /// title and connect screens have no mod geometry, so none outlives leaving a world.
    /// Returns the view's native gizmos separately to keep their original line pass.
    pub(super) fn fill_world_geometry(
        &mut self,
        title: bool,
        camera: [f64; 3],
        view: Mat4,
        alpha: f64,
        draw: &mut WorldGeometry,
        entities: &mut Vec<Vertex>,
    ) -> horizon_client::gizmos::Gizmos {
        let white = self.gui.atlas.sprites["horizon/white"];
        draw.reset(
            camera,
            view,
            [(white.u0 + white.u1) * 0.5, (white.v0 + white.v1) * 0.5],
        );
        let builtin = self.debug_entry("entity_hitboxes");
        if title {
            return self.debug_gizmos(alpha as f32, camera, builtin);
        }
        draw.set_model_cut(entities.len() as u32);
        // Seconds of game time, wrapping every hour (72,000 ticks) so f32 keeps sub-tick steps.
        draw.set_time(((self.world.game_time.rem_euclid(72_000) as f64 + alpha) / 20.0) as f32);
        let view = mod_api::WorldRenderView::new(camera, alpha as f32, self.world.game_time);
        // RenderLevelStageEvent's stages in frame order, so each one's output follows the
        // last's; custom geometry and the debug renderers draw with the last, AfterLevel.
        let (last, earlier) = RenderLevelStage::ALL.split_last().expect("stages");
        for &stage in earlier {
            draw.begin_stage(stage);
            self.native_render_level_stage(stage, &view, draw);
        }
        draw.begin_stage(*last);
        self.native_submit_custom_geometry(&view, draw);
        self.follow_debug_selection();
        let control = mod_api::DebugRendererControl::new(builtin);
        let hitboxes = ((builtin || !self.debug_renderers.is_empty())
            && mod_api::__private::enabled_listened(mod_api::HookId::DebugRendererView))
        .then(|| {
            let mut hitboxes = std::mem::take(&mut self.debug_hitboxes);
            self.native_debug_hitboxes(alpha as f32, &mut hitboxes);
            hitboxes
        });
        if builtin && let Some(hitboxes) = &hitboxes {
            self.native_debug_renderer_view(
                mod_api::ENTITY_HITBOX_RENDERER,
                &view,
                draw,
                hitboxes,
                &control,
            );
        }
        let custom = mod_api::DebugRendererControl::new(false);
        for id in &self.debug_renderers {
            self.native_debug_renderer_draw(id, &view, draw);
            if let Some(hitboxes) = &hitboxes {
                self.native_debug_renderer_view(id, &view, draw, hitboxes, &custom);
            }
        }
        self.native_render_level_stage(*last, &view, draw);
        self.commit_model_instances(draw, DVec3::from(camera), entities);
        let gizmos = self.debug_gizmos(
            alpha as f32,
            camera,
            builtin && !control.builtin_cancelled(),
        );
        if let Some(mut hitboxes) = hitboxes {
            hitboxes.clear();
            self.debug_hitboxes = hitboxes;
        }
        gizmos
    }
    /// Submit unlit ARGB world lines atomically. Invalid coordinates or widths,
    /// or a batch exceeding the view's fixed capacity, leave the batch unchanged.
    pub(super) fn native_world_draw_lines(
        &self,
        draw: &mut WorldGeometry,
        lines: &[WorldLine],
    ) -> Result<(), DrawError> {
        draw.lines(lines)
    }
    /// Submit unlit, alpha-blended world quads atomically, using the white atlas texel.
    pub(super) fn native_world_draw_quads(
        &self,
        draw: &mut WorldGeometry,
        quads: &[WorldQuad],
    ) -> Result<(), DrawError> {
        draw.quads(quads)
    }
    /// A beacon's beam, as `BeaconRenderer.submitBeaconBeam` draws one at this view's game
    /// time: its colour's alpha scales the beacon's own (the core's 255, the glow's 32).
    pub(super) fn native_world_draw_beam(
        &self,
        draw: &mut WorldGeometry,
        beam: &WorldBeam,
    ) -> Result<(), DrawError> {
        // `beam` draws around the block's centre, half a block in from its corner.
        let corner =
            DVec3::from(beam.base) - DVec3::from(draw.camera()) - DVec3::new(0.5, 0.0, 0.5);
        if !corner.is_finite() || !corner.as_vec3().is_finite() {
            return Err(DrawError::NonFinite);
        }
        // BeaconRenderer's animation time: game time mod 40 plus the partial tick.
        let time = (draw.time() * 20.0).rem_euclid(40.0);
        let mut quads = Vec::new();
        block_entity_render::beam(
            Mat4::from_translation(corner.as_vec3()),
            block_entity_render::BeamShape {
                scale: 1.0,
                time,
                start: 0,
                height: beam.height.min(MAX_BEAM_HEIGHT) as i32,
                color: beam.color & 0xFF_FFFF,
                solid_radius: 0.2,
                glow_radius: 0.25,
            },
            self.gui.atlas.sprites["entity/beacon/beacon_beam"],
            &mut quads,
        );
        for v in &mut quads {
            let alpha = (v.color >> 24) * (beam.color >> 24) / 255;
            v.color = alpha << 24 | v.color & 0xFF_FFFF;
        }
        draw.atlas_quads(beam.depth, &quads)
    }
    /// A line of text facing the camera, laid out and drawn as a name tag's.
    pub(super) fn native_world_draw_text(
        &self,
        draw: &mut WorldGeometry,
        text: &WorldText,
    ) -> Result<(), DrawError> {
        let offset = DVec3::from(text.at) - DVec3::from(draw.camera());
        if !offset.is_finite() || !offset.as_vec3().is_finite() || !text.scale.is_finite() {
            return Err(DrawError::NonFinite);
        }
        if text.scale <= 0.0 {
            return Err(DrawError::InvalidWidth);
        }
        let unit = text_unit(text.scale, text.scale_with_distance, offset.length());
        // A huge scale far away overflows.
        if !unit.is_finite() {
            return Err(DrawError::NonFinite);
        }
        // A line of text is 9 font pixels tall, hung below its anchor: lift it by half.
        let line = [(
            Text::colored(text.text.as_str(), text.color & 0xFF_FFFF),
            f64::from(unit * 4.5),
        )];
        let mut quads = Vec::new();
        let patches = self.name_tag_quads(
            offset,
            &line,
            text.color >> 24,
            text.background,
            0,
            0,
            unit,
            &mut quads,
        );
        // Glyphs new to the atlas upload with this frame (`Game::text_patches`), drawn or not: the
        // glyph cache already counts them as uploaded.
        self.text_patches.borrow_mut().extend(patches);
        draw.atlas_quads(text.depth, &quads)
    }
    /// Submit quads drawn by a mod pipeline atomically: the handle is checked against the
    /// published pipelines once, then the batch is validated and queued or refused whole.
    pub(super) fn native_world_draw_pipeline_quads(
        &self,
        draw: &mut WorldGeometry,
        pipeline: RenderPipelineRef,
        quads: &[PipelineQuad],
    ) -> Result<(), PipelineDrawError> {
        let slot = self
            .pack
            .render
            .mod_pipelines
            .slot(pipeline)
            .map_err(PipelineDrawError::Pipeline)?;
        draw.pipeline_quads(slot, quads)
    }
    /// Queue one draw of a mod pipeline over the whole view, or refuse it: the handle is checked
    /// against the published pipelines, then the view's room for one quad.
    pub(super) fn native_world_draw_pipeline_screen(
        &self,
        draw: &mut WorldGeometry,
        pipeline: RenderPipelineRef,
    ) -> Result<(), PipelineDrawError> {
        let slot = self
            .pack
            .render
            .mod_pipelines
            .slot(pipeline)
            .map_err(PipelineDrawError::Pipeline)?;
        draw.pipeline_screen(slot)
    }
    /// Supply a per-frame shader-pack uniform declared by a registered pipeline's `PackBinding`.
    /// Unknown names or mismatched types are ignored without panicking.
    pub(super) fn native_world_draw_set_pack_uniform(
        &self,
        draw: &mut WorldGeometry,
        name: &str,
        value: mod_api::PackUniformValue,
    ) {
        if let Some((static_name, expected_ty)) =
            horizon_client_render::mod_pipelines::lookup_pack_uniform(name)
            && expected_ty == value.ty()
        {
            draw.set_pack_uniform(static_name, value);
        }
    }
    /// Report how the active shader pack (if any) handles `pipeline`.
    pub(super) fn native_world_draw_pack_override_state(
        &self,
        pipeline: RenderPipelineRef,
    ) -> mod_api::PackOverrideState {
        let Some(renderer) = self.renderer.as_ref() else {
            return mod_api::PackOverrideState::Inactive;
        };
        if renderer.shader_pack_kind().is_none() {
            return mod_api::PackOverrideState::Inactive;
        }
        let Ok(slot) = self.pack.render.mod_pipelines.slot(pipeline) else {
            return mod_api::PackOverrideState::Fallback;
        };
        if renderer.pack_bound_mod_slots().contains(&(slot as usize)) {
            mod_api::PackOverrideState::PackProgram
        } else {
            mod_api::PackOverrideState::Fallback
        }
    }
    /// Queue a write into a mod pipeline's buffer, or refuse it whole: the handle is checked
    /// against the published pipelines, the place and range against its buffers.
    pub(super) fn native_world_draw_write_pipeline_buffer(
        &self,
        draw: &mut WorldGeometry,
        pipeline: RenderPipelineRef,
        buffer: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), PipelineDrawError> {
        let pipelines = &self.pack.render.mod_pipelines;
        let slot = pipelines
            .slot(pipeline)
            .map_err(PipelineDrawError::Pipeline)?;
        let Some(built) = pipelines.built()[slot as usize].as_ref() else {
            return Err(PipelineDrawError::Pipeline(mod_api::RenderPipelineError::Invalid));
        };
        draw.write_pipeline_buffer(slot, &built.buffers, buffer, offset, bytes)?;
        // Kept as it is queued, so a frame that never prepares it loses nothing.
        let size = built.buffers[buffer as usize];
        horizon_client::gfx::mod_pipelines::keep_write(&built.id, buffer, size, offset, bytes);
        Ok(())
    }
    /// Queued counts and fixed capacities, shared by both depth modes and all listeners.
    /// Capacity is allocated during setup, never grown during submission.
    pub(super) fn native_world_draw_usage(&self, draw: &WorldGeometry) -> WorldDrawUsage {
        draw.usage()
    }
    /// Resolve `model` once and accept every copy, or leave the view unchanged.
    pub(super) fn native_world_draw_model_instances(
        &self,
        draw: &mut WorldGeometry,
        model: ModelRef,
        instances: &[ModelInstance],
    ) -> Result<(), InstanceError> {
        if instances.len() > 16_384 {
            return Err(InstanceError::CapacityExceeded);
        }
        horizon_client::world_geometry::validate_instances(instances)?;
        self.prepared_model_draws
            .borrow_mut()
            .reserve(instances.len().min(16_384));
        self.draw_validated_model_instances(draw, model, instances)
    }
    pub(super) fn draw_validated_model_instances(
        &self,
        draw: &mut WorldGeometry,
        model: ModelRef,
        instances: &[ModelInstance],
    ) -> Result<(), InstanceError> {
        self.draw_cached_model_instances(draw, model, instances, None)
    }
    pub(super) fn draw_cached_model_instances(
        &self,
        draw: &mut WorldGeometry,
        model: ModelRef,
        instances: &[ModelInstance],
        cached: Option<&[horizon_client::gfx::PreparedModelInstance]>,
    ) -> Result<(), InstanceError> {
        use mod_api::__private::game::Fields;
        let fields = model.fields();
        if fields.generation != self.standalone_geometry.generation() {
            return Err(InstanceError::Model(mod_api::ModelError::StaleModel));
        }
        let slot = self
            .resolve_instance_slot(fields.slot)
            .ok_or(InstanceError::Model(mod_api::ModelError::UnknownModel))?;
        let uploaded = self
            .renderer
            .as_ref()
            .and_then(|renderer| renderer.prepared_generation());
        #[cfg(test)]
        let uploaded = uploaded.or_else(horizon_client::gfx::test_prepared_generation);
        let gpu = !slot.translucent
            && !slot.block_state
            && super::native_block_entity_draw::prepared_route(
                self.pack_ids.is_some(),
                !self.native_shaders.picked.is_empty(),
                uploaded,
                fields.generation,
            );
        let mut staged = self.prepared_model_draws.borrow_mut();
        let start = staged.len();
        let mut gpu_left = if gpu {
            self.prepared_copy_room(start as u64, instances.len())
                .unwrap_or(0)
                .min(staged.capacity() - start)
        } else {
            0
        };
        let cut = draw.model_cut();
        let camera = DVec3::from(draw.camera());
        let mut builder = horizon_client::gfx::PreparedInstanceBuilder::default();
        let result = draw.submit_validated_model(
            ModelBatch {
                slot: fields.slot,
                generation: fields.generation,
                bounds: slot.bounds,
            },
            instances,
            self.view_frustum.as_ref(),
            |index, copy| {
                if slot.block_state || slot.translucent || (copy.color >> 24) < 0xff {
                    return self
                        .visit_terrain_copy(copy, camera, |_| {})
                        .then_some(false)
                        .ok_or(InstanceError::TerrainRefused);
                }
                if copy.overlay != 0
                    || copy.color != u32::MAX
                    || copy.hidden_faces != 0
                    || gpu_left == 0
                {
                    return Ok(false);
                }
                gpu_left -= 1;
                let instance = if let Some(records) = cached {
                    let mut record = records[index];
                    let delta = (DVec3::from(copy.origin) - camera).as_vec3();
                    for axis in 0..3 {
                        record.model[3][axis] += delta[axis];
                    }
                    record
                } else {
                    let mut instance = builder.instance(
                        world_geometry::row_major_3x4(copy.transform),
                        DVec3::from(copy.origin),
                        camera,
                        super::native_block_entity_draw::prepared_tint(copy.tint),
                        copy.light,
                    );
                    instance.tint[3] = (copy.tint >> 24) as f32 / 255.0;
                    instance
                };
                staged.push(horizon_client::gfx::PreparedModelDraw {
                    cpu_vertices: cut,
                    generation: copy.generation,
                    slot: copy.slot,
                    instance,
                });
                Ok(true)
            },
        );
        if result.is_err() {
            staged.truncate(start);
        }
        result
    }
    fn visit_terrain_copy(
        &self,
        copy: &world_geometry::ModelCopy,
        camera: DVec3,
        mut emit: impl FnMut(Vertex),
    ) -> bool {
        use horizon_client::{overlay, terrain_model};
        let shift = (DVec3::from(copy.origin) - camera).as_vec3();
        let pose = Mat4::from_translation(shift) * world_geometry::row_major_3x4(copy.transform);
        let options = terrain_model::NativeModelRenderOptions {
            tint: copy.tint & 0xFF_FFFF,
            color: copy.color,
            hidden_faces: copy.hidden_faces,
            ..Default::default()
        };
        let layers = &self.pack.render.sprite_layers;
        let sprite = |name: &str| {
            layers
                .get(name)
                .or_else(|| layers.get(name.strip_prefix("minecraft:")?))
                .copied()
        };
        let flash = match copy.overlay {
            1 => u32::from(255 - overlay::HURT_TEXEL[3]) << 16,
            code if code > overlay::WHITE => {
                (1 << 24) | (u32::from(255 - overlay::white_alpha(code - overlay::WHITE)) << 16)
            }
            _ => 0,
        };
        let mut visit = |faces: &[horizon_client::models::catalog::BakedFace]| {
            terrain_model::visit_model(
                faces,
                pose,
                copy.light,
                options,
                &sprite,
                |face, mut vertex| {
                    if face.quad.tint_index >= 0 && copy.tint >> 24 < 255 {
                        let alpha = (vertex.color >> 24) * (copy.tint >> 24) / 255;
                        vertex.color = (vertex.color & 0x00ff_ffff) | (alpha << 24);
                    }
                    vertex.light |= flash;
                    emit(vertex);
                },
            )
        };
        if let Some(state) = super::native_block_entity_draw::block_state_from_slot(copy.slot) {
            self.standalone_geometry
                .with_block_state_faces(state, visit)
                .unwrap_or(false)
        } else {
            self.pack
                .render
                .model_catalog
                .model_by_slot(copy.slot)
                .is_some_and(|model| visit(&model.faces))
        }
    }

    /// Bake copies the instance route could not take onto the entity stream: opaque standalone
    /// copies through the block-entity path (`mark_model_copies`, one run per overlay), then
    /// translucent copies and block-state models through `visit_terrain_copy`.
    pub(super) fn commit_model_instances(
        &mut self,
        draw: &mut WorldGeometry,
        camera: DVec3,
        entities: &mut Vec<Vertex>,
    ) {
        let mut run_overlay = None;
        let mut has_terrain_copies = false;
        for index in 0..draw.copy_count() {
            let copy = draw.copy(index);
            let Some(slot) = self.resolve_instance_slot(copy.slot) else {
                continue;
            };
            if slot.block_state || slot.translucent || (copy.color >> 24) < 0xff {
                has_terrain_copies = true;
                continue;
            }
            let Some(faces) = self.standalone_geometry.faces(copy.slot) else {
                continue;
            };
            let start = entities.len();
            if run_overlay != Some(copy.overlay) {
                run_overlay = Some(copy.overlay);
                self.mark_model_copies(start);
            }
            let visible = faces
                .iter()
                .filter(|face| !face.is_hidden(copy.hidden_faces));
            super::minecarts::emit_model_faces(
                visible.clone().copied().map(|face| (face, copy.light)),
                world_geometry::row_major_3x4(copy.transform),
                true,
                |index| (index >= 0).then_some(copy.tint & 0xFF_FFFF),
                entities,
            );
            let shift = (DVec3::from(copy.origin) - camera).as_vec3();
            let (quads, _) = entities[start..].as_chunks_mut::<4>();
            for quad in quads {
                for vertex in quad.iter_mut() {
                    vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
                    vertex.layer = copy.overlay;
                }
            }
            super::minecarts::scale_tint_alpha(&mut entities[start..], visible, copy.tint);
            if copy.color != u32::MAX {
                let abgr = (copy.color & 0xFF00_FF00)
                    | ((copy.color >> 16) & 0xFF)
                    | ((copy.color & 0xFF) << 16);
                for vertex in &mut entities[start..] {
                    vertex.color = horizon_client::hud_layout::multiply(vertex.color, abgr);
                }
            }
        }
        if has_terrain_copies {
            for index in 0..draw.copy_count() {
                let copy = draw.copy(index);
                let Some(slot) = self.resolve_instance_slot(copy.slot) else {
                    continue;
                };
                if !slot.block_state && !slot.translucent && (copy.color >> 24) == 0xff {
                    continue;
                }
                let drawn = self.visit_terrain_copy(&copy, camera, |vertex| entities.push(vertex));
                debug_assert!(drawn, "validated terrain copy");
            }
        }
        draw.clear_copies();
    }
}
#[cfg(test)]
mod tests {
    use super::super::host::draw::GameWorldDrawContext;
    use super::*;
    use glam::{DVec3, Mat4, Quat, Vec3};
    use horizon_client::mesher::Vertex;
    use mod_api::{
        ClientHost, Hooks, Identifier, InstanceError, LightCoords, ModEntry, ModelInstance,
        ModelRef, Overlay, SubmitCustomGeometryEvent, WorldDrawContext,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    static FILL_MODEL: Mutex<Option<ModelRef>> = Mutex::new(None);
    static FILL_ARMED: AtomicBool = AtomicBool::new(false);

    struct FillBatch;
    #[mod_api::__subscriptions]
    impl Hooks for FillBatch {
        fn submit_custom_geometry(
            &self,
            _: &dyn ClientHost,
            event: &mut SubmitCustomGeometryEvent<'_>,
        ) {
            if !FILL_ARMED.load(Ordering::Relaxed) {
                return;
            }
            let model = FILL_MODEL.lock().unwrap().unwrap();
            event
                .draw
                .draw_model_instances(model, &[ModelInstance::at([1.0, 0.0, 0.0], 0xFFFF_FFFF)])
                .unwrap();
        }
    }

    fn rows(local: Mat4) -> [f32; 12] {
        let c = local.to_cols_array_2d();
        [
            c[0][0], c[1][0], c[2][0], c[3][0], c[0][1], c[1][1], c[2][1], c[3][1], c[0][2],
            c[1][2], c[2][2], c[3][2],
        ]
    }

    fn context<'a, 'g>(
        game: &'a Game<'g>,
        draw: &'a mut WorldGeometry,
    ) -> GameWorldDrawContext<'a, 'g> {
        GameWorldDrawContext {
            game,
            surface: draw,
        }
    }

    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            horizon_client::gfx::cap_prepared_instance_slots(u64::MAX);
            horizon_client::gfx::set_test_prepared_generation(None);
        }
    }

    fn first_colour(pixels: &[u8]) -> [u8; 4] {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .find(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0)
            .unwrap_or([0; 4])
    }

    fn worst_pixels(
        game: &Game<'_>,
        cpu_vertices: &[Vertex],
        instance: &horizon_client::gfx::PreparedModelInstance,
        slot: u32,
        uploaded: u64,
        view: Mat4,
    ) -> (u8, [u8; 4], [u8; 4]) {
        let pixels = game.gui.atlas.pixels().to_vec();
        let size = [game.gui.atlas.width, game.gui.atlas.height];
        let cpu = horizon_client::gfx::entity_pixel_test::render(
            cpu_vertices,
            size,
            &pixels,
            view,
            false,
        )
        .expect("software Vulkan entity pixels");
        let (vertices, ranges) = game.standalone_geometry.prepared_upload();
        let gpu = horizon_client::gfx::entity_pixel_test::render_instance(
            horizon_client::gfx::entity_pixel_test::PreparedInstanceDraw {
                vertices: &vertices,
                ranges,
                uploaded,
                requested: uploaded,
                slot,
                instances: std::slice::from_ref(instance),
                per_copy: false,
                hdr: false,
                atlas_size: size,
                atlas: &pixels,
                view_proj: view,
            },
        )
        .expect("software Vulkan prepared instance");
        let worst = cpu
            .iter()
            .zip(gpu.iter())
            .map(|(left, right)| left.abs_diff(*right))
            .max()
            .unwrap_or(0);
        (worst, first_colour(&cpu), first_colour(&gpu))
    }

    fn grass(game: &Game<'_>) -> ModelRef {
        let model = game
            .native_model(&Identifier::parse("minecraft:block/grass_block").unwrap())
            .unwrap();
        let generation = mod_api::__private::game::Fields::fields(&model).generation;
        horizon_client::gfx::set_test_prepared_generation(Some(generation));
        model
    }

    #[test]
    #[ignore = "daily"]
    fn persistent_groups_match_batch() {
        use mod_api::{GroupError, InstanceGroups};
        let _fixture = horizon_client::models::standalone_fixture(vec![
            "minecraft:block/grass_block".into(),
            "minecraft:block/glass".into(),
        ]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            horizon_client::gfx::cap_prepared_instance_slots(16_384);
            let _owner =
                mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                    id: "a",
                    hook: "test",
                    part: None,
                });
            assert_eq!(
                game.create_group(model, 16_385),
                Err(GroupError::CapacityExceeded)
            );
            let glass = game
                .native_model(&Identifier::parse("minecraft:block/glass").unwrap())
                .unwrap();
            let glass_group = game.create_group(glass, 1).unwrap();
            glass_group.destroy(game).unwrap();
            let group = game.create_group(model, 8).unwrap();
            let near = ModelInstance::at([0.0; 3], 0xFF80_C040);
            let far = ModelInstance::at([40.0, 0.0, 0.0], 0xFFFF_FFFF);
            group.write(game, 0, &[far, near]).unwrap();
            assert_eq!(group.write(game, 8, &[near]), Err(GroupError::OutOfRange));
            let mut bad = near;
            bad.light.block = 16;
            assert_eq!(
                group.write(game, 1, &[far, bad]),
                Err(GroupError::InvalidLight)
            );
            assert_eq!(group.set_len(game, 9), Err(GroupError::OutOfRange));
            game.view_frustum = Some(horizon_client::gfx::test_frustum([
                glam::Vec4::new(-1.0, 0.0, 0.0, 4.0),
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
            ]));
            let mut draw = WorldGeometry::default();
            {
                let _other = mod_platform::content::crash::enter_native_mod(
                    mod_api::content::crash::ModCall {
                        id: "b",
                        hook: "test",
                        part: None,
                    },
                );
                assert_eq!(group.write(game, 0, &[near]), Err(GroupError::Stale));
                assert_eq!(group.set_len(game, 0), Err(GroupError::Stale));
                assert_eq!(
                    group.set_group_transform(game, [f32::NAN; 12]),
                    Err(GroupError::Stale)
                );
                assert_eq!(group.destroy(game), Err(GroupError::Stale));
                assert_eq!(
                    context(game, &mut draw).draw_instance_group(group),
                    Err(GroupError::Stale)
                );
            }
            let oversized = vec![ModelInstance::at([f64::NAN; 3], 0); 16_385];
            assert_eq!(
                context(game, &mut draw).draw_model_instances(model, &oversized),
                Err(InstanceError::CapacityExceeded)
            );
            let render = |game: &Game<'_>| {
                let staged = game.prepared_model_draws.borrow();
                assert_eq!(staged.len(), 1, "the far copy must be culled");
                let (vertices, ranges) = game.standalone_geometry.prepared_upload();
                horizon_client::gfx::entity_pixel_test::render_instance(
                    horizon_client::gfx::entity_pixel_test::PreparedInstanceDraw {
                        vertices: &vertices,
                        ranges,
                        uploaded: model.fields().generation,
                        requested: model.fields().generation,
                        slot: model.fields().slot,
                        instances: &[staged[0].instance],
                        per_copy: false,
                        hdr: false,
                        atlas_size: [game.gui.atlas.width, game.gui.atlas.height],
                        atlas: &game.gui.atlas.pixels(),
                        view_proj: Mat4::IDENTITY,
                    },
                )
                .expect("software Vulkan group pixels")
            };
            use mod_api::__private::game::Fields;
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            context(game, &mut draw)
                .draw_model_instances(model, &[far, near])
                .unwrap();
            let expected = render(game);
            assert!(expected.as_chunks::<4>().0.iter().any(|p| p[..3] != [0; 3]));
            game.prepared_model_draws.borrow_mut().clear();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            context(game, &mut draw).draw_instance_group(group).unwrap();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert_eq!(expected, render(game));
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert_eq!(expected, render(game));
            let bytes = || game.instance_groups.borrow().converted_bytes();
            let stride = std::mem::size_of::<horizon_client::gfx::PreparedModelInstance>();
            let before = bytes();
            // An unchanged frame stages all visible records, but converts none.
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert_eq!(bytes(), before);
            assert_eq!(game.prepared_model_draws.borrow().len() * stride, stride);
            assert_eq!(expected, render(game));
            let mut changed = near;
            changed.tint = 0xFFFF_2040;
            changed.transform = [2.0, 0.0, 0.0, 0.2, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
            group.write(game, 1, &[changed]).unwrap();
            assert_eq!(bytes() - before, stride);
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw)
                .draw_model_instances(model, &[far, changed])
                .unwrap();
            let rewritten = render(game);
            assert_ne!(expected, rewritten);
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert_eq!(rewritten, render(game));
            assert_eq!(game.prepared_model_draws.borrow().len() * stride, stride);
            let pose = [
                0.5, 0.0, 0.0, 0.125, 0.0, 0.5, 0.0, 0.25, 0.0, 0.0, 0.5, 0.0,
            ];
            group.set_group_transform(game, pose).unwrap();
            assert_eq!(bytes() - before, 3 * stride); // one copy, then two live copies
            let mut precomposed = changed;
            // Independent result of scale(0.5) * (scale_x(2) + translate_x(0.2)).
            precomposed.transform = [
                1.0, 0.0, 0.0, 0.225, 0.0, 0.5, 0.0, 0.25, 0.0, 0.0, 0.5, 0.0,
            ];
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw)
                .draw_model_instances(model, &[precomposed])
                .unwrap();
            let transformed = render(game);
            assert_ne!(expected, transformed);
            let count = bytes();
            assert_eq!(
                group.set_group_transform(game, [f32::INFINITY; 12]),
                Err(GroupError::NonFinite)
            );
            assert_eq!(bytes(), count);
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert_eq!(transformed, render(game));
            assert_eq!(game.prepared_model_draws.borrow().len() * stride, stride);
            let mut outside = pose;
            outside[3] = 40.0;
            group.set_len(game, 0).unwrap();
            let count = bytes();
            group.set_group_transform(game, outside).unwrap();
            assert_eq!(bytes(), count, "no live records to rebuild");
            group.set_len(game, 2).unwrap();
            assert_eq!(
                bytes() - count,
                2 * stride,
                "newly exposed records use the current pose"
            );
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            assert!(
                game.prepared_model_draws.borrow().is_empty(),
                "cull group-transformed bounds"
            );
            group
                .set_group_transform(game, mod_api::IDENTITY_TRANSFORM)
                .unwrap();
            group
                .write(
                    game,
                    0,
                    &[ModelInstance::at(
                        [30_000_000.25, 30_000_000.5, 30_000_000.75],
                        0xFFFF_FFFF,
                    )],
                )
                .unwrap();
            group.set_len(game, 1).unwrap();
            draw.reset([30_000_000.0; 3], Mat4::IDENTITY, [0.0; 2]);
            game.prepared_model_draws.borrow_mut().clear();
            context(game, &mut draw).draw_instance_group(group).unwrap();
            {
                let staged = game.prepared_model_draws.borrow();
                assert_eq!(staged.len(), 1);
                // Subtract world coordinates in f64: each fractional block survives.
                assert_eq!(staged[0].instance.model[3], [0.25, 0.5, 0.75, 1.0]);
            }
            let sibling = game.create_group(model, 16_384).unwrap();
            let third = game.create_group(model, 16_384).unwrap();
            let fourth = game.create_group(model, 16_384).unwrap();
            let fifth = game.create_group(model, 16_376).unwrap();
            assert_eq!(
                game.create_group(model, 1),
                Err(GroupError::CapacityExceeded)
            );
            for handle in [sibling, third, fourth, fifth] {
                handle.destroy(game).unwrap();
            }
            group.destroy(game).unwrap();
            assert_eq!(group.set_len(game, 1), Err(GroupError::Stale));
            assert_eq!(
                group.set_group_transform(game, pose),
                Err(GroupError::Stale)
            );
            assert_eq!(
                context(game, &mut draw).draw_instance_group(group),
                Err(GroupError::Stale)
            );
            let fresh = game.create_group(model, 8).unwrap();
            assert_ne!(fresh, group);
            game.spawn_pack_reload(super::super::packs::ReloadKind::Selection)
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while game.pack_reload.is_some() && std::time::Instant::now() < deadline {
                game.drive_pack_reload();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_ne!(
                game.standalone_geometry.generation(),
                model.fields().generation,
                "reload error: {:?}",
                game.ui.options.resource_error
            );
            assert_eq!(fresh.set_len(game, 1), Err(GroupError::Stale));
            let after_reload: Vec<_> = (0..4)
                .map(|_| game.create_group(grass(game), 16_384).unwrap())
                .collect();
            assert_ne!(fresh, after_reload[0]);
            game.native_lifecycle_world_closed();
            assert_eq!(after_reload[0].destroy(game), Err(GroupError::Stale));
            assert_ne!(after_reload[0], game.create_group(grass(game), 1).unwrap());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn persistent_groups_cpu_routes_and_lifetime() {
        use mod_api::__private::game::Fields;
        use mod_api::{GroupError, InstanceGroups};
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            let _owner =
                mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                    id: "group-owner",
                    hook: "test",
                    part: None,
                });
            let camera = DVec3::new(8_000_000.0, 70.0, -4_000_000.0);
            let mut copy = ModelInstance::at(camera.to_array(), 0xFF80_C040);
            copy.light = LightCoords::new(3, 12).unwrap();
            copy.transform = rows(Mat4::from_scale(Vec3::splat(0.6)));
            let pose = Mat4::from_translation(Vec3::new(-0.3, -0.3, 0.2));
            let mut composed = copy;
            // Independent expected affine transform: scale stays 0.6; translation is the pose.
            composed.transform = [0.6, 0.0, 0.0, -0.3, 0.0, 0.6, 0.0, -0.3, 0.0, 0.0, 0.6, 0.2];
            let pixels = |game: &Game<'_>, vertices: &[Vertex]| {
                horizon_client::gfx::entity_pixel_test::render(
                    vertices,
                    [game.gui.atlas.width, game.gui.atlas.height],
                    &game.gui.atlas.pixels(),
                    Mat4::IDENTITY,
                    false,
                )
                .expect("software Vulkan CPU group pixels")
            };
            // Both shader selection and unavailable GPU records force the shared CPU route.
            // Overlay copies also use it even when GPU records are available.
            for route in 0..3 {
                game.native_shaders.picked = if route == 0 {
                    "test-pack".into()
                } else {
                    String::new()
                };
                horizon_client::gfx::set_test_prepared_generation(if route == 1 {
                    None
                } else {
                    Some(model.fields().generation)
                });
                copy.overlay = if route == 2 {
                    Overlay::new(7, true).unwrap()
                } else {
                    Overlay::NONE
                };
                composed.overlay = copy.overlay;
                let group = game.create_group(model, 1).unwrap();
                group.write(game, 0, &[copy]).unwrap();
                group.set_group_transform(game, rows(pose)).unwrap();
                let mut batch = WorldGeometry::default();
                batch.reset(camera.to_array(), Mat4::IDENTITY, [0.0; 2]);
                context(game, &mut batch)
                    .draw_model_instances(model, &[composed])
                    .unwrap();
                let mut expected = Vec::new();
                game.commit_model_instances(&mut batch, camera, &mut expected);
                assert!(game.prepared_model_draws.borrow().is_empty());
                let expected_pixels = pixels(game, &expected);
                assert!(
                    expected_pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[..3] != [0; 3])
                );
                let mut draw = WorldGeometry::default();
                draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0; 2]);
                context(game, &mut draw).draw_instance_group(group).unwrap();
                context(game, &mut draw).draw_instance_group(group).unwrap();
                // Retiring storage must not remove copies already accepted by this view.
                group.destroy(game).unwrap();
                assert_eq!(group.write(game, 0, &[copy]), Err(GroupError::Stale));
                assert_eq!(group.destroy(game), Err(GroupError::Stale));
                assert_eq!(
                    context(game, &mut draw).draw_instance_group(group),
                    Err(GroupError::Stale)
                );
                let replacement = game.create_group(model, 1).unwrap();
                assert_eq!(replacement.fields().slot, group.fields().slot);
                assert_ne!(replacement.fields().generation, group.fields().generation);
                assert_eq!(group.set_len(game, 1), Err(GroupError::Stale));
                assert_eq!(
                    group.set_group_transform(game, rows(pose)),
                    Err(GroupError::Stale)
                );
                let mut actual = Vec::new();
                game.commit_model_instances(&mut draw, camera, &mut actual);
                assert_eq!(
                    actual.len(),
                    expected.len(),
                    "duplicate group draw must be ignored"
                );
                assert_eq!(pixels(game, &actual), expected_pixels, "CPU route {route}");
                replacement.write(game, 0, &[copy]).unwrap();
                replacement.set_len(game, 0).unwrap();
                draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0; 2]);
                context(game, &mut draw)
                    .draw_instance_group(replacement)
                    .unwrap();
                assert_eq!(draw.copy_count(), 0);
                assert_eq!(draw.usage().instances_used, 0);
                replacement.destroy(game).unwrap();
            }
            let budget_group = game.create_group(model, 2).unwrap();
            budget_group.write(game, 0, &[copy, copy]).unwrap();
            let mut budget = WorldGeometry::default();
            budget.reset(camera.to_array(), Mat4::IDENTITY, [0.0; 2]);
            context(game, &mut budget)
                .draw_model_instances(model, &vec![copy; 16_383])
                .unwrap();
            assert_eq!(
                context(game, &mut budget).draw_instance_group(budget_group),
                Err(GroupError::CapacityExceeded)
            );
            assert_eq!(
                budget.copy_count(),
                16_383,
                "refusal must not append a prefix"
            );
            budget_group.set_len(game, 1).unwrap();
            context(game, &mut budget)
                .draw_instance_group(budget_group)
                .unwrap();
            assert_eq!(
                budget.usage().instances_used,
                16_384,
                "refusal must not mark the group drawn"
            );
            budget_group.destroy(game).unwrap();
            let full: Vec<_> = (0..4)
                .map(|_| game.create_group(model, 16_384).unwrap())
                .collect();
            assert_eq!(
                game.create_group(model, 1),
                Err(GroupError::CapacityExceeded)
            );
            full[0].destroy(game).unwrap();
            let released = game.create_group(model, 16_384).unwrap();
            assert_eq!(
                game.create_group(model, 1),
                Err(GroupError::CapacityExceeded)
            );
            let other_group = {
                let _other = mod_platform::content::crash::enter_native_mod(
                    mod_api::content::crash::ModCall {
                        id: "unaffected-owner",
                        hook: "test",
                        part: None,
                    },
                );
                assert_eq!(released.set_len(game, 1), Err(GroupError::Stale));
                game.create_group(model, 1).unwrap()
            };
            game.settings.mods.disabled.insert("group-owner".into());
            game.sync_native_switches();
            let mut draw = WorldGeometry::default();
            assert_eq!(
                context(game, &mut draw).draw_instance_group(released),
                Err(GroupError::Stale)
            );
            assert_eq!(draw.copy_count(), 0);
            {
                let _other = mod_platform::content::crash::enter_native_mod(
                    mod_api::content::crash::ModCall {
                        id: "unaffected-owner",
                        hook: "test",
                        part: None,
                    },
                );
                other_group.set_len(game, 1).unwrap();
                other_group.destroy(game).unwrap();
            }
            game.settings.mods.disabled.remove("group-owner");
            game.sync_native_switches();
            assert_eq!(released.set_len(game, 1), Err(GroupError::Stale));
            let reenabled: Vec<_> = (0..4)
                .map(|_| game.create_group(model, 16_384).unwrap())
                .collect();
            assert_ne!(reenabled[0], released);
            // The same owner id after retirement cannot resurrect old generations.
            game.native_lifecycle_world_closed();
            assert_eq!(released.set_len(game, 1), Err(GroupError::Stale));
            let renewed = game.create_group(model, 16_384).unwrap();
            assert_eq!(released.fields().slot, renewed.fields().slot);
            assert_eq!(released.destroy(game), Err(GroupError::Stale));
            assert_ne!(renewed, released);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn draw_model_instances_matches_cpu_pixels() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            horizon_client::gfx::cap_prepared_instance_slots(8);
            let local = Mat4::from_scale_rotation_translation(
                Vec3::new(0.85, 1.15, 0.7),
                Quat::from_rotation_y(0.6),
                Vec3::new(0.12, -0.05, 0.08),
            );
            let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
            let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
            let lit = ModelInstance::new(
                origin.to_array(),
                rows(local),
                0xFF80_C040,
                LightCoords::new(3, 15).unwrap(),
                Overlay::NONE,
            );
            let other = ModelInstance::new(
                origin.to_array(),
                rows(local),
                0xFFFF_FFFF,
                LightCoords::new(15, 3).unwrap(),
                Overlay::NONE,
            );
            let hurt = ModelInstance::new(
                origin.to_array(),
                rows(local),
                0xFFFF_FFFF,
                LightCoords::FULL_BRIGHT,
                Overlay::new(0, true).unwrap(),
            );
            let mut draw = WorldGeometry::default();
            draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            context(game, &mut draw)
                .draw_model_instances(model, &[lit, other, hurt])
                .unwrap();
            let mut entities = Vec::new();
            game.commit_model_instances(&mut draw, camera, &mut entities);
            let staged = game.prepared_model_draws.borrow();
            assert_eq!(staged.len(), 2, "the lit copies were not instanced");
            assert_eq!(staged[0].instance.light, 0x30F0);
            assert_eq!(staged[1].instance.light, 0xF030);
            assert_eq!(
                staged[0].cpu_vertices, 0,
                "cpu overlay vertices must follow the cut"
            );
            let instance = staged[0].instance;
            let slot = staged[0].slot;
            let uploaded = staged[0].generation;
            drop(staged);
            assert!(!entities.is_empty(), "the overlay copy was not baked");
            assert!(
                entities.iter().all(|vertex| vertex.layer == 1),
                "overlay copies must follow the instanced prefix"
            );
            let view = Mat4::from_scale_rotation_translation(
                Vec3::new(1.4, 1.4, 0.2),
                Quat::IDENTITY,
                Vec3::new(-0.55, -0.85, 0.5),
            );
            let faces = game
                .standalone_geometry
                .faces(slot)
                .expect("prepared faces");
            let mut cpu_vertices = Vec::new();
            super::super::minecarts::emit_model_faces(
                faces
                    .iter()
                    .copied()
                    .map(|face| (face, world_geometry::pack_light(lit.light))),
                world_geometry::row_major_3x4(lit.transform),
                true,
                |index| (index >= 0).then_some(lit.tint & 0xFF_FFFF),
                &mut cpu_vertices,
            );
            let shift = (origin - camera).as_vec3();
            let alpha = lit.tint >> 24;
            for vertex in &mut cpu_vertices {
                vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
                if alpha != 255 {
                    let scaled = (vertex.color >> 24) * alpha / 255;
                    vertex.color = vertex.color & 0x00FF_FFFF | scaled << 24;
                }
            }
            let (worst, cpu_px, gpu_px) =
                worst_pixels(game, &cpu_vertices, &instance, slot, uploaded, view);
            eprintln!("worst {worst} cpu {cpu_px:?} gpu {gpu_px:?}");
            assert_eq!(worst, 0, "instanced and cpu pixels differed by {worst}");
            assert!(cpu_px != [0; 4], "the model drew no colour");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_partial_tint_alpha_matches_on_tinted_faces_only() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            let local = Mat4::from_scale(Vec3::splat(1.0));
            let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
            let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
            let lit = ModelInstance::new(
                origin.to_array(),
                rows(local),
                0x40FF_3040,
                LightCoords::new(3, 15).unwrap(),
                Overlay::NONE,
            );
            let view = Mat4::from_scale_rotation_translation(
                Vec3::new(1.4, 1.4, 0.2),
                Quat::IDENTITY,
                Vec3::new(-0.55, -0.85, 0.5),
            );
            horizon_client::gfx::cap_prepared_instance_slots(8);
            let mut draw = WorldGeometry::default();
            draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            context(game, &mut draw)
                .draw_model_instances(model, &[lit])
                .unwrap();
            let mut spare = Vec::new();
            game.commit_model_instances(&mut draw, camera, &mut spare);
            let staged = game.prepared_model_draws.borrow();
            let instance = staged[0].instance;
            let slot = staged[0].slot;
            let uploaded = staged[0].generation;
            drop(staged);
            game.prepared_model_draws.borrow_mut().clear();
            horizon_client::gfx::set_test_prepared_generation(None);
            let mut cpu_draw = WorldGeometry::default();
            cpu_draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            context(game, &mut cpu_draw)
                .draw_model_instances(model, &[lit])
                .unwrap();
            let mut entities = Vec::new();
            game.commit_model_instances(&mut cpu_draw, camera, &mut entities);
            assert!(
                entities.iter().any(|vertex| vertex.color >> 24 == 255),
                "an untinted face stays opaque"
            );
            assert!(
                entities.iter().any(|vertex| vertex.color >> 24 == 0x40),
                "a tinted face takes the tint alpha"
            );
            let (worst, cpu_px, gpu_px) =
                worst_pixels(game, &entities, &instance, slot, uploaded, view);
            eprintln!("partial worst {worst} cpu {cpu_px:?} gpu {gpu_px:?}");
            assert_eq!(worst, 0, "partial tint alpha differed by {worst}");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn draw_model_instances_bakes_overflow_after_the_instanced_prefix() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            horizon_client::gfx::cap_prepared_instance_slots(1);
            let camera = DVec3::new(8_000_000.0, 70.0, -4_000_000.0);
            let copy = |x: f64| {
                ModelInstance::new(
                    [camera.x + x, camera.y, camera.z],
                    rows(Mat4::IDENTITY),
                    0xFFFF_FFFF,
                    LightCoords::FULL_BRIGHT,
                    Overlay::NONE,
                )
            };
            let mut draw = WorldGeometry::default();
            draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            context(game, &mut draw)
                .draw_model_instances(model, &[copy(0.0), copy(3.0), copy(6.0)])
                .unwrap();
            let mut entities = Vec::new();
            game.commit_model_instances(&mut draw, camera, &mut entities);
            let staged = game.prepared_model_draws.borrow();
            assert_eq!(staged.len(), 1, "only the first copy fits the room");
            assert_eq!(staged[0].cpu_vertices, 0, "baked copies follow the prefix");
            let placed = staged[0].instance.model[3][0];
            assert!(
                placed.abs() < 1.5,
                "the instanced copy must be the first one, got {placed}"
            );
            let slot = staged[0].slot;
            drop(staged);
            let faces = game
                .standalone_geometry
                .faces(slot)
                .expect("prepared faces")
                .len();
            assert_eq!(
                entities.len(),
                faces * 8,
                "both overflow copies must be baked"
            );
            let mean_x = |verts: &[Vertex]| {
                verts.iter().map(|vertex| vertex.pos[0]).sum::<f32>() / verts.len() as f32
            };
            let half = entities.len() / 2;
            let first = mean_x(&entities[..half]);
            let second = mean_x(&entities[half..]);
            assert!(
                (first - 3.0).abs() < 1.5,
                "first overflow copy, got {first}"
            );
            assert!(
                (second - 6.0).abs() < 1.5,
                "second overflow copy, got {second}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn draw_model_instances_refuses_offscreen_and_over_budget() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            horizon_client::gfx::cap_prepared_instance_slots(16_384);
            game.view_frustum = Some(horizon_client::gfx::test_frustum([
                glam::Vec4::new(-1.0, 0.0, 0.0, 4.0),
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
                glam::Vec4::W,
            ]));
            let mut draw = WorldGeometry::default();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0, 0.0]);
            let near = ModelInstance::at([1.0, 0.0, 0.0], 0xFFFF_FFFF);
            let far = ModelInstance::at([40.0, 0.0, 0.0], 0xFFFF_FFFF);
            context(game, &mut draw)
                .draw_model_instances(model, &[far, near])
                .unwrap();
            assert_eq!(
                draw.usage().instances_used,
                1,
                "an offscreen copy must not count"
            );
            let mut committed = Vec::new();
            game.commit_model_instances(&mut draw, DVec3::ZERO, &mut committed);
            assert_eq!(
                game.prepared_model_draws.borrow().len(),
                1,
                "an accepted copy must be staged"
            );
            assert_eq!(draw.usage().instances_used, 0, "commit takes the copies");
            assert!(committed.is_empty(), "the staged copy is not also baked");
            game.prepared_model_draws.borrow_mut().clear();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0, 0.0]);
            {
                let mut ctx = context(game, &mut draw);
                ctx.draw_model_instances(model, &[near]).unwrap();
                let mut bad = near;
                bad.light.block = 16;
                assert_eq!(
                    ctx.draw_model_instances(model, &[near, bad]),
                    Err(InstanceError::InvalidLight)
                );
                assert_eq!(
                    ctx.usage().instances_used,
                    1,
                    "a refused batch must draw nothing"
                );
                ctx.draw_model_instances(model, &vec![near; 16_382])
                    .unwrap();
                let staged = game.prepared_model_draws.borrow().len();
                assert_eq!(
                    ctx.draw_model_instances(model, &[near, near]),
                    Err(InstanceError::CapacityExceeded)
                );
                assert_eq!(ctx.usage().instances_used, 16_383);
                assert_eq!(game.prepared_model_draws.borrow().len(), staged);
                ctx.draw_model_instances(model, &[near]).unwrap();
                assert_eq!(ctx.usage().instances_used, 16_384);
                game.prepared_model_draws.borrow_mut().clear();
                ctx.surface.reset([0.0; 3], Mat4::IDENTITY, [0.0, 0.0]);
                assert_eq!(
                    ctx.draw_model_instances(model, &vec![far; 16_385]),
                    Err(InstanceError::CapacityExceeded)
                );
                assert_eq!(ctx.usage().instances_used, 0);
                ctx.draw_model_instances(model, &vec![far; 16_384]).unwrap();
                assert_eq!(ctx.usage().instances_used, 0);
            }
        });
    }

    static STAGES_ARMED: AtomicBool = AtomicBool::new(false);

    /// A line one block long at `x`, so each listener's output can be told apart.
    fn marker(x: f64) -> mod_api::WorldLine {
        mod_api::WorldLine::new(
            [x, 0.0, -1.0],
            [x + 1.0, 0.0, -1.0],
            0xFF00_FF00,
            1.0,
            mod_api::WorldDepth::Tested,
        )
    }

    /// Draws at AfterSky, AfterWeather and AfterLevel, and in `submit_custom_geometry`.
    struct Staged;
    #[mod_api::__subscriptions]
    impl Hooks for Staged {
        fn submit_custom_geometry(
            &self,
            _: &dyn ClientHost,
            event: &mut SubmitCustomGeometryEvent<'_>,
        ) {
            if STAGES_ARMED.load(Ordering::Relaxed) {
                event.draw.lines(&[marker(30.0)]).unwrap();
            }
        }
        fn render_level_stage(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::RenderLevelStageEvent<'_>,
        ) {
            let x = match event.stage {
                RenderLevelStage::AfterSky => 10.0,
                RenderLevelStage::AfterWeather => 20.0,
                RenderLevelStage::AfterLevel => 40.0,
                _ => return,
            };
            if STAGES_ARMED.load(Ordering::Relaxed) {
                event.draw.lines(&[marker(x)]).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn each_stage_is_asked_in_frame_order_and_its_lines_draw_there() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            mod_platform::__private::install(
                vec![ModEntry::new("staged", Box::new(Staged))].into(),
            );
            STAGES_ARMED.store(true, Ordering::Relaxed);
            let mut draw = WorldGeometry::default();
            game.fill_world_geometry(
                false,
                [0.0; 3],
                Mat4::IDENTITY,
                0.0,
                &mut draw,
                &mut Vec::new(),
            );
            STAGES_ARMED.store(false, Ordering::Relaxed);
            let batch = draw.batch();
            let starts: Vec<f32> = batch.lines.iter().map(|line| line[0]).collect();
            assert_eq!(
                starts,
                [10.0, 20.0, 30.0, 40.0],
                "stages in frame order, custom geometry just before AfterLevel"
            );
            // AfterSky holds the first line, AfterOpaqueBlocks and AfterTranslucentBlocks none,
            // AfterWeather the second, AfterLevel the rest.
            assert_eq!(
                batch.stage_ends,
                [[0, 0, 1, 0], [0, 0, 1, 0], [0, 0, 1, 0], [0, 0, 2, 0]]
            );
            // A title view draws no world: nothing, and every stage empty.
            game.fill_world_geometry(
                true,
                [0.0; 3],
                Mat4::IDENTITY,
                0.0,
                &mut draw,
                &mut Vec::new(),
            );
            assert!(draw.batch().is_empty());
            assert_eq!(draw.batch().stage_ends, [[0; 4]; 4]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fill_world_geometry_commits_an_accepted_batch() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let model = grass(game);
            horizon_client::gfx::cap_prepared_instance_slots(8);
            *FILL_MODEL.lock().unwrap() = Some(model);
            mod_platform::__private::install(
                vec![ModEntry::new("batch", Box::new(FillBatch))].into(),
            );
            FILL_ARMED.store(true, Ordering::Relaxed);
            let mut draw = WorldGeometry::default();
            let mut entities = vec![<Vertex as bytemuck::Zeroable>::zeroed(); 4];
            game.fill_world_geometry(
                false,
                [0.0; 3],
                Mat4::IDENTITY,
                0.0,
                &mut draw,
                &mut entities,
            );
            FILL_ARMED.store(false, Ordering::Relaxed);
            assert_eq!(
                game.prepared_model_draws.borrow().len(),
                1,
                "fill_world_geometry must commit the accepted copy"
            );
            assert_eq!(draw.usage().instances_used, 0);
            assert_eq!(entities.len(), 4);
            assert_eq!(game.prepared_model_draws.borrow()[0].cpu_vertices, 4);
        });
    }

    /// A beam stands on its base for its height, at most a beacon's 2048 blocks, a quarter
    /// block round the block's centre, as a beacon's layer with the colour's alpha over its own.
    #[test]
    #[ignore = "daily"]
    fn a_beam_stands_its_height_on_its_base() {
        use mod_api::{WorldBeam, WorldDepth};
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let mut draw = WorldGeometry::default();
            draw.reset([10.0, 0.0, 10.0], Mat4::IDENTITY, [0.0; 2]);
            let beam = WorldBeam::new([10.5, 64.0, 10.5], 10, 0x80FF_0000, WorldDepth::Tested);
            context(game, &mut draw).beam(&beam).unwrap();
            let quads = draw.batch().quads;
            assert!(!quads.is_empty());
            assert!(draw.batch().quads_through.is_empty());
            let ys: Vec<f32> = quads.iter().map(|v| v.pos[1]).collect();
            assert_eq!(ys.iter().copied().fold(f32::MAX, f32::min), 64.0);
            assert_eq!(ys.iter().copied().fold(f32::MIN, f32::max), 74.0);
            for v in quads {
                assert!((0.25..=0.75).contains(&v.pos[0]), "{:?}", v.pos);
                assert!((0.25..=0.75).contains(&v.pos[2]), "{:?}", v.pos);
                assert_eq!(v.layer & 0xFFFF, 6);
                assert!(v.color >> 24 <= 0x80);
            }

            let mut tall = WorldGeometry::default();
            tall.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            let beam = WorldBeam::new([0.5, 0.0, 0.5], 5000, 0xFFFF_FFFF, WorldDepth::ThroughWalls);
            context(game, &mut tall).beam(&beam).unwrap();
            let top = tall.batch().quads_through.iter().map(|v| v.pos[1]);
            assert_eq!(top.fold(f32::MIN, f32::max), 2048.0);
            let far = WorldBeam::new([f64::NAN, 0.0, 0.0], 1, 0xFFFF_FFFF, WorldDepth::Tested);
            assert_eq!(
                context(game, &mut tall).beam(&far),
                Err(DrawError::NonFinite)
            );
        });
    }

    /// Text draws as a name tag's glyphs on its background, in the depth mode asked for; a
    /// scale that can't size it is refused, leaving the view's output as it was.
    #[test]
    #[ignore = "daily"]
    fn text_draws_its_glyphs_and_refuses_a_bad_scale() {
        use mod_api::{WorldDepth, WorldText};
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let mut draw = WorldGeometry::default();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            let at = [0.0, 64.0, 5.0];
            let plain = WorldText::new(at, "Home", 0xFFFF_FFFF, WorldDepth::ThroughWalls);
            context(game, &mut draw).text(&plain).unwrap();
            let glyphs = draw.usage().quads;
            assert!(glyphs > 0);
            assert!(draw.batch().quads.is_empty());
            assert_eq!(draw.batch().quads_through.len() as u32, glyphs * 4);
            let tagged = plain.clone().background();
            context(game, &mut draw).text(&tagged).unwrap();
            assert!(
                draw.usage().quads > 2 * glyphs,
                "the background adds its own quad"
            );
            let before = draw.usage();
            assert_eq!(
                context(game, &mut draw).text(&plain.clone().scale(0.0)),
                Err(DrawError::InvalidWidth)
            );
            assert_eq!(
                context(game, &mut draw).text(&plain.scale(f32::NAN)),
                Err(DrawError::NonFinite)
            );
            // Finite, but 1024 blocks away its size overflows f32.
            let huge = WorldText::new([0.0, 64.0, 1024.0], "Home", 0xFFFF_FFFF, WorldDepth::Tested)
                .scale(f32::MAX)
                .scale_with_distance();
            assert_eq!(
                context(game, &mut draw).text(&huge),
                Err(DrawError::NonFinite)
            );
            // Its size fits f32, but a glyph 80 font pixels from the centre lands past it.
            let wide = WorldText::new(
                at,
                "Home, sweet home, far away",
                0xFFFF_FFFF,
                WorldDepth::Tested,
            )
            .scale(f32::MAX);
            assert_eq!(
                context(game, &mut draw).text(&wide),
                Err(DrawError::NonFinite)
            );
            assert_eq!(draw.usage(), before);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn drawn_models_support_color_hidden_faces_translucency_and_block_state_lookup() {
        use horizon_world::registry::BlockStateId;
        use mod_api::{ModelError, TerrainModelOptions};
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let registry = game.pack.assets.registry;
            let stone_id = registry.default_state("minecraft:stone").unwrap();
            let stained_glass_id = registry
                .default_state("minecraft:red_stained_glass")
                .unwrap();

            // Unknown block state is refused.
            assert_eq!(
                game.native_block_state_model(BlockStateId(u32::MAX)),
                Err(ModelError::UnknownModel)
            );
            let stone = game.native_block_state_model(stone_id).unwrap();
            let glass = game.native_block_state_model(stained_glass_id).unwrap();

            // Block state model draws through draw_model_instances with hidden_faces and faded color.
            let mut draw = WorldGeometry::default();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            let full = ModelInstance::at([1.0, 2.0, 3.0], 0xFFFF_FFFF);
            let mut hidden_two = full.with_hidden_faces(0b00_0011).with_color(0x80FF_8040);
            hidden_two.overlay.hurt = true;
            context(game, &mut draw)
                .draw_model_instances(stone, &[full])
                .unwrap();
            let mut full_verts = Vec::new();
            game.commit_model_instances(&mut draw, DVec3::ZERO, &mut full_verts);
            assert_eq!(full_verts.len(), 6 * 4);
            assert!(full_verts.iter().all(|v| {
                (v.layer & 0xffff) == horizon_client::gfx::TERRAIN_MODEL_SOLID_OVERLAY
            }));

            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            context(game, &mut draw)
                .draw_model_instances(stone, &[hidden_two])
                .unwrap();
            let mut faded_verts = Vec::new();
            game.commit_model_instances(&mut draw, DVec3::ZERO, &mut faded_verts);
            assert_eq!(faded_verts.len(), 4 * 4);
            assert!(faded_verts.iter().all(|v| {
                (v.layer & 0xffff) == horizon_client::gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
            }));
            assert_eq!(faded_verts[0].color >> 24, 0x80);
            assert_eq!(
                faded_verts[0].light >> 16,
                255 - u32::from(horizon_client::overlay::HURT_TEXEL[3])
            );

            // Translucent block state model routes to the translucent terrain material.
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            context(game, &mut draw)
                .draw_model_instances(glass, &[full])
                .unwrap();
            let mut glass_verts = Vec::new();
            game.commit_model_instances(&mut draw, DVec3::ZERO, &mut glass_verts);
            assert!(!glass_verts.is_empty());
            assert!(glass_verts.iter().all(|v| {
                (v.layer & 0xffff) == horizon_client::gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
            }));

            // Block state model also draws through terrain_model.
            let mut be_draw = super::super::native_block_entity_draw::BlockEntityDraw::posed(
                0.0,
                0,
                0xF0F0,
                [0; 3],
                Mat4::IDENTITY,
                (Vec3::Y, Vec3::Y),
                Vec::new(),
            );
            game.native_draw_terrain_model(
                &mut be_draw,
                stone,
                TerrainModelOptions::default(),
                0x80FF_FFFF,
            )
            .unwrap();
            assert_eq!(be_draw.vertices_mut().len(), 6 * 4);
            assert!(be_draw.vertices_mut().iter().all(|v| {
                (v.layer & 0xffff) == horizon_client::gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
            }));

            // Unlit applies to block-state models drawn through native_draw_model.
            be_draw.vertices_mut().clear();
            game.native_draw_unlit(&mut be_draw, true);
            game.native_draw_model(&mut be_draw, stone, u32::MAX)
                .unwrap();
            assert_eq!(be_draw.vertices_mut().len(), 6 * 4);
            assert!(be_draw.vertices_mut().iter().all(|v| {
                v.light == horizon_client::mobs::render::FULL_BRIGHT && v.normal == [0; 4]
            }));
        });
    }
}
