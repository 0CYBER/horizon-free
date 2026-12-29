//! During flattening, retain just the faces that can cover a texel of a
//! native pack's solid shadow map. Each call has room for all of its quads.

use super::{BindingKey, CachedGroup, Flat, GROUP_LIMIT, Source};
use crate::gfx::{arena::Arena, external, native_pack, native_shadow, upload::Uploads};

/// One quad per invocation of `flatten_shadow` in shadow_cull.wgsl.
pub(super) const GROUP_QUADS: u32 = 256;

pub(in crate::gfx) struct View {
    matrix: [[f32; 4]; 4],
    map: [f32; 4],
}

impl View {
    pub(in crate::gfx) fn new(
        pack: &dyn external::ExternalPipeline,
        view: &external::ShadowView,
    ) -> Option<Self> {
        // Other packs may voxelize shadows or otherwise need every face.
        let pack = (pack as &dyn std::any::Any).downcast_ref::<native_pack::NativePack>()?;
        let shadow = pack.shadow.as_ref()?;
        if pack.displacement.is_some() || shadow.moving || shadow.flat.is_none() {
            return None;
        }
        let camera = pack.frame.shadow_camera.as_ref()?;
        let side = camera.resolution as f32;
        // On fine maps most quads cover a sample. Flatten those lists
        // directly and leave the extra pipeline uninitialized.
        if camera.resolution > 512 || camera.distance < side * 0.375 {
            return None;
        }
        let k = native_shadow::distortion(camera.distance, camera.resolution);
        Some(Self {
            matrix: view.cull.to_cols_array_2d(),
            map: [side, k, 0.0, 0.0],
        })
    }
}

pub(super) struct Filter {
    pipeline: wgpu::ComputePipeline,
    light: wgpu::Buffer,
    group: wgpu::BindGroup,
    pages: wgpu::BindGroupLayout,
}

impl Filter {
    fn supported(limits: &wgpu::Limits) -> bool {
        limits.max_storage_buffers_per_shader_stage >= 6
            && limits.max_compute_invocations_per_workgroup >= GROUP_QUADS
            && limits.max_compute_workgroup_size_x >= GROUP_QUADS
    }

    pub(super) fn new(device: &wgpu::Device) -> Option<Self> {
        if !Self::supported(&device.limits()) {
            return None;
        }
        let light = super::grown(
            device,
            "Shadow culling camera",
            80,
            wgpu::BufferUsages::UNIFORM,
        )?;
        native_pack::checked(device, || {
            let label = Some("Flatten solid shadow casters");
            let source = crate::gfx::terrain_shader() + include_str!("shadow_cull.wgsl");
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label,
                layout: None,
                module: &shader,
                entry_point: Some("flatten_shadow"),
                compilation_options: Default::default(),
                cache: None,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 21,
                    resource: light.as_entire_binding(),
                }],
            });
            let pages = pipeline.get_bind_group_layout(1);
            Self {
                pipeline,
                light,
                group,
                pages,
            }
        })
        .ok()
    }
}

impl Flat {
    pub(super) fn prepare_shadow(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut Uploads,
        arena: &Arena,
        view: View,
    ) {
        let mut projection = [[0.0; 4]; 5];
        projection[..4].copy_from_slice(&view.matrix);
        projection[4] = view.map;
        let Some(filter) = self.shadow_filter.get().and_then(Option::as_ref) else {
            unreachable!("shadow filtering is only planned when its pipeline is available")
        };
        uploads.buffer(encoder, &filter.light, 0, bytemuck::bytes_of(&projection));
        let mut used = 0;
        for &(source, first, count) in &self.segments {
            let Source::Shadow(page) = source else {
                continue;
            };
            let buffers = [
                &self.origins,
                &self.ranges,
                &self.phase2_calls,
                &self.indices,
                &self.pages[page as usize]
                    .as_ref()
                    .expect("prepared page")
                    .blocks,
                arena.buffer(page),
            ];
            if self
                .shadow_groups
                .get(used)
                .is_none_or(|g| !g.key.matches(first, count, buffers))
            {
                let entries = std::array::from_fn::<_, 6, _>(|i| wgpu::BindGroupEntry {
                    binding: [2, 3, 4, 5, 6, 19][i],
                    resource: if i == 1 {
                        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: buffers[i],
                            offset: first * 16,
                            size: wgpu::BufferSize::new(count * 16),
                        })
                    } else {
                        buffers[i].as_entire_binding()
                    },
                });
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Solid shadow casters"),
                    layout: &filter.pages,
                    entries: &entries,
                });
                self.shadow_groups.truncate(used);
                self.shadow_groups.push(CachedGroup {
                    key: BindingKey {
                        first,
                        count,
                        buffers: buffers.map(Clone::clone),
                    },
                    group,
                });
            }
            used += 1;
        }
        self.shadow_groups.truncate(used);
    }

    pub(in crate::gfx) fn flatten_shadow(&self, encoder: &mut wgpu::CommandEncoder) {
        if !self.shadow_groups.is_empty()
            && let Some(filter) = self.shadow_filter.get().and_then(Option::as_ref)
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Flatten solid shadow casters"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&filter.pipeline);
            pass.set_bind_group(0, &filter.group, &[]);
            for page in &self.shadow_groups {
                let count = page.key.count as u32;
                pass.set_bind_group(1, &page.group, &[]);
                pass.dispatch_workgroups(count.min(GROUP_LIMIT), count.div_ceil(GROUP_LIMIT), 1);
            }
        }
    }

    /// The solid shadow calls, either drawn in full or sharing the indirect
    /// buffer after the camera's second pass. Translucent shadows stay ordered.
    pub(in crate::gfx) fn draw_shadow_solid<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        vertices: impl Fn(u32) -> wgpu::BufferSlice<'a>,
    ) {
        let [first, _, end] = self.shadow_calls;
        let calls = &self.calls[first..end];
        if self.shadow_groups.is_empty() {
            self.draw(pass, calls, vertices);
            return;
        }
        let offset = self.solid_calls - self.phase1_calls;
        self.draw_indirect(pass, calls, offset, vertices);
    }
}

/// Keep the last face of the first group and the sole face of the next.
/// The camera still draws its first face even though it misses the map.
#[test]
fn shadow_keeps_possible_samples_after_the_camera_indices() {
    use crate::gfx::test_gpu;
    let _gpu = test_gpu::lock();
    let Some((adapter, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    if !adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION)
        || !Filter::supported(&device.limits())
    {
        test_gpu::skip_or_fail("shadow compaction unavailable");
        return;
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[],
    });
    let mut arena = Arena::new(&device, 24, 64, true);
    let Some(mut flat) = Flat::test_flat(&device, &layout, arena.page_vertices(), true) else {
        test_gpu::skip_or_fail("flat pipelines unavailable");
        return;
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut uploads = Uploads::new(&device);
    let (page, start) = arena.alloc(&device, &mut encoder, 257 * 4).unwrap();
    assert_eq!(start, 0);
    let id = flat.add(&device, &mut encoder, &mut uploads, page, start, 257 * 4);
    // Coordinates in texels on an 8 x 8 map. Subtract the section's X origin.
    let mut vertices = Vec::new();
    // Off-map, between samples, crossing a sample and within the rounding margin.
    let off_map = std::iter::repeat_n((8.25f32, 9.0), 254);
    for (left, right) in off_map.chain([(4.0, 4.25), (4.25, 4.75), (4.45, 4.48)]) {
        for (x, y) in [(left, 4.0), (left, 5.0), (right, 5.0), (right, 4.0)] {
            vertices.push([x * 0.25 - 3.0, y * 0.25 - 1.0, 0.5, 0.0, 0.0, 0.0]);
        }
    }
    queue.write_buffer(arena.buffer(page), 0, bytemuck::cast_slice(&vertices));
    let mut marks = [usize::MAX; super::MARKS];
    marks[..3].copy_from_slice(&[1, 2, 2]);
    let view = View {
        matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
        map: [8.0, 0.0, 0.0, 0.0],
    };
    assert!(flat.prepare(
        &device,
        &mut encoder,
        &mut uploads,
        &[[6, 1, 0, 0, 0], [257 * 6, 1, 0, 0, 0]],
        &[(page, None); 2],
        1,
        1,
        marks,
        [1, 0, 1],
        0..0,
        None,
        None,
        false,
        std::iter::once((id, [2.0, 0.0, 0.0, 0.0])),
        |_| unreachable!(),
        arena.buffer(page),
        true,
        Some((&arena, view)),
        None,
    ));
    assert_eq!(flat.shadow_groups.len(), 1);
    flat.flatten_shadow(&mut encoder);
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 20 + 18 * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_buffer_to_buffer(&flat.phase2_calls, 0, &read, 0, 20);
    encoder.copy_buffer_to_buffer(&flat.indices, 0, &read, 20, 18 * 4);
    uploads.finish(&encoder);
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = read.slice(..).get_mapped_range().unwrap();
    let words: &[u32] = bytemuck::cast_slice(&data);
    assert_eq!(&words[..5], &[12, 1, 6, 0, 0]);
    assert_eq!(&words[5..11], &[0, 1, 2, 0, 2, 3]);
    let mut kept = [&words[11..17], &words[17..23]];
    kept.sort_unstable();
    assert_eq!(kept[0], &[1020, 1021, 1022, 1020, 1022, 1023]);
    assert_eq!(kept[1], &[1024, 1025, 1026, 1024, 1026, 1027]);
}
