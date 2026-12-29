//! Runtime support for mod `PackBinding` execution inside `PackPost`:
//! - `WorldBoundary` stage callbacks for routing mod world geometry into pack targets
//! - `ModUniformStore` for per-frame mod uniforms with automatic `previous_name` tracking
//! - `ModPass` for compiled pack-provided mod geometry programs and lazy aux depth indices.

use std::collections::HashMap;

use horizon_shaders::ModPassSlot;
use mod_api::PackUniformValue;

use super::{PackPost, Pass, attach};
use crate::gfx::world_primitives::WorldPrimitives;

/// World stage boundaries inside `PackPost` where mod custom and fallback pipeline geometry
/// draws into `colortex0` + `depthtex0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldBoundary {
    /// After the pack's sky passes (`RenderLevelStage::AfterSky`, stage 0).
    Sky,
    /// After opaque gbuffers (terrain, entities, lines, clouds; stage 1).
    OpaqueBlocks,
    /// After translucent gbuffers (water, late entities; stage 2).
    TranslucentBlocks,
    /// After the pack's weather pass (stage 3).
    Weather,
}

/// Optional per-frame mod geometry and uniform overrides passed into `PackPost`.
#[derive(Clone, Copy, Default)]
pub struct ModFrame<'a> {
    pub primitives: Option<&'a WorldPrimitives>,
    /// The renderer has ruled out all later readers of the scaled world's depth.
    pub skip_depth_export: bool,
    pub uniforms: &'a [(&'static str, PackUniformValue)],
}

/// One compiled shader-pack program bound to a mod `RenderPipeline`.
pub(super) struct ModPass {
    pub pipeline_slot: usize,
    pub slot: ModPassSlot,
    pub pass: Pass,
    /// Index into `Targets::mod_depths` if this pass targets an auxiliary depth buffer.
    pub aux_depth: Option<usize>,
}

impl PackPost {
    /// The `TextureFormat` of `colortex0` in this pack.
    pub fn colortex0_format(&self) -> wgpu::TextureFormat {
        self.formats[0]
    }

    /// Whether `colortex0` supports float blending for routing fallback mod world draws.
    pub fn colortex0_blendable(&self) -> bool {
        self.colortex0_blendable
    }

    /// Mod pipeline slots handled by a compiled shader-pack program in this pack.
    pub fn bound_mod_slots(&self) -> &[usize] {
        &self.bound_mod_slots
    }

    /// Clears lazily allocated mod auxiliary depth targets to GL far depth (`1.0`).
    pub(super) fn clear_mod_aux_depths(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(targets) = &self.targets {
            for (_, view) in targets.mod_depths.iter().flatten() {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Shader pack mod aux depth clear"),
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
            }
        }
    }

    /// Draws any compiled pack-provided mod programs assigned to `slot`.
    pub(super) fn draw_mod_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        slot: ModPassSlot,
        mod_primitives: Option<&WorldPrimitives>,
    ) {
        let Some(primitives) = mod_primitives else {
            return;
        };
        if self.mod_passes.is_empty() {
            return;
        }
        let mut mod_passes = std::mem::take(&mut self.mod_passes);
        for mp in &mut mod_passes {
            if mp.slot != slot || !primitives.pipelines.has_runs_for_slot(mp.pipeline_slot) {
                continue;
            }
            primitives
                .pipelines
                .fill_runs_for_slot(mp.pipeline_slot, &mut self.mod_draw_scratch);
            if self.mod_draw_scratch.is_empty() {
                continue;
            }
            let group = self.bind(device, queue, encoder, &mut mp.pass, size);
            {
                let mut rp = self.begin_with(encoder, &mp.pass, false, mp.aux_depth);
                rp.set_pipeline(mp.pass.render());
                rp.set_bind_group(0, &group, &[]);
                if mp.pass.buffers
                    && let Some(g) = &self.buffers.group
                {
                    rp.set_bind_group(4, g, &[]);
                }
                if mp.pass.draw {
                    self.draws.bind(&mut rp, "ENTITIES");
                }
                rp.set_vertex_buffer(0, primitives.pipelines.vertex_buffer().slice(..));
                rp.set_index_buffer(primitives.indices().slice(..), wgpu::IndexFormat::Uint32);
                for range in &self.mod_draw_scratch {
                    rp.draw_indexed(range.start * 6..range.end * 6, 0, 0..1);
                }
            }
            if !mp.pass.group.shadow() {
                self.mips_valid &= !mp.pass.written;
            }
        }
        self.mod_passes = mod_passes;
    }

    /// Draws fallback mod world primitives and unbound mod pipelines for `boundary` into
    /// `colortex0` + `depthtex0` when `colortex0` is float-blendable.
    pub(super) fn draw_world_boundary(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        boundary: WorldBoundary,
        mod_primitives: Option<&WorldPrimitives>,
    ) {
        let Some(primitives) = mod_primitives else {
            return;
        };
        if !self.colortex0_blendable() {
            return;
        }
        let stage = match boundary {
            WorldBoundary::Sky => 0,
            WorldBoundary::OpaqueBlocks => 1,
            WorldBoundary::TranslucentBlocks => 2,
            WorldBoundary::Weather => 3,
        };
        if !primitives.has_stage_geometry(stage, stage) {
            return;
        }
        let Some(targets) = &self.targets else {
            return;
        };
        let side = usize::from(self.main & 1 != 0);
        let Some(color_view) = targets.color[0].as_ref().map(|t| &t[side]) else {
            return;
        };
        let keep_color = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        let keep_depth = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Shader pack mod world geometry"),
            color_attachments: &[attach(color_view, keep_color)],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(keep_depth),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        primitives.draw_pack_custom(&mut rp, stage, stage, &self.bound_mod_slots);
        drop(rp);
        self.mips_valid &= !1;
    }

    /// Exports `targets.depth` (`depthtex0`, GL rows, GL `[0..1]`) back into Horizon's
    /// `world_depth` (screen rows, reversed-Z `[1..0]`).
    pub(super) fn export_depth_to_world(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world_depth: &wgpu::TextureView,
    ) {
        let (Some((pipeline, layout)), Some(targets)) = (&self.export_depth, &self.targets) else {
            return;
        };
        if self
            .export_depth_group
            .as_ref()
            .is_none_or(|(t, _)| *t != targets.depth_texture)
        {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack depth export"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&targets.depth),
                }],
            });
            self.export_depth_group = Some((targets.depth_texture.clone(), group));
        }
        let Some((_, group)) = &self.export_depth_group else {
            return;
        };
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Shader pack depth export"),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: world_depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, group, &[]);
        rp.draw(0..3, 0..1);
    }
}

#[derive(Clone, Debug)]
struct UniformSlot {
    previous_of: Option<usize>,
    current: Option<PackUniformValue>,
    previous: Option<PackUniformValue>,
}

/// Tracks per-frame mod shader-pack uniforms and automatically promotes each frame's values
/// into any declared `previous_name` counterparts on the next frame.
#[derive(Clone, Debug, Default)]
pub(super) struct ModUniformStore {
    slots: Vec<UniformSlot>,
    by_name: HashMap<String, usize>,
}

impl ModUniformStore {
    /// Builds a store from `(previous_name, current_name)` pairs and any current uniform names
    /// referenced by pack programs or registered mod bindings.
    pub(super) fn new(
        previous_pairs: &[(String, String)],
        extra_names: impl IntoIterator<Item = String>,
    ) -> Self {
        let mut store = Self::default();
        for name in extra_names {
            store.ensure_current(&name);
        }
        for (prev, current) in previous_pairs {
            let src = store.ensure_current(current);
            store.by_name.entry(prev.clone()).or_insert_with(|| {
                let idx = store.slots.len();
                store.slots.push(UniformSlot {
                    previous_of: Some(src),
                    current: None,
                    previous: None,
                });
                idx
            });
        }
        store
    }

    fn ensure_current(&mut self, name: &str) -> usize {
        if let Some(&idx) = self.by_name.get(name) {
            return idx;
        }
        let idx = self.slots.len();
        self.slots.push(UniformSlot {
            previous_of: None,
            current: None,
            previous: None,
        });
        self.by_name.insert(name.to_owned(), idx);
        idx
    }

    /// Resolves a uniform name in a pack program's interface to its slot index.
    pub(super) fn index(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub(super) fn reset_history(&mut self) {
        for slot in &mut self.slots {
            slot.current = None;
            slot.previous = None;
        }
    }

    /// Advances frame history (`previous = current`) and applies this frame's submitted values.
    pub(super) fn begin_frame(&mut self, submitted: &[(&'static str, PackUniformValue)]) {
        for slot in &mut self.slots {
            if slot.previous_of.is_none() {
                slot.previous = slot.current;
            }
        }
        for &(name, value) in submitted {
            if let Some(&idx) = self.by_name.get(name)
                && self.slots[idx].previous_of.is_none()
            {
                self.slots[idx].current = Some(value);
            }
        }
    }

    /// Reads the value for `slot_idx` (current frame, or previous frame for `previous_name` slots).
    pub(super) fn value(&self, slot_idx: usize) -> Option<PackUniformValue> {
        let slot = self.slots.get(slot_idx)?;
        match slot.previous_of {
            Some(src) => self.slots.get(src)?.previous,
            None => slot.current,
        }
    }

    /// Writes `slot_idx`'s value into `block` at `offset` if its type matches the GLSL `ty`.
    /// Mismatched types are silently ignored without panicking.
    pub(super) fn write(&self, slot_idx: usize, ty: &str, block: &mut [u8], offset: usize) {
        let Some(value) = self.value(slot_idx) else {
            return;
        };
        write_mod_uniform(value, ty, block, offset);
    }
}

/// Writes `value` into a std140 uniform block at `offset` when `ty` matches the value's GLSL type.
pub(super) fn write_mod_uniform(
    value: PackUniformValue,
    ty: &str,
    block: &mut [u8],
    offset: usize,
) {
    let put = |block: &mut [u8], offset: usize, bytes: &[u8]| {
        if let Some(dst) = block.get_mut(offset..offset + bytes.len()) {
            dst.copy_from_slice(bytes);
        }
    };
    match (value, ty) {
        (PackUniformValue::Float(v), "float") => put(block, offset, &v.to_le_bytes()),
        (PackUniformValue::Int(v), "int") => put(block, offset, &v.to_le_bytes()),
        (PackUniformValue::Int(v), "bool") => {
            put(block, offset, &(i32::from(v != 0)).to_le_bytes())
        }
        (PackUniformValue::Vec2(v), "vec2") => put(block, offset, bytemuck::cast_slice(&v)),
        (PackUniformValue::Vec3(v), "vec3") => put(block, offset, bytemuck::cast_slice(&v)),
        (PackUniformValue::Vec4(v), "vec4") => put(block, offset, bytemuck::cast_slice(&v)),
        (PackUniformValue::Mat4(m), "mat4") => put(block, offset, bytemuck::cast_slice(&m)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_name_tracks_prior_frame_value_and_ignores_mismatched_types() {
        let mut store = ModUniformStore::new(
            &[("prevModTime".into(), "modTime".into())],
            ["modTime".into(), "modMatrix".into()],
        );
        let cur = store.index("modTime").unwrap();
        let prev = store.index("prevModTime").unwrap();
        let mat = store.index("modMatrix").unwrap();

        // Frame 1: current is 1.5, previous is None.
        store.begin_frame(&[("modTime", PackUniformValue::Float(1.5))]);
        assert_eq!(store.value(cur), Some(PackUniformValue::Float(1.5)));
        assert_eq!(store.value(prev), None);

        // Frame 2: current is 2.5, previous becomes 1.5.
        store.begin_frame(&[("modTime", PackUniformValue::Float(2.5))]);
        assert_eq!(store.value(cur), Some(PackUniformValue::Float(2.5)));
        assert_eq!(store.value(prev), Some(PackUniformValue::Float(1.5)));

        // Writing into a std140 block checks GLSL type and ignores mismatches safely.
        let mut block = [0u8; 80];
        store.write(cur, "float", &mut block, 0);
        store.write(prev, "float", &mut block, 4);
        store.write(cur, "vec4", &mut block, 16); // mismatched type: ignored
        assert_eq!(f32::from_le_bytes(block[0..4].try_into().unwrap()), 2.5);
        assert_eq!(f32::from_le_bytes(block[4..8].try_into().unwrap()), 1.5);
        assert_eq!(&block[16..32], &[0u8; 16]);

        // Mat4 writes 64 bytes cleanly.
        let m = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 2.0, 0.0, 0.0],
            [0.0, 0.0, 3.0, 0.0],
            [0.0, 0.0, 0.0, 4.0],
        ];
        store.begin_frame(&[("modMatrix", PackUniformValue::Mat4(m))]);
        store.write(mat, "mat4", &mut block, 16);
        assert_eq!(f32::from_le_bytes(block[16..20].try_into().unwrap()), 1.0);
        assert_eq!(f32::from_le_bytes(block[76..80].try_into().unwrap()), 4.0);

        store.reset_history();
        assert_eq!(store.value(prev), None);
        store.begin_frame(&[("modTime", PackUniformValue::Float(3.0))]);
        assert_eq!(store.value(prev), None);
        assert_eq!(store.value(mat), None);
    }
}
