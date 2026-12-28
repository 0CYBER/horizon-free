//! Entity models posed on the GPU. The CPU path (`mobs::render::draw`) walks a
//! model's parts and pushes every vertex of every polygon, transformed by its
//! part's matrix: ~280 vertices of 44 bytes per mob, then copied by material
//! and uploaded each frame. Here each model's vertices are uploaded once, in
//! model space, and a frame only sends each drawn part's matrices and one job
//! per run of drawn parts; `entity_skin.wgsl` writes the same vertices, in the
//! same order, into the entity vertex buffer, after the CPU's ordinary entities
//! (`EntityBatch` leaves the gap). Every pass that draws ordinary entities
//! then draws them as before.
//!
//! The game decides which draws come here (`SkinFrame`): models whose
//! polygons all face an axis, drawn as ordinary opaque or cutout entities.
//! The rest stays on the CPU path. Item models come too ([`SkinJob::item`]):
//! their quads all face an axis, and their shading is baked into the colour.

use super::native_entity::EntityRuns;
use super::upload::Uploads;
use crate::mesher::Vertex;
mod creeper;
pub use creeper::{CreeperPose, normal_rotation};

/// A model vertex: position / 16, model UV, the face's normal as an axis (0..2
/// = +x, +y, +z; 3..5 = -x, -y, -z), the part's index in its model.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkinVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub axis: u32,
    pub part: u32,
}

/// A drawn part's affine transform and normal matrix, by columns. The transform's
/// last row is always (0, 0, 0, 1), so only the three coordinates of each column
/// cross to the GPU. The normal columns are normalized for non-uniform scales.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkinPart {
    pub matrix: [f32; 12],
    pub normal: [f32; 9],
}

impl SkinPart {
    #[inline]
    pub fn new(matrix: glam::Mat4, normal: glam::Mat3) -> Self {
        Self {
            matrix: glam::Affine3A::from_mat4(matrix).to_cols_array(),
            normal: normal.to_cols_array(),
        }
    }

    #[inline]
    pub fn transform(&self) -> glam::Mat4 {
        glam::Affine3A::from_cols_array(&self.matrix).into()
    }

    /// Move a retained pose without rebuilding its matrix.
    #[inline]
    pub fn translated(mut self, by: glam::Vec3) -> Self {
        self.matrix[9] += by.x;
        self.matrix[10] += by.y;
        self.matrix[11] += by.z;
        self
    }

    /// An item layer's part: its pose, and its quads' colours by axis.
    pub fn item(matrix: glam::Mat4, colors: [u32; 6]) -> Self {
        let mut part = Self::new(matrix, glam::Mat3::ZERO);
        for (word, color) in part.normal.iter_mut().zip(colors) {
            *word = f32::from_bits(color);
        }
        part
    }
}

/// One run of a model's vertices drawn with one texture rect, colour, light
/// and overlay. `dst` counts from the frame's first posed vertex.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkinJob {
    pub first: u32,
    pub count: u32,
    pub part: u32,
    pub dst: u32,
    pub rect: [f32; 4],
    pub scroll: f32,
    pub color: u32,
    pub light: u32,
    pub overlay: u32,
    /// 1 for armour glint. For a standalone cutout this holds its handle
    /// until [`SkinFrame::separate_cutouts`] takes it out before upload.
    pub glint: u32,
    /// The low two bits select the finish (model, item, flat or flat model).
    /// The remaining bits describe how to read the pose, including for outlines.
    pub mode: u32,
    /// 1 for a model whose render type culls back faces (`mobs::Polygon::cull_back`):
    /// the normal's w is `mesher::SHADED_CULL_W` instead of -127.
    pub cull: u32,
    /// Always 0: the shader reads it as a zero it cannot fold away.
    pub spare: u32,
}

impl SkinJob {
    /// Frame bodies and cutout items have neither scroll, glint nor a model
    /// cull flag. Reuse those three words for a copy's translation, so all
    /// copies can point to the same axes and face colours.
    const PLACED: u32 = 8;

    pub fn placed(self, at: glam::Vec3) -> Self {
        debug_assert!(matches!(self.mode, Self::MODEL | Self::ITEM));
        debug_assert!(self.scroll == 0.0 && self.glint == 0 && self.cull == 0);
        Self {
            mode: self.mode | Self::PLACED,
            scroll: at.x,
            glint: at.y.to_bits(),
            cull: at.z.to_bits(),
            ..self
        }
    }

    /// A model's polygons: the face normal posed, the job's colour.
    pub const MODEL: u32 = 0;
    /// A model whose six parts are posed by the workgroup. Also set on its outline.
    pub const CREEPER: u32 = 4;
    /// An item model's quads (`item_render::WorldSink`): the colour by the face's
    /// axis rides in the part's first 6 normal words ([`SkinPart::item`]), shaded on
    /// the CPU, and the normal is `mesher::CULL_BACK`.
    pub const ITEM: u32 = 1;
    /// Polygons with no normal at all (all four bytes 0) and no source rect in
    /// `glint_uv`: an item's glowing outline.
    pub const FLAT: u32 = 2;
    /// A model's polygons with no normal at all, keeping the source rect in `glint_uv`
    /// as [`SkinJob::MODEL`] does: the eyes render type's layers, which entity.wgsl
    /// leaves unshaded, and a model's glowing outline.
    pub const FLAT_MODEL: u32 = 3;
    const FINISH_MASK: u32 = 3;
}

const _: () = assert!(std::mem::size_of::<Vertex>() == 44);
const _: () = assert!(std::mem::size_of::<SkinVertex>() == 7 * 4);
const _: () = assert!(std::mem::size_of::<SkinPart>() == 21 * 4);
const _: () = assert!(std::mem::size_of::<SkinJob>() == 16 * 4);

/// What the game hands the renderer for one frame.
#[derive(Default)]
pub struct SkinFrame {
    /// The model store restarted (models are registered again from 0).
    pub reset: bool,
    /// The store's size before `new_model`: the renderer takes the frame only
    /// when its own store is that large (it missed none of the earlier ones).
    pub base: u32,
    /// Model vertices registered since the last frame, at the store's end.
    pub new_model: Vec<SkinVertex>,
    pub parts: Vec<SkinPart>,
    pub jobs: Vec<SkinJob>,
    /// Shader identities in the GPU output vertex space; empty without a pack.
    pub spans: Vec<super::pack_draw::EntitySpan>,
    /// Vertices the jobs write: a whole number of quads.
    pub vertices: u32,
    /// Glowing entities' silhouettes posed here (`OutlineBufferSource`'s copy of
    /// their draws, [`SkinFrame::outline_since`]): `dst` counts from the first.
    pub outline_jobs: Vec<SkinJob>,
    /// Vertices the outline jobs write.
    pub outline_vertices: u32,
    /// Standalone skin texture and draw, placed after the outline vertices.
    pub cutouts: Vec<(u32, SkinJob)>,
    /// Whether the world draw has any standalone skins to separate.
    pub has_cutouts: bool,
}

impl SkinFrame {
    /// Starts a frame's draws; models not yet handed to the renderer stay.
    pub fn clear_draws(&mut self) {
        self.parts.clear();
        self.jobs.clear();
        self.spans.clear();
        self.vertices = 0;
        self.outline_jobs.clear();
        self.outline_vertices = 0;
        self.cutouts.clear();
        self.has_cutouts = false;
    }

    /// Copies the draws since job `first` into the glowing entities' outline
    /// (`Frame::glowing`'s, on the GPU), as `glowing.rs`'s `mark_outline` copies
    /// vertices: the same ones, in `color` (`Vertex::color`) with no normal.
    pub fn outline_since(&mut self, first: usize, color: u32) {
        for i in first..self.jobs.len() {
            let job = self.jobs[i];
            // A standalone armour foil (its base hidden) outlines nothing, as
            // `glowing.rs`'s CPU copy leaves it out.
            if job.overlay & 0xffff == super::entity_batch::ARMOR_GLINT_ONLY_OVERLAY {
                continue;
            }
            let finish = match job.mode & SkinJob::FINISH_MASK {
                SkinJob::MODEL | SkinJob::FLAT_MODEL => SkinJob::FLAT_MODEL,
                _ => SkinJob::FLAT,
            };
            self.outline_jobs.push(SkinJob {
                dst: self.outline_vertices,
                color,
                mode: (job.mode & !SkinJob::FINISH_MASK) | finish,
                ..job
            });
            self.outline_vertices += job.count;
        }
    }

    /// The renderer took the new models.
    pub fn handed(&mut self) {
        self.base += self.new_model.len() as u32;
        self.new_model.clear();
        self.reset = false;
    }

    /// Where the draws stand, to take back a mob's (`truncate`).
    pub fn mark(&self) -> (usize, usize, u32) {
        (self.jobs.len(), self.parts.len(), self.vertices)
    }

    /// Takes back the draws since `mark` (a mob culled after drawing).
    pub fn truncate(&mut self, (jobs, parts, vertices): (usize, usize, u32)) {
        self.jobs.truncate(jobs);
        self.parts.truncate(parts);
        self.vertices = vertices;
        self.spans.retain(|s| s.start <= vertices);
    }

    /// Whether the renderer has anything to take.
    pub fn pending(&self) -> bool {
        self.reset
            || !self.new_model.is_empty()
            || !self.jobs.is_empty()
            || !self.cutouts.is_empty()
            || !self.outline_jobs.is_empty()
    }

    /// A single workgroup sorts the body's faces. Leave split or oversized
    /// models (e.g. hidden parts) to the CPU, which can sort across runs.
    pub fn cutout_since(&mut self, first: usize, handle: u32) -> bool {
        let job = match &mut self.jobs[first..] {
            [] => return true,
            [job] if job.count <= 72 * 4 && job.count.is_multiple_of(4) => job,
            _ => return false,
        };
        self.has_cutouts = true;
        job.overlay = (job.overlay & !0xffff) | super::DYNAMIC_OPAQUE_OVERLAY;
        job.glint = handle;
        true
    }

    /// After culling and pose retention, keep the atlas draws contiguous.
    /// The standalone skins use the same compute pass but bind a texture
    /// per run. Their destinations count from the end of the outlines.
    pub fn separate_cutouts(&mut self) {
        if !std::mem::take(&mut self.has_cutouts) {
            return;
        }
        let mut removed = 0;
        self.jobs.retain_mut(|job| {
            if job.overlay & 0xffff == super::DYNAMIC_OPAQUE_OVERLAY {
                let handle = std::mem::take(&mut job.glint);
                job.dst = removed;
                removed += job.count;
                self.cutouts.push((handle, *job));
                false
            } else {
                job.dst -= removed;
                true
            }
        });
        self.vertices -= removed;
    }

    pub(super) fn cutout_vertices(&self) -> u32 {
        self.cutouts
            .last()
            .map_or(0, |(_, job)| job.dst + job.count)
    }
}

/// Jobs per row of workgroups (the dispatch limit is 65535 per dimension).
const ROW: u32 = 32_768;

pub(super) struct EntitySkin {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    model: Vec<SkinVertex>,
    model_buffer: Option<wgpu::Buffer>,
    parts: Grow,
    jobs: Grow,
    /// The jobs with `dst` moved to the frame's gap, as uploaded.
    staged: Vec<SkinJob>,
    /// For a native pack's `[entity]` stage: the runs of the next frame's posed vertices that
    /// it lights (`Renderer::take_entity_runs`).
    pub(super) kinds: EntityRuns,
    /// Each posed quad's `[[entity_materials]]` id as the last `dispatch` left it (`kinds`'
    /// `EntityRuns::tags`), counted from the first posed vertex.
    pub(super) quad_ids: Vec<u32>,
    /// The bind group and the buffers it binds (buffers compare by identity).
    group: Option<(wgpu::BindGroup, [wgpu::Buffer; 4])>,
}

/// A storage buffer that grows to the next power of two.
struct Grow {
    label: &'static str,
    buffer: Option<wgpu::Buffer>,
}

impl Grow {
    fn ensure(&mut self, device: &wgpu::Device, bytes: u64) -> bool {
        let bytes = bytes.max(256).next_power_of_two();
        if self.buffer.as_ref().is_some_and(|b| b.size() >= bytes) {
            return false;
        }
        self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(self.label),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        true
    }
}

impl EntitySkin {
    /// The entity vertex buffer's usage: the jobs write into it.
    pub(super) fn usage(skinning: bool) -> wgpu::BufferUsages {
        let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        if skinning {
            usage | wgpu::BufferUsages::STORAGE
        } else {
            usage
        }
    }

    /// The compute pipeline, or `None` without compute shaders (the CPU path
    /// then draws every model).
    pub(super) fn new(device: &wgpu::Device, compute: bool) -> Option<Self> {
        // HORIZON_NO_ENTITY_SKIN: every model on the CPU path (A/B runs, a driver's bug).
        if !compute
            || device.limits().max_storage_buffers_per_shader_stage < 4
            || std::env::var_os("HORIZON_NO_ENTITY_SKIN").is_some()
        {
            return None;
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Entity skinning"),
            source: wgpu::ShaderSource::Wgsl(include_str!("entity_skin.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Entity skinning"),
            layout: None,
            module: &module,
            entry_point: Some("skin"),
            // The six lanes write every column before the barrier. A late wave
            // must not clear another lane's pose (#27799), and ordinary models
            // never use this memory.
            compilation_options: wgpu::PipelineCompilationOptions {
                zero_initialize_workgroup_memory: false,
                ..Default::default()
            },
            cache: None,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let internal = pollster::block_on(internal.pop());
        if let Some(e) = internal.or(pollster::block_on(validation.pop())) {
            log::warn!("Horizon renderer: entity models posed on the CPU ({e})");
            return None;
        }
        Some(Self {
            pipeline,
            layout,
            model: Vec::new(),
            model_buffer: None,
            parts: Grow {
                label: "Entity skinning parts",
                buffer: None,
            },
            jobs: Grow {
                label: "Entity skinning jobs",
                buffer: None,
            },
            staged: Vec::new(),
            kinds: EntityRuns::default(),
            quad_ids: Vec::new(),
            group: None,
        })
    }

    /// A world left (`Renderer::release_world_memory`): the bind group and the buffers it
    /// holds, the model store and the grown parts/jobs room give it back (#19332); the next
    /// world registers and dispatches its models anew.
    pub(super) fn release(&mut self) {
        self.group = None;
        self.model.clear();
        self.model.shrink_to_fit();
        self.model_buffer = None;
        self.parts.buffer = None;
        self.jobs.buffer = None;
        self.staged.clear();
        self.staged.shrink_to_fit();
        self.kinds = EntityRuns::default();
        self.quad_ids.clear();
        self.quad_ids.shrink_to_fit();
    }

    /// After a frame given up whose commands never ran (`Renderer::upload_again`): the next
    /// `register` uploads the whole store again. `model` stays, so the game's store, which
    /// counts that frame's models as handed over, is still in step with it.
    pub(super) fn forget_uploads(&mut self) {
        self.group = None;
        self.model_buffer = None;
        // Made in that frame, they may be what failed.
        self.parts.buffer = None;
        self.jobs.buffer = None;
    }

    /// The model vertices stored (`SkinFrame::base` of the next frame).
    pub(super) fn stored(&self) -> u32 {
        self.model.len() as u32
    }

    /// Takes the frame's new models; whether its jobs can run (the store
    /// holds every model they read).
    pub(super) fn register(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &SkinFrame,
    ) -> bool {
        if frame.reset {
            self.model.clear();
            self.model_buffer = None;
        }
        if self.model.len() as u32 != frame.base {
            // Out of step with the game's store: it restarts it.
            return false;
        }
        // Without its buffer (`forget_uploads`) a store with models is uploaded whole below.
        if frame.new_model.is_empty() && (self.model_buffer.is_some() || self.model.is_empty()) {
            return self.model_buffer.is_some()
                || (frame.jobs.is_empty() && frame.cutouts.is_empty());
        }
        let old = self.model.len();
        self.model.extend_from_slice(&frame.new_model);
        let bytes = (self.model.len() * std::mem::size_of::<SkinVertex>()) as u64;
        if self
            .model_buffer
            .as_ref()
            .is_some_and(|b| b.size() >= bytes)
        {
            let buffer = self.model_buffer.as_ref().expect("checked");
            uploads.buffer(
                encoder,
                buffer,
                (old * std::mem::size_of::<SkinVertex>()) as u64,
                bytemuck::cast_slice(&frame.new_model),
            );
        } else {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Entity skinning models"),
                size: bytes.max(256).next_power_of_two(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            uploads.buffer(encoder, &buffer, 0, bytemuck::cast_slice(&self.model));
            self.model_buffer = Some(buffer);
        }
        true
    }

    /// Records the frame's jobs: they write `frame.vertices` vertices into
    /// `out` from vertex `base` on, and the outline jobs `frame.outline_vertices`
    /// from vertex `outline_base` on. The standalone cutouts follow the outlines.
    /// Call after the CPU vertices' upload. A job in one
    /// of `kinds`' runs writes its kind into the layer, as `EntityBatch` does into the
    /// CPU copies' (a job is one draw: a run never splits it); the silhouettes take none.
    pub(super) fn dispatch(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &SkinFrame,
        out: &wgpu::Buffer,
        base: u32,
        outline_base: u32,
    ) {
        let kinds = std::mem::take(&mut self.kinds);
        self.quad_ids.clear();
        if !kinds.is_empty() {
            self.quad_ids.resize(frame.vertices as usize / 4, 0);
            let tags = kinds.tags(frame.jobs.iter().map(|job| job.dst));
            for (job, (_, id)) in frame.jobs.iter().zip(tags) {
                let quads = (job.dst / 4) as usize..((job.dst + job.count) / 4) as usize;
                if let Some(slots) = self.quad_ids.get_mut(quads) {
                    slots.fill(id);
                }
            }
        }
        let bits = kinds.bits(frame.jobs.iter().map(|job| job.dst));
        self.dispatch_jobs(
            device,
            uploads,
            encoder,
            &frame.parts,
            (frame.jobs.iter().zip(bits))
                .map(|(job, kind)| SkinJob {
                    dst: job.dst + base,
                    // As `EntityBatch::tag_kinds` marks the CPU copies: a quad with a kind is in
                    // the ray scene's entity layer too.
                    overlay: job.overlay | super::native_entity::with_ray_layer(kind),
                    ..*job
                })
                .chain(frame.outline_jobs.iter().map(|job| SkinJob {
                    dst: job.dst + outline_base,
                    ..*job
                }))
                .chain(frame.cutouts.iter().map(|(_, job)| SkinJob {
                    dst: job.dst + outline_base + frame.outline_vertices,
                    ..*job
                })),
            out,
        );
        self.kinds = kinds;
        self.kinds.clear();
    }

    /// A standard pack owns the body output; glowing silhouettes keep the ordinary
    /// entity buffer. Both routes use the same model/normal/back-face decoder.
    pub(super) fn dispatch_pack(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        frame: &SkinFrame,
        out: &wgpu::Buffer,
        outline_out: &wgpu::Buffer,
        outline_base: u32,
    ) {
        self.dispatch_jobs(
            device,
            uploads,
            encoder,
            &frame.parts,
            frame.jobs.iter().copied(),
            out,
        );
        self.dispatch_jobs(
            device,
            uploads,
            encoder,
            &frame.parts,
            frame.outline_jobs.iter().map(|job| SkinJob {
                dst: job.dst + outline_base,
                ..*job
            }),
            outline_out,
        );
    }

    fn dispatch_jobs(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut Uploads,
        encoder: &mut wgpu::CommandEncoder,
        parts: &[SkinPart],
        jobs: impl Iterator<Item = SkinJob>,
        out: &wgpu::Buffer,
    ) {
        self.staged.clear();
        self.staged.extend(jobs);
        if self.staged.is_empty() {
            return;
        }
        let Some(model) = &self.model_buffer else {
            return;
        };
        // Whole rows of workgroups past `ROW` jobs: the padding jobs write nothing.
        let count = self.staged.len() as u32;
        let rows = count.div_ceil(ROW);
        let padded = if rows > 1 {
            (rows * ROW) as usize
        } else {
            count as usize
        };
        self.staged.resize(padded, SkinJob::default());
        self.parts
            .ensure(device, std::mem::size_of_val(parts) as u64);
        self.jobs
            .ensure(device, (padded * std::mem::size_of::<SkinJob>()) as u64);
        let (Some(parts_buffer), Some(jobs)) = (&self.parts.buffer, &self.jobs.buffer) else {
            return;
        };
        uploads.buffer(encoder, parts_buffer, 0, bytemuck::cast_slice(parts));
        uploads.buffer(encoder, jobs, 0, bytemuck::cast_slice(&self.staged));
        let key = [
            model.clone(),
            parts_buffer.clone(),
            jobs.clone(),
            out.clone(),
        ];
        if self.group.as_ref().is_none_or(|(_, k)| *k != key) {
            let entries: Vec<_> = key
                .iter()
                .enumerate()
                .map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding: binding as u32,
                    resource: buffer.as_entire_binding(),
                })
                .collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Entity skinning"),
                layout: &self.layout,
                entries: &entries,
            });
            self.group = Some((group, key));
        }
        let Some((group, _)) = &self.group else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Entity skinning"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.dispatch_workgroups(count.min(ROW), rows, 1);
    }
}

/// What `entity_skin.wgsl` writes for `frame`'s jobs, computed on the CPU
/// the same way: the reference its tests hold the shader and the game's walk
/// (`mobs::skin`) to. `model` is the whole store.
pub fn expand(model: &[SkinVertex], frame: &SkinFrame) -> Vec<Vertex> {
    expand_jobs(model, frame, &frame.jobs, frame.vertices)
}

/// [`expand`] of the frame's outline jobs: the silhouettes they write.
pub fn expand_outline(model: &[SkinVertex], frame: &SkinFrame) -> Vec<Vertex> {
    expand_jobs(model, frame, &frame.outline_jobs, frame.outline_vertices)
}

fn expand_jobs(
    model: &[SkinVertex],
    frame: &SkinFrame,
    jobs: &[SkinJob],
    vertices: u32,
) -> Vec<Vertex> {
    let mut out = vec![bytemuck::Zeroable::zeroed(); vertices as usize];
    for mut job in jobs.iter().copied() {
        let translation = (job.mode & SkinJob::PLACED != 0).then(|| {
            let at = glam::Vec3::new(
                job.scroll,
                f32::from_bits(job.glint),
                f32::from_bits(job.cull),
            );
            job.scroll = 0.0;
            job.glint = 0;
            job.cull = 0;
            at
        });
        let compact = job.mode & SkinJob::CREEPER != 0;
        let mode = job.mode & SkinJob::FINISH_MASK;
        let r = job.rect;
        let core = matches!(mode, SkinJob::MODEL | SkinJob::FLAT_MODEL)
            && job.scroll == 0.0
            // The overlay is the layer's low 16 bits: the HDR tier and `OIT_ENTITY` ride above it,
            // added after the CPU walk tags the vertex.
            && matches!(job.overlay & 0xffff, 0 | 1 | 5 | 16..=31)
            && r[0] < r[2]
            && r[1] < r[3];
        for k in 0..job.count {
            let v = model[(job.first + k) as usize];
            let compact_part;
            let part = if compact {
                compact_part =
                    CreeperPose::part(&frame.parts[job.part as usize..], v.part as usize - 1);
                &compact_part
            } else {
                &frame.parts[(job.part + v.part) as usize]
            };
            let mut m = part.transform();
            if let Some(at) = translation {
                m.w_axis = at.extend(1.0);
            }
            let pos = m.transform_point3(glam::Vec3::from_array(v.pos));
            let c = (v.axis % 3) as usize * 3;
            let column = glam::Vec3::from_slice(&part.normal[c..c + 3]);
            let n = if v.axis >= 3 { -column } else { column };
            let packed = n.to_array().map(|v| (v.clamp(-1.0, 1.0) * 127.0) as i8);
            let u = if job.scroll == 0.0 {
                v.uv[0]
            } else {
                (v.uv[0] + job.scroll) % 1.0
            };
            let (color, normal) = if mode == SkinJob::ITEM {
                let color = part.normal[v.axis as usize].to_bits();
                (color, crate::mesher::CULL_BACK)
            } else if matches!(mode, SkinJob::FLAT | SkinJob::FLAT_MODEL) {
                (job.color, [0; 4])
            } else {
                let w = if job.cull != 0 {
                    crate::mesher::SHADED_CULL_W
                } else {
                    -127
                };
                (job.color, [packed[0], packed[1], packed[2], w])
            };
            out[(job.dst + k) as usize] = Vertex {
                pos: pos.to_array(),
                uv: [r[0] + (r[2] - r[0]) * u, r[1] + (r[3] - r[1]) * v.uv[1]],
                layer: job.overlay,
                color,
                light: job.light,
                normal,
                glint_uv: if job.glint != 0 {
                    v.uv
                } else if core {
                    [r[0], -r[1]]
                } else {
                    [0.0, 0.0]
                },
            };
        }
    }
    out
}

/// Whether ordinary entity models may be posed on the GPU this frame. Frame generation follows
/// the CPU copies' motion. A `shaders/` pack (`other_pack`: whether its programs draw the posed
/// range) or one of Horizon's own (`native_pack`: its passes, the shadow map's included, draw
/// the entity buffer from its start, posed range and all) keeps the CPU copies while a native
/// mod reads them (`mod_reads`: `RenderNeeds::entity_spans`): `native_world_drawn` hands it
/// only the CPU stream. A native pack's `[entity]` stage changes nothing: posed vertices carry
/// their kind as the CPU copies do (`EntitySkin::dispatch`).
pub(super) fn poses(
    frame_gen: bool,
    other_pack: Option<bool>,
    native_pack: bool,
    mod_reads: impl FnOnce() -> bool,
) -> bool {
    !frame_gen
        && match other_pack {
            Some(draws) => draws && !mod_reads(),
            None => !native_pack || !mod_reads(),
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skin_that_cannot_be_sorted_as_one_job_stays_on_the_cpu() {
        let mut frame = SkinFrame::default();
        frame.jobs.push(SkinJob {
            count: 73 * 4,
            ..Default::default()
        });
        assert!(!frame.cutout_since(0, 17));
        frame.jobs[0].count = 36 * 4;
        frame.jobs.push(frame.jobs[0]);
        assert!(!frame.cutout_since(0, 17));
        assert!(!frame.has_cutouts);
        assert!(frame.jobs.iter().all(|j| j.overlay == 0 && j.glint == 0));
    }

    #[test]
    fn a_culled_skin_leaves_no_run_and_other_layers_stay_on_the_atlas() {
        let mut frame = SkinFrame::default();
        let atlas = SkinJob {
            count: 4,
            ..Default::default()
        };
        let skin = SkinJob {
            count: 8,
            ..Default::default()
        };
        for job in [atlas, skin, atlas, skin] {
            frame.jobs.push(SkinJob {
                dst: frame.vertices,
                ..job
            });
            if job.count == skin.count {
                assert!(frame.cutout_since(frame.jobs.len() - 1, 17));
            }
            frame.vertices += job.count;
        }
        let keep = frame.mark();
        frame.jobs.push(SkinJob {
            dst: frame.vertices,
            ..skin
        });
        assert!(frame.cutout_since(keep.0, 9));
        frame.vertices += skin.count;
        frame.truncate(keep);
        frame.separate_cutouts();
        assert_eq!(frame.vertices, 8);
        assert_eq!(frame.cutout_vertices(), 16);
        assert!(frame.jobs.iter().map(|job| job.dst).eq([0, 4]));
        assert!(
            frame
                .cutouts
                .iter()
                .map(|(h, j)| (*h, j.dst, j.glint))
                .eq([(17, 0, 0), (17, 8, 0)])
        );
        let mut runs = vec![(17, 0..2)];
        super::super::entity_batch::append_cutout_runs(&mut runs, 5, &frame.cutouts);
        assert_eq!(runs, [(17, 0..2), (17, 5..9)]);
        frame.clear_draws();
        assert!(!frame.pending());
    }

    #[test]
    fn a_native_pack_poses_unless_a_mod_reads_the_cpu_entities() {
        let no_mod = || false;
        let mod_reads = || true;
        // A native pack, with an `[entity]` stage or without.
        assert!(poses(false, None, true, no_mod));
        assert!(!poses(false, None, true, mod_reads));
        assert!(!poses(true, None, true, no_mod));
        // Without a pack, as before: a mod reading the entities doesn't stop it.
        assert!(poses(false, None, false, mod_reads));
        assert!(poses(false, Some(true), false, no_mod));
        assert!(!poses(false, Some(true), false, mod_reads));
        assert!(!poses(false, Some(false), false, no_mod));
    }

    #[test]
    fn an_outlined_glint_only_armour_job_writes_no_silhouette() {
        let mut frame = SkinFrame {
            jobs: vec![
                SkinJob {
                    count: 24,
                    overlay: 0,
                    ..Default::default()
                },
                // The HDR tier rides in the high bits: the low 16 still name the foil.
                SkinJob {
                    count: 12,
                    overlay: (3 << 16) | super::super::entity_batch::ARMOR_GLINT_ONLY_OVERLAY,
                    ..Default::default()
                },
                SkinJob {
                    count: 8,
                    overlay: super::super::entity_batch::ARMOR_GLINT_ONLY_OVERLAY - 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        frame.outline_since(0, 0xff20_c0e0);
        assert_eq!(frame.outline_vertices, 32);
        assert_eq!(frame.outline_jobs.len(), 2);
        assert_eq!(frame.outline_jobs[0].count, 24);
        assert_eq!(frame.outline_jobs[1].count, 8);
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        crate::gfx::test_gpu::optional_device().map(|(_, device, queue)| (device, queue))
    }

    /// A cube's 24 vertices for part `part`, its faces on every axis.
    fn cube(part: u32) -> Vec<SkinVertex> {
        let mut out = Vec::new();
        for axis in 0..6u32 {
            for corner in 0..4u32 {
                let a = (axis % 3) as usize;
                let sign = if axis >= 3 { -0.25 } else { 0.25 };
                let mut pos = [0.0f32; 3];
                pos[a] = sign;
                pos[(a + 1) % 3] = if corner & 1 == 0 { -0.25 } else { 0.25 } + 0.1 * part as f32;
                pos[(a + 2) % 3] = if corner & 2 == 0 { -0.3 } else { 0.3 };
                out.push(SkinVertex {
                    pos,
                    uv: [corner as f32 / 3.0, 0.125 * axis as f32 + 0.0625],
                    axis,
                    part,
                });
            }
        }
        out
    }

    /// A frame given up (its encoder dropped) took the models it registered with it, though the
    /// game counts them as handed over: the next frame poses them all the same, with or without
    /// new models of its own.
    #[test]
    fn a_frame_given_up_uploads_its_models_again() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for more in [false, true] {
            let Some(mut skin) = EntitySkin::new(&device, true) else {
                crate::gfx::test_gpu::skip_or_fail(format_args!("no compute shaders"));
                return;
            };
            let mut model = cube(0);
            let mut frame = SkinFrame {
                new_model: model.clone(),
                parts: vec![SkinPart::new(glam::Mat4::IDENTITY, glam::Mat3::IDENTITY); 2],
                jobs: vec![SkinJob {
                    count: 24,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    ..Default::default()
                }],
                vertices: 24,
                ..Default::default()
            };
            let mut uploads = Uploads::new(&device);
            let mut lost = device.create_command_encoder(&Default::default());
            assert!(skin.register(&device, &mut uploads, &mut lost, &frame));
            drop(lost);
            // As the game does where the store grew by the frame's models.
            assert_eq!(skin.stored(), 24);
            frame.handed();
            skin.forget_uploads();

            if more {
                frame.new_model = cube(1);
                model.extend_from_slice(&frame.new_model);
                frame.jobs.push(SkinJob {
                    first: 24,
                    dst: 24,
                    ..frame.jobs[0]
                });
                frame.vertices = 48;
            }
            let size = u64::from(frame.vertices) * 44;
            let buffer = |usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            let out = buffer(EntitySkin::usage(true) | wgpu::BufferUsages::COPY_SRC);
            let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
            let mut encoder = device.create_command_encoder(&Default::default());
            assert!(skin.register(&device, &mut uploads, &mut encoder, &frame));
            skin.dispatch(&device, &mut uploads, &mut encoder, &frame, &out, 0, 0);
            encoder.copy_buffer_to_buffer(&out, 0, &read, 0, size);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = read.slice(..).get_mapped_range().unwrap();
            let want = expand(&model, &frame);
            assert!(want.iter().any(|v| v.pos != [0.0; 3]));
            assert!(
                *data == *bytemuck::cast_slice::<Vertex, u8>(&want),
                "with new models: {more}"
            );
        }
    }

    /// Two draws of a two-part model with turned, scaled parts, a scrolled
    /// texture and the armour glint, and an item's: the shader writes what
    /// `expand` does, to the bit, after the vertices before them.
    #[test]
    fn the_shader_writes_what_the_cpu_reference_computes() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Some(mut skin) = EntitySkin::new(&device, true) else {
            crate::gfx::test_gpu::skip_or_fail(format_args!("no compute shaders"));
            return;
        };
        let model: Vec<SkinVertex> = (0..=6).flat_map(cube).collect();
        let turn =
            glam::Mat4::from_quat(glam::Quat::from_euler(glam::EulerRot::ZYX, 0.3, -1.1, 2.0));
        let base = glam::Mat4::from_translation(glam::Vec3::new(-3.7, 1.25, 9.1)) * turn;
        let child = base
            * glam::Mat4::from_translation(glam::Vec3::new(0.2, -0.4, 0.05))
            * glam::Mat4::from_scale(glam::Vec3::new(1.0, 2.5, 0.5));
        let normals = glam::Mat3::from_mat4(child).inverse().transpose();
        let normals = glam::Mat3::from_cols(
            normals.x_axis.normalize_or_zero(),
            normals.y_axis.normalize_or_zero(),
            normals.z_axis.normalize_or_zero(),
        );
        let frame = SkinFrame {
            spans: Vec::new(),
            reset: false,
            base: 0,
            new_model: model.clone(),
            parts: vec![
                SkinPart::new(base, glam::Mat3::from_mat4(turn)),
                SkinPart::new(child, normals),
                SkinPart::new(base * turn, glam::Mat3::from_mat4(turn * turn)),
                SkinPart::new(child * turn, glam::Mat3::IDENTITY),
                // Colours whose bits as floats are NaNs and denormals: copied, never computed.
                SkinPart::item(
                    child * turn,
                    [
                        0xff80_4020,
                        0x7fc0_0001,
                        0x0000_0001,
                        0xffff_ffff,
                        0x7f80_0001,
                        0x1234_5678,
                    ],
                ),
            ],
            jobs: vec![
                SkinJob {
                    first: 0,
                    count: 48,
                    part: 0,
                    dst: 0,
                    rect: [0.25, 0.5, 0.375, 0.5625],
                    scroll: 0.0,
                    color: 0xff80_40ff,
                    light: 0xf0_70,
                    overlay: 1,
                    // The bat's encoding: the shader must write -126 like `expand`.
                    cull: 1,
                    ..Default::default()
                },
                SkinJob {
                    first: 24,
                    count: 24,
                    part: 2,
                    dst: 48,
                    rect: [0.0, 0.0, 0.0625, 0.0625],
                    scroll: 0.73,
                    color: u32::MAX,
                    light: 0xf0f0,
                    overlay: 36,
                    glint: 1,
                    ..Default::default()
                },
                // An item's quads: colour by axis from its part, `CULL_BACK` normals.
                SkinJob {
                    first: 0,
                    count: 24,
                    part: 4,
                    dst: 72,
                    rect: [0.5, 0.25, 0.5625, 0.3125],
                    light: 0xa0_30,
                    overlay: 2 << 16,
                    mode: SkinJob::ITEM,
                    ..Default::default()
                },
                // An eyes layer: no normal, even over a culled model's encoding; the
                // tier and OIT tag ride in the overlay word.
                SkinJob {
                    first: 24,
                    count: 24,
                    part: 1,
                    dst: 96,
                    rect: [0.125, 0.75, 0.25, 0.875],
                    color: 0x80ff_ffff,
                    light: 0xf0f0,
                    overlay: crate::gfx::OIT_ENTITY | 3 << 16 | 7,
                    mode: SkinJob::FLAT,
                    cull: 1,
                    ..Default::default()
                },
            ],
            vertices: 120,
            ..Default::default()
        };
        // A glowing entity's silhouette: the item job and the first job again,
        // in its team colour with no normal.
        let mut frame = frame;
        frame.jobs.push(frame.jobs[2]);
        frame.jobs.last_mut().expect("pushed").dst = 120;
        frame.jobs.push(SkinJob {
            dst: 144,
            ..frame.jobs[0]
        });
        frame.vertices = 192;
        frame.outline_since(4, 0xff20_c0e0);
        assert_eq!(frame.outline_vertices, 72);
        // A compact pose mixed with ordinary jobs, and its silhouette.
        // Start at part 1, as the root has no vertices.
        let rotation = glam::Quat::from_euler(glam::EulerRot::ZYX, 0.0, 0.82, -0.65).to_array();
        let pose = CreeperPose {
            pivots: std::array::from_fn(|i| [-0.125, 0.375, i as f32 * 0.0625]),
            rotation: [1, 2, 3, 0, 2, 3],
            head: [rotation; 2],
            legs: [0.6, -0.4].map(|angle| {
                let q = glam::Quat::from_rotation_x(angle);
                [q.x, q.w, q.x, q.w]
            }),
            ..Default::default()
        };
        let first = frame.jobs.len();
        frame.jobs.push(SkinJob {
            first: 24,
            count: 6 * 24,
            part: frame.parts.len() as u32,
            dst: frame.vertices,
            mode: SkinJob::CREEPER,
            ..frame.jobs[0]
        });
        frame.parts.push(frame.parts[0]);
        frame.parts.extend(bytemuck::cast::<_, [SkinPart; 2]>(pose));
        frame.vertices += 6 * 24;
        // Shared frame and item transforms in the same dispatch as the compact pose.
        let at = glam::Vec3::new(-7.25, 3.5, 20.0);
        for mut copy in [frame.jobs[0], frame.jobs[2]] {
            copy.cull = 0;
            copy.dst = frame.vertices;
            frame.vertices += copy.count;
            frame.jobs.push(copy.placed(at));
        }
        let outline = frame.outline_jobs.len();
        frame.outline_since(first, 0xff20_c0e0);
        assert_eq!(
            frame.outline_jobs[outline].mode,
            SkinJob::CREEPER | SkinJob::FLAT_MODEL
        );
        assert_eq!(
            frame.outline_jobs[outline + 1].mode,
            SkinJob::PLACED | SkinJob::FLAT_MODEL
        );
        assert_eq!(
            frame.outline_jobs[outline + 2].mode,
            SkinJob::PLACED | SkinJob::FLAT
        );
        let expected = expand(&model, &frame);
        let outline = expand_outline(&model, &frame);
        // The standalone body follows the outlines. It gets its own texture
        // run but keeps the CPU sort within that run, including equal depths.
        let job = SkinJob {
            overlay: crate::gfx::DYNAMIC_OPAQUE_OVERLAY,
            ..frame.jobs[0]
        };
        let mut cutout = expand_jobs(&model, &frame, &[job], job.count);
        let distance = super::super::entity_batch::quad_distance_sq;
        cutout
            .as_chunks_mut::<4>()
            .0
            .sort_by(|a, b| distance(b).total_cmp(&distance(a)));
        frame.cutouts.push((17, job));
        // The posed vertices land after 5 others, which they leave alone, and the
        // silhouettes 3 past them.
        let before = 5u32;
        let outline_base = before + frame.vertices + 3;
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(outline_base + frame.outline_vertices + frame.cutout_vertices()) * 44,
            usage: EntitySkin::usage(true) | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let sentinel = vec![0xabu8; before as usize * 44];
        queue.write_buffer(&out, 0, &sentinel);
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(skin.register(&device, &mut uploads, &mut encoder, &frame));
        skin.dispatch(
            &device,
            &mut uploads,
            &mut encoder,
            &frame,
            &out,
            before,
            outline_base,
        );
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: out.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, out.size());
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        assert_eq!(&data[..sentinel.len()], &sentinel[..]);
        let got: &[Vertex] = bytemuck::cast_slice(&data[sentinel.len()..]);
        for (i, (got, want)) in got.iter().zip(&expected).enumerate() {
            assert_eq!(
                bytemuck::bytes_of(got),
                bytemuck::bytes_of(want),
                "vertex {i}: {got:?} != {want:?}"
            );
        }
        let (silhouettes, body) = got[(outline_base - before) as usize..].split_at(outline.len());
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(body),
            bytemuck::cast_slice::<_, u8>(&cutout)
        );
        frame.cutouts.clear();
        for (i, (got, want)) in silhouettes.iter().zip(&outline).enumerate() {
            assert_eq!(
                bytemuck::bytes_of(got),
                bytemuck::bytes_of(want),
                "silhouette {i}: {got:?} != {want:?}"
            );
        }
        // A silhouette is its draw's vertex with the colour and no normal
        // (`mark_outline`).
        for (copy, of) in outline.iter().zip(&expected[120..]) {
            let marked = Vertex {
                color: 0xff20_c0e0,
                normal: [0; 4],
                ..*of
            };
            assert_eq!(bytemuck::bytes_of(copy), bytemuck::bytes_of(&marked));
        }

        // Standard packs own the model buffer, while outlines follow unrelated CPU
        // geometry in the ordinary buffer. Neither output may overwrite the other's gap.
        let buffers = [frame.vertices + 3, before + frame.outline_vertices + 2].map(|vertices| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(vertices) * 44,
                usage: EntitySkin::usage(true) | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buffer, 0, &vec![0xab; buffer.size() as usize]);
            buffer
        });
        let reads = buffers.each_ref().map(|buffer| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: buffer.size(),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        skin.dispatch_pack(
            &device,
            &mut uploads,
            &mut encoder,
            &frame,
            &buffers[0],
            &buffers[1],
            before,
        );
        for (buffer, read) in buffers.iter().zip(&reads) {
            encoder.copy_buffer_to_buffer(buffer, 0, read, 0, buffer.size());
        }
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        for read in &reads {
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        for (i, (expected, start)) in [(&expected, 0usize), (&outline, before as usize)]
            .into_iter()
            .enumerate()
        {
            let data = reads[i].slice(..).get_mapped_range().unwrap();
            let first = start * 44;
            let last = first + expected.len() * 44;
            assert!(data[..first].iter().all(|b| *b == 0xab), "prefix {i}");
            assert_eq!(
                &data[first..last],
                bytemuck::cast_slice::<_, u8>(expected),
                "output {i}"
            );
            assert!(data[last..].iter().all(|b| *b == 0xab), "suffix {i}");
        }
    }

    /// Under a native pack's `[entity]` stage, a posed quad carries its run's kind in its
    /// layer, as `EntityBatch` writes it into the CPU copy of the same quad; one in no run, and
    /// every silhouette, carries none.
    #[test]
    fn posed_quads_carry_the_kind_of_their_run_as_the_cpu_copies_do() {
        use crate::gfx::{entity_batch::EntityBatch, native_entity::EntityKind};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Some(mut skin) = EntitySkin::new(&device, true) else {
            crate::gfx::test_gpu::skip_or_fail(format_args!("no compute shaders"));
            return;
        };
        let model: Vec<SkinVertex> = cube(0).into_iter().chain(cube(1)).collect();
        let turn = glam::Mat4::from_rotation_y(0.7);
        let job = |dst, overlay| SkinJob {
            first: 0,
            count: 48,
            dst,
            rect: [0.25, 0.5, 0.375, 0.5625],
            color: u32::MAX,
            light: 0xf0_70,
            overlay,
            ..Default::default()
        };
        let mut frame = SkinFrame {
            new_model: model.clone(),
            parts: vec![SkinPart::new(turn, glam::Mat3::from_mat4(turn)); 2],
            // A mob (its HDR tier in the overlay word), an item entity drawn after it, then
            // a mob whose jobs are an ordinary and an eyes layer.
            jobs: vec![
                job(0, 3 << 16),
                job(48, 0),
                job(96, 7),
                SkinJob {
                    mode: SkinJob::FLAT,
                    ..job(144, crate::gfx::OIT_ENTITY | 5)
                },
            ],
            vertices: 192,
            ..Default::default()
        };
        frame.outline_since(2, 0xff20_c0e0);
        let runs = || {
            let mut runs = EntityRuns::default();
            runs.push(0..48, EntityKind::Entity);
            runs.push(96..192, EntityKind::Entity);
            runs
        };
        // The CPU path's copies of the same draws, through the batch.
        let mut batch = EntityBatch::default();
        batch.kinds = runs();
        batch.update(&expand(&model, &frame), &[], &[], &[], false);
        let layers = |v: &[Vertex]| v.iter().map(|v| v.layer).collect::<Vec<_>>();
        let cpu = layers(&batch.combined);
        let kind = |layer: u32| layer >> super::super::native_entity::KIND_SHIFT & 7;
        assert_eq!(kind(cpu[0]), 1);
        assert_eq!(kind(cpu[48]), 0);

        let outline_base = frame.vertices;
        let size = u64::from(outline_base + frame.outline_vertices) * 44;
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: EntitySkin::usage(true) | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(skin.register(&device, &mut uploads, &mut encoder, &frame));
        skin.kinds = runs();
        skin.dispatch(
            &device,
            &mut uploads,
            &mut encoder,
            &frame,
            &out,
            0,
            outline_base,
        );
        assert_eq!(skin.kinds, EntityRuns::default(), "one frame's runs");
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, size);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        let got: &[Vertex] = bytemuck::cast_slice(&data);
        let (posed, silhouettes) = got.split_at(outline_base as usize);
        assert_eq!(layers(posed), cpu);
        assert_eq!(layers(silhouettes), layers(&expand_outline(&model, &frame)));
    }

    /// A world that left gives its skin buffers back (#19332): `release` drops the bind
    /// group, the model buffer and the grown parts/jobs buffers, and the next world
    /// registers and dispatches its models again.
    #[test]
    fn a_world_that_left_gives_its_skin_buffers_back() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Some(mut skin) = EntitySkin::new(&device, true) else {
            eprintln!("no compute shaders: skipped");
            return;
        };
        let turn = glam::Mat4::from_rotation_y(0.7);
        let pose = SkinPart::new(turn, glam::Mat3::from_mat4(turn));
        let job = |dst| SkinJob {
            first: 0,
            count: 24,
            part: 0,
            dst,
            rect: [0.25, 0.5, 0.375, 0.5625],
            color: u32::MAX,
            light: 0xf0_70,
            ..Default::default()
        };
        // A world at its peak: eight models' cubes, eight parts and eight jobs.
        let mut frame = SkinFrame {
            new_model: (0..8u32).flat_map(cube).collect(),
            parts: vec![pose; 8],
            jobs: (0..8u32).map(|i| job(i * 24)).collect(),
            vertices: 8 * 24,
            ..Default::default()
        };
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Skin test out"),
            size: u64::from(frame.vertices) * 44,
            usage: EntitySkin::usage(true),
            mapped_at_creation: false,
        });
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(skin.register(&device, &mut uploads, &mut encoder, &frame));
        skin.dispatch(&device, &mut uploads, &mut encoder, &frame, &out, 0, 0);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        assert!(skin.group.is_some());
        assert!(skin.model_buffer.is_some());
        assert!(skin.parts.buffer.as_ref().is_some_and(|b| b.size() > 256));
        assert!(skin.jobs.buffer.as_ref().is_some_and(|b| b.size() > 256));
        skin.release();
        assert!(skin.group.is_none(), "the bind group is dropped");
        assert!(skin.model_buffer.is_none(), "the model buffer is dropped");
        assert!(skin.model.is_empty(), "the model store is empty");
        assert!(skin.parts.buffer.is_none(), "the parts buffer is dropped");
        assert!(skin.jobs.buffer.is_none(), "the jobs buffer is dropped");
        assert_eq!(skin.kinds, EntityRuns::default());
        // The next world registers its models and dispatches its jobs from the start.
        frame.reset = true;
        frame.base = 0;
        frame.new_model = cube(0);
        frame.parts = vec![pose];
        frame.jobs = vec![job(0)];
        frame.vertices = 24;
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(skin.register(&device, &mut uploads, &mut encoder, &frame));
        skin.dispatch(&device, &mut uploads, &mut encoder, &frame, &out, 0, 0);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        assert!(
            skin.model_buffer.is_some(),
            "the next world's models are stored"
        );
        assert!(
            skin.parts.buffer.is_some(),
            "the next world's parts are stored"
        );
        assert!(
            skin.jobs.buffer.is_some(),
            "the next world's jobs are stored"
        );
        assert!(skin.group.is_some(), "the next world binds its group");
    }
}
