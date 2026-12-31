//! The features the world pass draws around translucent terrain: text, shadows, items, block
//! models, cracks, lightning and particles.

use super::*;

/// How many quads of each material the frame has in the entity buffer, in the order they lie there.
#[derive(Clone, Copy)]
pub(super) struct QuadCounts {
    pub(super) entity_quads: u32,
    pub(super) text_quads: u32,
    pub(super) crumbling_quads: u32,
    pub(super) translucent_crumbling_quads: u32,
    pub(super) water_mask_quads: u32,
    pub(super) swirl_quads: u32,
    pub(super) shadow_quads: u32,
    pub(super) translucent_particle_quads: u32,
    pub(super) translucent_item_quads: u32,
    /// The improved transparency pass's models, or the faded ones in classic mode.
    pub(super) oit_entity_quads: u32,
    pub(super) fluid_quads: u32,
    pub(super) world_text_quads: u32,
    pub(super) world_text_offset_quads: u32,
    pub(super) native_solid_quads: u32,
    pub(super) native_cutout_quads: u32,
    pub(super) native_cutout_mipped_quads: u32,
    pub(super) native_translucent_quads: u32,
    pub(super) dynamic_opaque_quads: u32,
    pub(super) dynamic_translucent_quads: u32,
    /// The posed models' vertices, at the start of the entity quads.
    pub(super) posed: u32,
    /// All the quads above.
    pub(super) world_quads: u32,
    /// Those before the improved pass's own entity quads: shadows, particles and items count back from it.
    pub(super) base_quads: u32,
}

impl Renderer {
    /// The opaque text and shadows that precede translucent models in the classic pass.
    pub(super) fn draw_text_and_shadows(
        &self,
        pass: &mut pack_timing::CountedPass<'_>,
        mut own_timing: Option<&mut pack_timing::PassTiming>,
        counts: &QuadCounts,
    ) {
        let QuadCounts {
            entity_quads,
            text_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            posed,
            base_quads,
            ..
        } = *counts;
        if text_quads > 0 {
            pass.stage(own_timing.as_deref_mut(), "entity text");
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            self.draw_world_text(
                pass,
                core_text::Mode::PolygonOffset,
                &self.text_polygon_offset_pipeline,
                entity_quads,
                text_quads,
                posed,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
        // FeatureRenderDispatcher.PreparedFrame.executeTranslucent: the shadows
        // come before the translucent items, which then cover them (#7026).
        if shadow_quads > 0 {
            pass.stage(own_timing, "shadows");
            pass.set_pipeline(&self.shadow_blob_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..shadow_quads * 6,
                ((base_quads - translucent_item_quads - translucent_particle_quads - shadow_quads)
                    * 4) as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
    }

    /// What follows the entities, before translucent terrain. With Improved Transparency (`oit_on`),
    /// only what its own pass doesn't draw.
    pub(super) fn draw_features(
        &self,
        pass: &mut pack_timing::CountedPass<'_>,
        mut own_timing: Option<&mut pack_timing::PassTiming>,
        frame: &Frame,
        counts: &QuadCounts,
        oit_on: bool,
        entity_stage: Option<external::EntityLayers<'_>>,
        pack_frame: &impl Fn(&mut wgpu::RenderPass<'_>),
    ) {
        let QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
            dynamic_opaque_quads,
            dynamic_translucent_quads,
            world_quads,
            base_quads,
            ..
        } = *counts;
        if translucent_item_quads > 0 && !oit_on {
            pass.stage(own_timing.as_deref_mut(), "translucent items");
            // The entity stage draws them too (blended, depth writing, as Horizon's own
            // pipeline for them), writing the colour alone.
            let translucent_stage = entity_stage.map(external::EntityLayers::colour_only);
            external::set_entity_pipeline(
                pass,
                translucent_stage,
                &self.translucent_item_pipeline,
                false,
                self.entity_quads.group(),
            );
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            let models = self.core_models.as_ref();
            if let Some(models) =
                models.filter(|m| translucent_stage.is_none() && m.has_translucent())
            {
                let native = &self.translucent_item_pipeline;
                models.draw_translucent(pass, None, native, &self.entity_group);
            } else {
                pass.draw_indexed(
                    0..translucent_item_quads * 6,
                    ((base_quads - translucent_item_quads) * 4) as i32,
                    0..1,
                );
            }
            pass.set_bind_group(0, &self.group, &[]);
            if translucent_stage.is_some() {
                pack_frame(pass);
            }
        }
        // Native terrain models use the block sprite arrays with their own
        // alpha/mipmap policies and depth writes. Translucent copies draw after
        // opaque terrain models and before fluid boxes, sorted far to near.
        let mut first = world_quads
            - native_solid_quads
            - native_cutout_quads
            - native_cutout_mipped_quads
            - native_translucent_quads
            - dynamic_opaque_quads
            - dynamic_translucent_quads;
        for (i, count) in [
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
        ]
        .into_iter()
        .enumerate()
        {
            if count > 0 {
                pass.stage(own_timing.as_deref_mut(), "terrain models");
                pass.set_pipeline(&self.terrain_model_pipelines[i]);
                pass.set_bind_group(0, &self.terrain_model_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(0..count * 6, (first * 4) as i32, 0..1);
            }
            first += count;
        }
        if !self.entity_dynamic.opaque_runs.is_empty() {
            pass.stage(own_timing.as_deref_mut(), "dynamic entity quads");
            pass.set_pipeline(&self.entity_pipeline);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            for (handle, range) in &self.entity_dynamic.opaque_runs {
                let group = self
                    .entity_dynamic
                    .group(*handle)
                    .unwrap_or(&self.entity_group);
                pass.set_bind_group(0, group, &[]);
                let count = range.end - range.start;
                pass.draw_indexed(0..count * 6, ((first + range.start) * 4) as i32, 0..1);
            }
        }
        first += dynamic_opaque_quads;
        if dynamic_translucent_quads > 0 {
            pass.stage(
                own_timing.as_deref_mut(),
                "dynamic translucent entity quads",
            );
            pass.set_pipeline(&self.entity_pipeline);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            for (handle, range) in &self.entity_dynamic.translucent_runs {
                let group = self
                    .entity_dynamic
                    .group(*handle)
                    .unwrap_or(&self.entity_group);
                pass.set_bind_group(0, group, &[]);
                let count = range.end - range.start;
                pass.draw_indexed(0..count * 6, ((first + range.start) * 4) as i32, 0..1);
            }
        }
        pass.set_bind_group(0, &self.group, &[]);
        // Still-fluid block entities draw as their own ordinary sorted
        // translucent material, before terrain transparency. This material
        // always writes depth and never joins the improved-transparency queues.
        if fluid_quads > 0 {
            pass.stage(own_timing.as_deref_mut(), "fluid block entities");
            pass.set_pipeline(&self.fluid_pipeline);
            pass.set_bind_group(0, &self.fluid_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..fluid_quads * 6,
                ((base_quads + oit_entity_quads) * 4) as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
        // A solid block's crack is classic whatever the setting (`DESTROY_TYPES`, solid phase).
        if crumbling_quads > 0 {
            pass.stage(own_timing.as_deref_mut(), "block breaking");
            pass.set_pipeline(&self.crumbling_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..crumbling_quads * 6,
                ((entity_quads + text_quads) * 4) as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
        // BoatRenderer's water patch (RenderTypes.waterMask): depth only,
        // before translucent terrain, so no water shows inside the boat.
        if water_mask_quads > 0 && !oit_on {
            pass.stage(own_timing.as_deref_mut(), "boat water mask");
            pass.set_pipeline(&self.water_mask_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..water_mask_quads * 6,
                ((entity_quads + text_quads + crumbling_quads + translucent_crumbling_quads) * 4)
                    as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
        if !frame.lightning.bolts.is_empty() && !oit_on {
            pass.stage(own_timing.as_deref_mut(), "lightning");
            pass.set_pipeline(&self.lightning_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            self.lightning.draw(pass, &frame.lightning);
            pass.set_bind_group(0, &self.group, &[]);
        }
        if swirl_quads > 0 && !oit_on {
            pass.stage(own_timing, "energy swirl");
            pass.set_pipeline(&self.energy_swirl_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..swirl_quads * 6,
                ((entity_quads
                    + text_quads
                    + crumbling_quads
                    + translucent_crumbling_quads
                    + water_mask_quads)
                    * 4) as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
        }
    }

    /// `LevelRenderer.executeTranslucentAfterTerrain`: particles, world text, the outline and cracks
    /// on translucent blocks. `additive_particles` where the frame has any to draw.
    pub(super) fn draw_features_after_terrain<'a>(
        &self,
        pass: &mut pack_timing::CountedPass<'a>,
        mut own_timing: Option<&mut pack_timing::PassTiming>,
        frame: &Frame,
        counts: &QuadCounts,
        oit_on: bool,
        entity_stage: Option<external::EntityLayers<'_>>,
        pack_frame: &impl Fn(&mut wgpu::RenderPass<'_>),
        additive_particles: Option<&entity_batch::AdditiveTargets<'a>>,
        oit_world_text: bool,
        outline_edges: usize,
        pack_draws_outline: bool,
        hdr_gain: bool,
    ) {
        let QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            world_text_quads,
            world_text_offset_quads,
            posed,
            world_quads,
            base_quads,
            ..
        } = *counts;
        // LevelRenderer.executeTranslucentAfterTerrain: vanilla's
        // translucent particle layer draws after translucent terrain —
        // the quads write depth, so before it they would hide the glass
        // or water behind them.
        if translucent_particle_quads > 0 && !oit_on {
            pass.stage(own_timing.as_deref_mut(), "translucent particles");
            // The entity stage draws them too, blended as Horizon's own pipeline for them,
            // writing the colour alone.
            let translucent_stage = entity_stage.map(external::EntityLayers::colour_only);
            external::set_entity_pipeline(
                pass,
                translucent_stage,
                &self.entity_pipeline,
                false,
                self.entity_quads.group(),
            );
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..translucent_particle_quads * 6,
                ((base_quads - translucent_item_quads - translucent_particle_quads) * 4) as i32,
                0..1,
            );
            pass.set_bind_group(0, &self.group, &[]);
            if translucent_stage.is_some() {
                pack_frame(pass);
            }
        }
        // Additive particles (`ParticleBlend::Additive` and Polytone `additive_translucent`),
        // depth-tested without depth writes after translucent particles.
        if let Some(additive_targets) = additive_particles {
            pass.stage(own_timing.as_deref_mut(), "additive particles");
            additive_targets.draw(pass, frame.additive, true, world_quads, true);
        }
        // Native world text is an ordinary depth-tested overlay, after
        // particles (also after the OIT composite) and before the hand.
        // Its own geometry is independent of block-entity lifetime.
        if !oit_world_text && world_text_quads + world_text_offset_quads > 0 {
            pass.stage(own_timing.as_deref_mut(), "world text");
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            let first = base_quads + oit_entity_quads + fluid_quads;
            for (mode, pipeline, count, offset) in [
                (
                    core_text::Mode::Normal,
                    &self.world_text_pipeline,
                    world_text_quads,
                    first,
                ),
                (
                    core_text::Mode::PolygonOffset,
                    &self.text_polygon_offset_pipeline,
                    world_text_offset_quads,
                    first + world_text_quads,
                ),
            ] {
                if count > 0 {
                    self.draw_world_text(pass, mode, pipeline, offset, count, posed);
                }
            }
            pass.set_bind_group(0, &self.group, &[]);
        }
        // LevelRenderer.executeClassicTransparency: translucent targets'
        // outlines follow terrain, so its blending cannot wash them out.
        if outline_edges > 0 && frame.outline_after_terrain && !pack_draws_outline {
            pass.stage(own_timing.as_deref_mut(), "block outline");
            self.draw_outline(pass, outline_edges as u32, frame.outline_high_contrast);
        }
        // Cracks multiply the existing light; scalar OIT coverage cannot carry that factor.
        if translucent_crumbling_quads > 0 && (!oit_on || hdr_gain) {
            pass.stage(own_timing, "block breaking");
            pass.set_pipeline(&self.crumbling_pipeline);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.draw_indexed(
                0..translucent_crumbling_quads * 6,
                ((entity_quads + text_quads + crumbling_quads) * 4) as i32,
                0..1,
            );
        }
    }
}
