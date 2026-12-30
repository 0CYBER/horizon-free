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
            let scratch = std::mem::take(&mut self.gizmo_scratch);
            return self.debug_gizmos(alpha as f32, camera, builtin, scratch);
        }
        draw.set_model_cut(entities.len() as u32);
        // Seconds of game time, wrapping every hour (72,000 ticks) so f32 keeps sub-tick steps.
        draw.set_time(((self.world.game_time.rem_euclid(72_000) as f64 + alpha) / 20.0) as f32);
        draw.set_partial(alpha as f32);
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
        let scratch = std::mem::take(&mut self.gizmo_scratch);
        let gizmos = self.debug_gizmos(
            alpha as f32,
            camera,
            builtin && !control.builtin_cancelled(),
            scratch,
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
    /// False, changing nothing, for an unknown name or another type.
    pub(super) fn native_world_draw_set_pack_uniform(
        &self,
        draw: &mut WorldGeometry,
        name: &str,
        value: mod_api::PackUniformValue,
    ) -> bool {
        if let Some((static_name, expected_ty)) =
            horizon_client_render::mod_pipelines::lookup_pack_uniform(name)
            && expected_ty == value.ty()
        {
            draw.set_pack_uniform(static_name, value);
            return true;
        }
        false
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
            return Err(PipelineDrawError::Pipeline(
                mod_api::RenderPipelineError::Invalid,
            ));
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
        self.commit_living(draw, entities);
    }

    /// The entities mods drew (`WorldDrawContext::draw_living`), each a span of its type for a shader
    /// pack, with no motion of its own.
    fn commit_living(&self, draw: &mut WorldGeometry, entities: &mut Vec<Vertex>) {
        for (vertices, kind) in draw.living() {
            let start = entities.len();
            self.mark_motion(start, 0);
            self.mark_entity(start, &kind.id);
            entities.extend_from_slice(vertices);
            self.lit_entity(start..entities.len());
        }
        draw.clear_living();
    }
}
#[cfg(test)]
#[path = "native_custom_geometry/tests.rs"]
mod tests;
