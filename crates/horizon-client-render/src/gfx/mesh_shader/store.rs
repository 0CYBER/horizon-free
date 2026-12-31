// Per-page GPU meshlet buffers, compute culling passes, and indirect draw handles.

struct PageGpu {
    resident_storage: wgpu::Buffer,
    resident_capacity: usize,
    resident_uploaded_revision: u64,
    resident_count: u32,
    active_slices: wgpu::Buffer,
    temp_slices: wgpu::Buffer,
    slice_capacity: usize,
    occl_candidates: wgpu::Buffer,
    seen_bits: wgpu::Buffer,
    seen_words: usize,
    seen_needs_reset: bool,
    cutout_offsets: wgpu::Buffer,
    cutout_block_sums: wgpu::Buffer,
    cull_uniform: wgpu::Buffer,
    draw_uniform: wgpu::Buffer,
    state: wgpu::Buffer,
    indirect: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    cull_bind_group: wgpu::BindGroup,
    finalize_bind_group: wgpu::BindGroup,
    prepared_revision: u64,
}

/// Prepared immutable GPU draw handle for a `(page, pass_kind)` direct mesh dispatch.
#[derive(Clone, Copy)]
pub(in crate::gfx) struct MeshPageDraw<'a> {
    pub bind_group: &'a wgpu::BindGroup,
    pub uniform_offset: u32,
    pub indirect_buffer: &'a wgpu::Buffer,
    pub indirect_offset: u64,
}

/// GPU store managing per-page resident meshlets, direct slice compaction, and two-phase Hi-Z.
pub(in crate::gfx) struct MeshSectionStore {
    config: MeshShaderConfig,
    table: MeshletTable,
    gpu_pages: std::collections::BTreeMap<u32, PageGpu>,
    draw_uniform_stride: u32,
    max_mesh_wg_dim: u32,
    max_mesh_wg_total: u32,
    max_compute_wg_dim: u32,
    bind_group_layout: wgpu::BindGroupLayout,
    cull_bind_group_layout: wgpu::BindGroupLayout,
    finalize_bind_group_layout: wgpu::BindGroupLayout,
    cull_phase1_pipeline: wgpu::ComputePipeline,
    finalize_pipeline: wgpu::ComputePipeline,
    scan_cutout_blocks_pipeline: wgpu::ComputePipeline,
    scan_cutout_block_sums_pipeline: wgpu::ComputePipeline,
    scatter_pipeline: wgpu::ComputePipeline,
    reset_phase2_pipeline: wgpu::ComputePipeline,
    hiz_test_pipeline: Option<wgpu::ComputePipeline>,
    frame_counter: u32,
    last_camera: Option<glam::DVec3>,
    scratch_pages: Vec<u32>,
    active_pages: Vec<u32>,
    scratch_dispatches: Vec<(u32, u32)>,
    scratch_seen_ones: Vec<u32>,
}

impl MeshSectionStore {
    /// Each page uses separate opaque and cutout dispatches; conservatively bound either one.
    pub fn pages_fit_dispatch(&self) -> bool {
        pages_fit_dispatch(
            self.table.pages.values().map(|page| page.resident_count),
            self.config.max_slices_per_meshlet() as usize,
            dispatch_capacity(self.max_mesh_wg_dim, self.max_mesh_wg_total),
        )
    }

    fn invalidate_page(&mut self, page: u32) {
        if let Some(pg) = self.gpu_pages.get_mut(&page) {
            pg.prepared_revision = 0;
        }
    }

    #[cfg(test)]
    pub fn insert_section(&mut self, page: u32, solid_base: u32, meshlets: &[MeshletDesc]) {
        self.table.insert_section(page, solid_base, meshlets);
        self.invalidate_page(page);
    }

    pub fn insert_section_at(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        meshlets: &[MeshletDesc],
    ) {
        self.table
            .insert_section_at(page, solid_base, section_pos, meshlets);
        self.invalidate_page(page);
    }

    pub fn remove_section(&mut self, page: u32, solid_base: u32) {
        self.table.remove_section(page, solid_base);
        self.invalidate_page(page);
    }

    pub fn relocate_section(
        &mut self,
        from_page: u32,
        from_solid_base: u32,
        to_page: u32,
        to_solid_base: u32,
    ) {
        self.table
            .relocate_section(from_page, from_solid_base, to_page, to_solid_base);
        self.invalidate_page(from_page);
        self.invalidate_page(to_page);
    }

    pub fn retire_page(&mut self, page: u32) {
        self.table.retire_page(page);
        self.gpu_pages.remove(&page);
    }

    pub fn trim(&mut self, live: impl Fn(u32) -> bool) {
        let dead: Vec<u32> = self
            .gpu_pages
            .keys()
            .chain(self.table.pages.keys())
            .copied()
            .filter(|&page| !live(page))
            .collect();
        for page in dead {
            self.retire_page(page);
        }
    }

    pub fn clear(&mut self) {
        self.table.clear();
        self.gpu_pages.clear();
        self.active_pages.clear();
        self.last_camera = None;
    }

    pub fn forget_uploads(&mut self) {
        for pg in self.gpu_pages.values_mut() {
            pg.resident_uploaded_revision = 0;
            pg.prepared_revision = 0;
            pg.seen_needs_reset = true;
        }
        self.active_pages.clear();
        self.last_camera = None;
    }

    pub fn uses_hiz(&self) -> bool {
        self.hiz_test_pipeline.is_some()
    }

    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    pub fn config(&self) -> MeshShaderConfig {
        self.config
    }

    fn ensure_page_buffers(
        &mut self,
        device: &wgpu::Device,
        page: u32,
        needed_resident: usize,
        needed_slices: usize,
    ) -> bool {
        let needed_seen = seen_bitset_words(needed_resident);
        let needs_resident = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_resident > pg.resident_capacity);
        let needs_slices = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_slices > pg.slice_capacity);
        let needs_seen = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_seen > pg.seen_words);

        if !(needs_resident || needs_slices || needs_seen) {
            return true;
        }

        let res_cap = self
            .gpu_pages
            .get(&page)
            .map_or(0, |pg| pg.resident_capacity)
            .max(needed_resident.next_power_of_two().max(64));
        let slice_cap = self
            .gpu_pages
            .get(&page)
            .map_or(0, |pg| pg.slice_capacity)
            .max(needed_slices.next_power_of_two().max(128));
        let seen_words = seen_bitset_words(res_cap);

        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let resident_storage = needs_resident.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain resident meshlet storage"),
                size: (res_cap * std::mem::size_of::<GpuMeshlet>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let occl_candidates = needs_resident.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain meshlet occlusion candidates"),
                size: (res_cap * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let seen_bits = (needs_resident || needs_seen).then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain meshlet seen history"),
                size: (seen_words * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        });
        let (cutout_offsets, cutout_block_sums) = if needs_resident {
            let block_words = res_cap.div_ceil(256).max(1);
            (
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cutout offsets"),
                    size: (res_cap * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cutout block sums"),
                    size: (block_words * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
            )
        } else {
            (None, None)
        };
        let (active_slices, temp_slices) = if needs_slices {
            let bytes = (slice_cap * 16) as u64;
            (
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh active slices"),
                    size: bytes,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })),
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh temp slices"),
                    size: bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
            )
        } else {
            (None, None)
        };

        match self.gpu_pages.entry(page) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                let resident_storage = resident_storage.expect("new page resident storage");
                let occl_candidates = occl_candidates.expect("new page occl candidates");
                let seen_bits = seen_bits.expect("new page seen bits");
                let cutout_offsets = cutout_offsets.expect("new page cutout offsets");
                let cutout_block_sums = cutout_block_sums.expect("new page cutout block sums");
                let active_slices = active_slices.expect("new page active slices");
                let temp_slices = temp_slices.expect("new page temp slices");
                let cull_uniform = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cull uniform"),
                    size: std::mem::size_of::<MeshCullParams>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let draw_uniform = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh draw uniform"),
                    size: u64::from(DRAW_SLOTS) * u64::from(self.draw_uniform_stride),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let state = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cull state"),
                    size: (INDIRECT_STATE_WORDS * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let indirect = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet indirect args"),
                    size: (INDIRECT_STATE_WORDS * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::INDIRECT
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                if pollster::block_on(oom.pop()).is_some() {
                    log::warn!(
                        "Horizon renderer: out of GPU memory allocating mesh buffers for page \
                         {page} ({res_cap} meshlets, {slice_cap} slices); retrying next frame"
                    );
                    return false;
                }
                let bind_group = create_page_bind_group(
                    device,
                    &self.bind_group_layout,
                    &active_slices,
                    &draw_uniform,
                    &state,
                );
                let cull_bind_group = create_cull_bind_group(
                    device,
                    &self.cull_bind_group_layout,
                    &resident_storage,
                    &active_slices,
                    &temp_slices,
                    &state,
                    &occl_candidates,
                    &seen_bits,
                    &cull_uniform,
                    &cutout_offsets,
                    &cutout_block_sums,
                );
                let finalize_bind_group =
                    create_finalize_bind_group(device, &self.finalize_bind_group_layout, &indirect);
                slot.insert(PageGpu {
                    resident_storage,
                    resident_capacity: res_cap,
                    resident_uploaded_revision: 0,
                    resident_count: 0,
                    active_slices,
                    temp_slices,
                    slice_capacity: slice_cap,
                    occl_candidates,
                    seen_bits,
                    seen_words,
                    seen_needs_reset: true,
                    cutout_offsets,
                    cutout_block_sums,
                    cull_uniform,
                    draw_uniform,
                    state,
                    indirect,
                    bind_group,
                    cull_bind_group,
                    finalize_bind_group,
                    prepared_revision: 0,
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if pollster::block_on(oom.pop()).is_some() {
                    log::warn!(
                        "Horizon renderer: out of GPU memory growing mesh buffers for page \
                         {page} ({res_cap} meshlets, {slice_cap} slices); keeping previous \
                         capacity and retrying next frame"
                    );
                    return false;
                }
                let pg = slot.get_mut();
                if let Some(buf) = resident_storage {
                    pg.resident_storage = buf;
                    pg.resident_capacity = res_cap;
                    pg.resident_uploaded_revision = 0;
                    pg.seen_needs_reset = true;
                }
                if let Some(buf) = occl_candidates {
                    pg.occl_candidates = buf;
                }
                if let Some(buf) = seen_bits {
                    pg.seen_bits = buf;
                    pg.seen_words = seen_words;
                    pg.seen_needs_reset = true;
                }
                if let Some(buf) = cutout_offsets {
                    pg.cutout_offsets = buf;
                    pg.cutout_block_sums =
                        cutout_block_sums.expect("cutout block sums allocated with offsets");
                }
                if let Some(buf) = active_slices {
                    pg.active_slices = buf;
                    pg.temp_slices = temp_slices.expect("temp slices allocated with active");
                    pg.slice_capacity = slice_cap;
                }
                pg.bind_group = create_page_bind_group(
                    device,
                    &self.bind_group_layout,
                    &pg.active_slices,
                    &pg.draw_uniform,
                    &pg.state,
                );
                pg.cull_bind_group = create_cull_bind_group(
                    device,
                    &self.cull_bind_group_layout,
                    &pg.resident_storage,
                    &pg.active_slices,
                    &pg.temp_slices,
                    &pg.state,
                    &pg.occl_candidates,
                    &pg.seen_bits,
                    &pg.cull_uniform,
                    &pg.cutout_offsets,
                    &pg.cutout_block_sums,
                );
                pg.finalize_bind_group = create_finalize_bind_group(
                    device,
                    &self.finalize_bind_group_layout,
                    &pg.indirect,
                );
                pg.prepared_revision = 0;
            }
        }
        true
    }

    /// Uploads dirty resident meshlets once per page revision, resets `seen_bits` on page revision
    /// changes or camera teleports, and executes Phase 1 compute culling + 4-band compaction.
    pub fn prepare_gpu_cull_pages<'a>(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        camera: glam::DVec3,
        planes: [[f32; 4]; 6],
        view_proj: [[f32; 4]; 4],
        eye: [f32; 4],
        viewport: [f32; 2],
        merged_spread: f32,
        no_eye: bool,
        occlude: bool,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) -> Option<usize> {
        let teleported = is_teleport(self.last_camera, camera);
        self.last_camera = Some(camera);
        if teleported {
            for pg in self.gpu_pages.values_mut() {
                pg.seen_needs_reset = true;
            }
        }
        let retest_phase = self.frame_counter & 3;
        self.frame_counter = self.frame_counter.wrapping_add(1);

        let occl_enabled = occlude && self.hiz_test_pipeline.is_some();
        let skip_facing = u32::from(no_eye);
        let occl_flag = if occl_enabled { 2u32 } else { 0u32 };
        let max_slices_per = self.config.max_slices_per_meshlet() as usize;

        let mut pages = std::mem::take(&mut self.scratch_pages);
        pages.clear();
        pages.extend(self.table.pages.keys().copied());
        self.scratch_dispatches.clear();
        self.active_pages.clear();

        for &page in &pages {
            if page_group(page).is_none() {
                self.invalidate_page(page);
                continue;
            }
            let (revision, resident_count) = {
                let entry = self.table.pages.get(&page).expect("page exists in table");
                (entry.revision, entry.resident_count)
            };
            if resident_count == 0 {
                self.invalidate_page(page);
                continue;
            }

            let needed_slices = (resident_count * max_slices_per).max(128);
            if !self.ensure_page_buffers(device, page, resident_count.max(64), needed_slices) {
                self.scratch_dispatches.clear();
                self.active_pages.clear();
                self.scratch_pages = pages;
                return None;
            }

            let needs_resident_upload = self
                .gpu_pages
                .get(&page)
                .is_some_and(|pg| pg.resident_uploaded_revision != revision);
            if needs_resident_upload {
                let (_, staged) = self.table.stage_page(page);
                let pg = self
                    .gpu_pages
                    .get_mut(&page)
                    .expect("page GPU storage must exist");
                uploads.buffer(
                    encoder,
                    &pg.resident_storage,
                    0,
                    bytemuck::cast_slice(staged),
                );
                pg.resident_uploaded_revision = revision;
                pg.resident_count = staged.len() as u32;
                pg.seen_needs_reset = true;
            }

            let pg = self
                .gpu_pages
                .get_mut(&page)
                .expect("page GPU storage must exist");
            let res_count = pg.resident_count;
            let slice_cap = pg.slice_capacity as u32;

            if pg.seen_needs_reset {
                let words = seen_bitset_words(res_count as usize);
                if self.scratch_seen_ones.len() < words {
                    self.scratch_seen_ones.resize(words, u32::MAX);
                }
                uploads.buffer(
                    encoder,
                    &pg.seen_bits,
                    0,
                    bytemuck::cast_slice(&self.scratch_seen_ones[..words]),
                );
                pg.seen_needs_reset = false;
            }

            let zero_state = [0u32; INDIRECT_STATE_WORDS];
            uploads.buffer(encoder, &pg.state, 0, bytemuck::cast_slice(&zero_state));
            let cutout_bytes = u64::from(res_count) * std::mem::size_of::<u32>() as u64;
            if cutout_bytes > 0 {
                encoder.clear_buffer(&pg.cutout_offsets, 0, Some(cutout_bytes));
            }

            let page_bits = (page & 0x3f) << 8;
            let cull_params = MeshCullParams {
                planes,
                view_proj,
                eye,
                counts: [
                    res_count,
                    slice_cap,
                    skip_facing | occl_flag | page_bits | (retest_phase << 16),
                    self.max_mesh_wg_dim,
                ],
                limits: [
                    self.max_mesh_wg_total,
                    self.max_compute_wg_dim,
                    merged_spread.to_bits(),
                    0,
                ],
            };
            uploads.buffer(
                encoder,
                &pg.cull_uniform,
                0,
                bytemuck::bytes_of(&cull_params),
            );

            for (slot_idx, pass_kind) in [PASS_OPAQUE, PASS_CUTOUT].into_iter().enumerate() {
                let draw_params =
                    MeshDrawParams::new(pass_kind, page_bits, viewport[0], viewport[1]);
                uploads.buffer(
                    encoder,
                    &pg.draw_uniform,
                    u64::from(slot_idx as u32 * self.draw_uniform_stride),
                    bytemuck::bytes_of(&draw_params),
                );
            }

            pg.prepared_revision = revision;
            self.scratch_dispatches.push((page, res_count));
            self.active_pages.push(page);
        }
        self.scratch_pages = pages;

        if !self.scratch_dispatches.is_empty() {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Mesh cull phase 1"),
                timestamp_writes: timing.and_then(|t| t.compute_writes("Mesh cull phase 1")),
            });
            cpass.set_pipeline(&self.cull_phase1_pipeline);
            for &(page, res_count) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                let group1 = page_group(page).expect("checked page_group above");
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.set_bind_group(1, group1, &[]);
                let (wg_x, wg_y, wg_z) =
                    dispatch_2d(res_count.div_ceil(64), self.max_compute_wg_dim, u32::MAX);
                cpass.dispatch_workgroups(wg_x, wg_y, wg_z);
            }
            cpass.set_pipeline(&self.finalize_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.set_bind_group(1, &pg.finalize_bind_group, &[]);
                cpass.dispatch_workgroups(1, 1, 1);
            }
            cpass.set_pipeline(&self.scan_cutout_blocks_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass
                    .dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET);
            }
            cpass.set_pipeline(&self.scan_cutout_block_sums_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_SUMS_INDIRECT_OFFSET);
            }
            cpass.set_pipeline(&self.scatter_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.dispatch_workgroups_indirect(&pg.indirect, SCATTER_INDIRECT_OFFSET);
            }
        }

        Some(self.active_pages.len() * 2)
    }

    /// Runs Phase 2 conservative reversed-Z Hi-Z occlusion testing on queued candidates,
    /// updates `seen_bits`, and compacts newly visible slices into `active_slices`.
    pub fn run_phase2_hiz<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        hiz_read_group: &wgpu::BindGroup,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        let Some(hiz_pipeline) = &self.hiz_test_pipeline else {
            return;
        };
        if self.active_pages.is_empty() {
            return;
        }
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            let cutout_bytes = u64::from(pg.resident_count) * std::mem::size_of::<u32>() as u64;
            if cutout_bytes > 0 {
                encoder.clear_buffer(&pg.cutout_offsets, 0, Some(cutout_bytes));
            }
        }
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Mesh Hi-Z phase 2"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Mesh Hi-Z phase 2")),
        });
        cpass.set_pipeline(&self.reset_phase2_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups(1, 1, 1);
        }
        cpass.set_pipeline(hiz_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            let Some(group1) = page_group(page) else {
                continue;
            };
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.set_bind_group(1, group1, &[]);
            cpass.set_bind_group(2, hiz_read_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, HIZ_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.finalize_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.set_bind_group(1, &pg.finalize_bind_group, &[]);
            cpass.dispatch_workgroups(1, 1, 1);
        }
        cpass.set_pipeline(&self.scan_cutout_blocks_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.scan_cutout_block_sums_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_SUMS_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.scatter_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, SCATTER_INDIRECT_OFFSET);
        }
    }

    pub fn active_pages(&self) -> &[u32] {
        &self.active_pages
    }

    pub fn page_draw(&self, page: u32, pass_kind: u32) -> Option<MeshPageDraw<'_>> {
        let current_rev = self.table.page_revision(page)?;
        let pg = self.gpu_pages.get(&page)?;
        if pg.prepared_revision != current_rev || pg.resident_uploaded_revision != current_rev {
            return None;
        }
        let (slot_idx, indirect_offset) = match pass_kind {
            PASS_OPAQUE => (0u32, OPAQUE_INDIRECT_OFFSET),
            PASS_CUTOUT => (1u32, CUTOUT_INDIRECT_OFFSET),
            _ => return None,
        };
        Some(MeshPageDraw {
            bind_group: &pg.bind_group,
            uniform_offset: slot_idx * self.draw_uniform_stride,
            indirect_buffer: &pg.indirect,
            indirect_offset,
        })
    }
}

fn create_page_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    active_slices: &wgpu::Buffer,
    draw_uniform: &wgpu::Buffer,
    indirect: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain mesh slices"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: active_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: draw_uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<MeshDrawParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: indirect.as_entire_binding(),
            },
        ],
    })
}

fn create_cull_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resident_storage: &wgpu::Buffer,
    active_slices: &wgpu::Buffer,
    temp_slices: &wgpu::Buffer,
    indirect: &wgpu::Buffer,
    occl_candidates: &wgpu::Buffer,
    seen_bits: &wgpu::Buffer,
    cull_uniform: &wgpu::Buffer,
    cutout_offsets: &wgpu::Buffer,
    cutout_block_sums: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain meshlet GPU cull"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: resident_storage.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: active_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: temp_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: indirect.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: occl_candidates.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: seen_bits.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: cull_uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<MeshCullParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: cutout_offsets.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: cutout_block_sums.as_entire_binding(),
            },
        ],
    })
}

fn create_finalize_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    indirect: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain meshlet finalize indirect args"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 2,
            resource: indirect.as_entire_binding(),
        }],
    })
}

/// Allocates a [`MeshSectionStore`] only when `device` was opened with mesh shaders enabled.
pub(in crate::gfx) fn new_store(
    device: &wgpu::Device,
    hiz_read_layout: Option<&wgpu::BindGroupLayout>,
    config: MeshShaderConfig,
) -> Option<MeshSectionStore> {
    let limits = device.limits();
    if !on(device)
        || !super::mesh_autotune::config_fits_limits(config, &limits)
        || limits.max_storage_buffers_per_shader_stage < CULL_MIN_STORAGE_BUFFERS
        || limits.max_compute_workgroup_size_x < 256
        || limits.max_compute_invocations_per_workgroup < 256
    {
        return None;
    }
    let align = limits.min_uniform_buffer_offset_alignment.max(1);
    let draw_uniform_stride =
        (std::mem::size_of::<MeshDrawParams>() as u32).next_multiple_of(align);
    let max_mesh_wg_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_mesh_wg_total = limits.max_mesh_workgroup_total_count.max(1);
    let max_compute_wg_dim = limits.max_compute_workgroups_per_dimension.clamp(1, 65_535);

    let cull_layout = cull_bind_group_layout(device);
    let finalize_layout = finalize_bind_group_layout(device);
    let g1_layout = group1_layout(device);
    let cull_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet GPU cull layout"),
        bind_group_layouts: &[Some(&cull_layout), Some(&g1_layout)],
        ..Default::default()
    });
    let finalize_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet finalize layout"),
        bind_group_layouts: &[Some(&cull_layout), Some(&finalize_layout)],
        ..Default::default()
    });
    let state_only_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet state-only layout"),
        bind_group_layouts: &[Some(&cull_layout)],
        ..Default::default()
    });
    let cull_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Terrain meshlet GPU cull shader"),
        source: wgpu::ShaderSource::Wgsl(cull_shader_with(config).into()),
    });
    let make_compute = |label, layout: &wgpu::PipelineLayout, entry| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            module: &cull_module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let cull_phase1_pipeline = make_compute(
        "Terrain meshlet GPU cull phase 1",
        &cull_pipe_layout,
        "cs_cull_meshlets_phase1",
    );
    let finalize_pipeline = make_compute(
        "Terrain meshlet finalize",
        &finalize_pipe_layout,
        "cs_finalize_meshlets",
    );
    let scan_cutout_blocks_pipeline = make_compute(
        "Terrain meshlet cutout scan blocks",
        &state_only_pipe_layout,
        "cs_scan_cutout_blocks",
    );
    let scan_cutout_block_sums_pipeline = make_compute(
        "Terrain meshlet cutout scan block sums",
        &state_only_pipe_layout,
        "cs_scan_cutout_block_sums",
    );
    let scatter_pipeline = make_compute(
        "Terrain meshlet scatter",
        &state_only_pipe_layout,
        "cs_scatter_slices",
    );
    let reset_phase2_pipeline = make_compute(
        "Terrain meshlet reset phase 2",
        &state_only_pipe_layout,
        "cs_reset_phase2",
    );
    let hiz_test_pipeline = hiz_read_layout
        .filter(|_| config.use_hiz)
        .map(|hiz_layout| {
            let hiz_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Terrain meshlet Hi-Z test layout"),
                bind_group_layouts: &[Some(&cull_layout), Some(&g1_layout), Some(hiz_layout)],
                ..Default::default()
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Terrain meshlet Hi-Z test"),
                layout: Some(&hiz_pipe_layout),
                module: &cull_module,
                entry_point: Some("cs_hiz_test_meshlets"),
                compilation_options: Default::default(),
                cache: None,
            })
        });

    Some(MeshSectionStore {
        config,
        table: MeshletTable::new(),
        gpu_pages: std::collections::BTreeMap::new(),
        draw_uniform_stride,
        max_mesh_wg_dim,
        max_mesh_wg_total,
        max_compute_wg_dim,
        bind_group_layout: bind_group_layout(device),
        cull_bind_group_layout: cull_layout,
        finalize_bind_group_layout: finalize_layout,
        cull_phase1_pipeline,
        finalize_pipeline,
        scan_cutout_blocks_pipeline,
        scan_cutout_block_sums_pipeline,
        scatter_pipeline,
        reset_phase2_pipeline,
        hiz_test_pipeline,
        frame_counter: 0,
        last_camera: None,
        scratch_pages: Vec::new(),
        active_pages: Vec::new(),
        scratch_dispatches: Vec::new(),
        scratch_seen_ones: Vec::new(),
    })
}
