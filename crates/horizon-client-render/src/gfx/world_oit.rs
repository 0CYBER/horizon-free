//! What Improved Transparency draws in its stages besides terrain and weather: the features and
//! the world border, the clouds and the boats' water masks.

use super::*;

impl Renderer {
    /// The boats' water patches, depth only.
    pub(super) fn draw_oit_water_mask(&self, pass: &mut wgpu::RenderPass<'_>, counts: &QuadCounts) {
        let QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            ..
        } = *counts;
        pass.set_pipeline(&self.water_mask_pipeline);
        pass.set_bind_group(0, &self.entity_group, &[]);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        pass.draw_indexed(
            0..water_mask_quads * 6,
            ((entity_quads + text_quads + crumbling_quads + translucent_crumbling_quads) * 4)
                as i32,
            0..1,
        );
    }

    /// The clouds' sectors in view (`cloud_ranges`), with the stage's `pipeline`.
    pub(super) fn draw_oit_clouds(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        cloud_quads: u32,
        cloud_ranges: &[std::ops::Range<u32>],
    ) {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.entity_group, &[]);
        pass.set_bind_group(1, &self.cloud_group, &[]);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        // The sector-ordered quads follow the drawing order's. Each
        // range is bound at its start: no base instance on OpenGL.
        for range in cloud_ranges {
            let at = u64::from(cloud_quads + range.start) * 4;
            pass.set_vertex_buffer(0, self.cloud_instances.slice(at..));
            pass.draw_indexed(0..6, 0, 0..range.end - range.start);
        }
    }

    /// One stage of the features and the world border.
    pub(super) fn draw_oit_features(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        stage: oit::Stage,
        oit: &oit::Oit,
        frame: &Frame,
        counts: &QuadCounts,
        additive_quads: u32,
        oit_world_text: bool,
        hdr_gain: bool,
    ) {
        let QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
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
        let f = oit.features();
        let s = stage as usize;
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(0, &self.entity_group, &[]);
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        // Quads of a material, `first` quads into the buffer.
        let quads = |pass: &mut wgpu::RenderPass<'_>,
                     pipeline: &wgpu::RenderPipeline,
                     count: u32,
                     first: u32| {
            if count > 0 {
                pass.set_pipeline(pipeline);
                pass.draw_indexed(0..count * 6, (first * 4) as i32, 0..1);
            }
        };
        if text_quads > 0 {
            self.draw_world_text(
                pass,
                core_text::Mode::Oit(stage, true),
                &f.text[s],
                entity_quads,
                text_quads,
                posed,
            );
        }
        if oit_world_text {
            let first = base_quads + oit_entity_quads + fluid_quads;
            if world_text_quads > 0 {
                self.draw_world_text(
                    pass,
                    core_text::Mode::Oit(stage, false),
                    &f.normal_text[s],
                    first,
                    world_text_quads,
                    posed,
                );
            }
            if world_text_offset_quads > 0 {
                self.draw_world_text(
                    pass,
                    core_text::Mode::Oit(stage, true),
                    &f.text[s],
                    first + world_text_quads,
                    world_text_offset_quads,
                    posed,
                );
            }
        }
        pass.set_bind_group(0, &self.entity_group, &[]);
        if !hdr_gain {
            quads(
                pass,
                &f.crumbling[s],
                translucent_crumbling_quads,
                entity_quads + text_quads + crumbling_quads,
            );
        }
        if stage != oit::Stage::Transmittance {
            quads(
                pass,
                &f.swirl[s],
                swirl_quads,
                entity_quads
                    + text_quads
                    + crumbling_quads
                    + translucent_crumbling_quads
                    + water_mask_quads,
            );
        }
        quads(
            pass,
            &f.shadow[s],
            shadow_quads,
            base_quads - translucent_item_quads - translucent_particle_quads - shadow_quads,
        );
        quads(
            pass,
            &f.entity[s],
            translucent_particle_quads,
            base_quads - translucent_item_quads - translucent_particle_quads,
        );
        if let Some(models) = self.core_models.as_ref().filter(|m| m.has_translucent()) {
            models.draw_translucent(pass, Some(stage), &f.entity[s], &self.entity_group);
            pass.set_bind_group(0, &self.entity_group, &[]);
        } else {
            quads(
                pass,
                &f.entity[s],
                translucent_item_quads,
                base_quads - translucent_item_quads,
            );
        }
        // Translucent, emissive, eyes and breeze wind models:
        // the same fragment, their light and shading are in
        // the vertices.
        quads(pass, &f.entity[s], oit_entity_quads, base_quads);
        if stage != oit::Stage::Transmittance {
            if !frame.lightning.bolts.is_empty() {
                pass.set_pipeline(&f.lightning[s]);
                self.lightning.draw(pass, &frame.lightning);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            }
            quads(pass, &f.additive[s], additive_quads, world_quads);
        }
        if stage != oit::Stage::Transmittance
            && let Some(b) = frame
                .border
                .as_ref()
                .filter(|b| !frame.title && !b.sides.is_empty())
        {
            pass.set_pipeline(&f.border[s]);
            pass.set_bind_group(0, &self.border_group, &[]);
            pass.set_vertex_buffer(0, self.border_vertices.slice(..));
            for &side in &b.sides {
                let first = side as u32 * 6;
                pass.draw_indexed(first..first + 6, 0, 0..1);
            }
        }
    }
}
