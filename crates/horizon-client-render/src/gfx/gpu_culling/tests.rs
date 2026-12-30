use super::*;
use crate::gfx::test_gpu;
use crate::streaming::in_view_distance;
use glam::Vec4;
use std::collections::BTreeMap;

const CULLING_SHADER: &str = include_str!("../gpu_culling.wgsl");
const OCCLUSION_SHADER: &str = include_str!("../gpu_occlusion.wgsl");

/// xorshift64*.
struct Rng(u64);
impl Rng {
    fn bits(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.bits() >> 33) as u32 % n
    }
    fn range(&mut self, low: i32, high: i32) -> i32 {
        low + self.below((high - low + 1) as u32) as i32
    }
    fn unit(&mut self) -> f32 {
        (self.bits() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Where a section's solid quads are: key, arena page, first vertex, quads,
/// its box, and whether it fades (`FADING`).
type Placed = (SectionKey, u32, u64, u32, u32, bool);

/// `gpu_culling.wgsl`'s `near`, on the CPU.
fn near(params: &Params, x: i32, z: i32) -> bool {
    let r = params.near;
    let gap = |d: i32| d.wrapping_abs().wrapping_sub(1).max(0);
    let gx = gap(x.wrapping_sub(params.cam_x));
    let gz = gap(z.wrapping_sub(params.cam_z));
    if gx >= r || gz >= r {
        return false;
    }
    gx.wrapping_mul(gx).wrapping_add(gz.wrapping_mul(gz)) < r.wrapping_mul(r)
}

/// `gpu_culling.wgsl`'s `in_frustum`, on the CPU and in its order: the box
/// `b` of the section in cell `c` of the tables.
fn in_frustum(params: &Params, words: &[u32], c: [u32; 3], b: u32) -> bool {
    if (b & UNBOUNDED) != 0 {
        return true;
    }
    let [nx, ny, nz, _] = params.cells;
    let n = nx + ny + nz;
    let term = |at: u32| words[at as usize] as i32;
    (0..6u32).all(|j| {
        let s = params.signs >> (3 * j);
        // The box's code at the corner the plane looks at, along `axis`.
        let code = |axis: u32| {
            let high = ((s >> axis) & 1) != 0;
            (b >> (5 * axis + if high { 15 } else { 0 })) & 31
        };
        let w = params.w[j as usize / 4][j as usize % 4];
        let (origin_terms, code_terms) = (n + j * n, 7 * n + 96 * j);
        let sum = w
            .wrapping_add(term(origin_terms + c[0]))
            .wrapping_add(term(origin_terms + nx + c[1]))
            .wrapping_add(term(origin_terms + nx + ny + c[2]))
            .wrapping_add(term(code_terms + code(0)))
            .wrapping_add(term(code_terms + 32 + code(1)))
            .wrapping_add(term(code_terms + 64 + code(2)));
        sum >= 0
    })
}

/// `gpu_culling.wgsl`'s `cull` on the CPU, the reference the pass is held
/// to, but for cave culling's graph (its `reached` is `Reach::contains`):
/// whether it draws `record` with the parameters and tables `tables` makes
/// (and the pages `prepare` gives them).
fn keeps(params: &Params, words: &[u32], record: &Record) -> bool {
    let (key, a) = (record.key, record.a);
    if key[3] < 0 || a[1] == 0 || (a[3] & FADING) != 0 || !near(params, key[0], key[2]) {
        return false;
    }
    let c: [u32; 3] = std::array::from_fn(|i| key[i].wrapping_sub(params.first[i]) as u32);
    (key[3] as u32) < params.pages
        && (0..3).all(|i| c[i] < params.cells[i])
        && in_frustum(params, words, c, a[2])
}

/// A frame of the overworld's 24 sections, cave culling off, every solid
/// quad drawn.
fn inputs(camera: DVec3, radius: i32, frustum: &Frustum) -> FrameInputs<'_> {
    FrameInputs::new(camera, crate::chunk::MIN_Y, 24, radius, frustum)
}

/// The frustum `draw_frame` culls with for the view and projection `m`, and
/// the eye it leaves out the faces turned away from (`projection_center`).
fn through(m: Mat4) -> (Frustum, Vec3) {
    let eye = super::super::view::projection_center(m).expect("a perspective");
    let planes = super::super::frustum(m);
    (Frustum::new(planes), eye)
}

/// A view as `draw_frame` builds one, looking `yaw` and `pitch` out to
/// `far`: a field of view and aspect at random, and a little view bobbing,
/// which moves the eye off the camera.
fn looking(rng: &mut Rng, yaw: f32, pitch: f32, far: f32) -> (Frustum, Vec3) {
    let fov = 30.0 + rng.unit() * 80.0;
    let aspect = 1.0 + rng.unit() * 1.4;
    let bob = Vec3::new(rng.unit() - 0.5, rng.unit() - 0.5, 0.0) * 0.2;
    let lens = super::super::world_projection(fov, aspect, far) * Mat4::from_translation(bob);
    through(lens * crate::camera::view_matrix(yaw, pitch))
}

/// `looking` anywhere, straight up and down among them, out to 64 to 8,192.
fn view(rng: &mut Rng) -> (Frustum, Vec3) {
    let yaw = rng.unit() * 360.0;
    let pitch = match rng.below(8) {
        0 => 90.0,
        1 => -90.0,
        _ => rng.unit() * 180.0 - 90.0,
    };
    let far = 64.0 + rng.unit() * 8128.0;
    looking(rng, yaw, pitch, far)
}

/// Bounds as `SectionMesh::compute_bounds` makes them, the quads' corners
/// padded by `BOUNDS_PAD`, of every kind along each axis: inside the cell,
/// overhanging it, a rotated model's reach, wholly outside it, flat; none
/// (the cell); and now and then past what a box holds.
fn bounds(rng: &mut Rng) -> Option<[Vec3; 2]> {
    if rng.below(10) == 0 {
        return None;
    }
    let pad = crate::mesher::SectionMesh::BOUNDS_PAD;
    let sixteenths = |rng: &mut Rng| rng.below(257) as f32 / 16.0;
    let (mut min, mut max) = (Vec3::ZERO, Vec3::ZERO);
    for axis in 0..3 {
        let (low, high) = match rng.below(12) {
            0 => (-1.0, 17.0),
            1 => (-5.5, 21.5),
            2 => (18.5, 19.5),
            3 => (-4.5, -3.5),
            4 => (0.0, 0.0),
            5 if rng.below(4) == 0 => (-9.0, 4.0),
            _ => {
                let (a, b) = (sixteenths(rng), sixteenths(rng));
                (a.min(b), a.max(b))
            }
        };
        (min[axis], max[axis]) = (low - pad, high + pad);
    }
    Some([min, max])
}

/// Where each part of a mesh sorted for one pass ends, `quads` in all: at
/// random places, about a third of the parts empty.
fn part_ends(rng: &mut Rng, quads: u32) -> [u32; 14] {
    let mut cuts: Vec<u32> = (0..13).map(|_| rng.below(quads + 1)).collect();
    cuts.sort_unstable();
    let (mut ends, mut end) = ([quads; 14], 0);
    for (part, cut) in ends.iter_mut().zip(cuts) {
        if rng.below(3) > 0 {
            end = cut;
        }
        *part = end;
    }
    ends
}

/// A mesh sorted for one pass with `quads` solid quads (`part_ends`), each
/// bucket's plane on the 1/16 grid, in its section or up to a block out.
fn sides_of(rng: &mut Rng, quads: u32) -> Sides {
    let ends = part_ends(rng, quads);
    let planes = std::array::from_fn(|_| rng.range(-16, 272) as f32 / 16.0);
    Sides::from_parts(ends, false, rng.below(4) > 0, planes)
}

/// A section's solid quads sorted by side as the meshing workers sort them
/// (`SectionMesh::sort_solid`): faces on random planes of the 1/16 grid
/// facing either way, opaque or cutout, now and then sloped or a bowtie (the
/// other bucket); sometimes none.
fn sorted_sides(rng: &mut Rng) -> Sides {
    use crate::mesher::{OPAQUE_LAYER, SectionMesh, TerrainVertex};
    let mut mesh = SectionMesh::default();
    for _ in 0..rng.below(24) {
        let axis = rng.below(3) as usize;
        let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
        let plane = rng.below(257) as f32 / 16.0;
        let (a, b) = (rng.below(16) as f32, rng.below(16) as f32);
        let mut corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(du, dw)| {
            let mut corner = [plane; 3];
            (corner[u], corner[w]) = (a + du, b + dw);
            corner
        });
        match rng.below(8) {
            0 => corners[2][axis] += 0.5,
            // Its two triangles wind opposite ways.
            1 => corners.swap(1, 2),
            _ => {}
        }
        if rng.below(2) == 0 {
            corners.reverse();
        }
        let layer = if rng.below(2) == 0 { OPAQUE_LAYER } else { 0 };
        let vertices = corners.map(|pos| TerrainVertex::new(pos, [0.0; 2], layer, 0, 0));
        mesh.solid.extend(vertices);
    }
    mesh.sort_solid();
    mesh.sides
}

/// `gpu_culling.wgsl`'s run loop in `cull`, on the CPU and in its order: the
/// runs (first quad, quads) of `record`'s solid quads that can face an eye
/// whose keys less its origin are `eye`; without an eye, all of them.
fn shader_runs(record: &Record, eye: Option<[u32; 3]>) -> Vec<(u32, u32)> {
    let Some(eye) = eye else {
        return vec![(0, record.a[1])];
    };
    let seen = |b: usize| {
        if b == 2 {
            return true;
        }
        let t = record.keys[b - usize::from(b > 2)];
        match b {
            0 => eye[0] > t,
            1 => eye[2] > t,
            3 => eye[1] > t,
            4 => eye[2] < t,
            5 => eye[0] < t,
            _ => eye[1] < t,
        }
    };
    let (mut runs, mut start, mut first, mut open) = (Vec::new(), 0, 0, false);
    for b in 0..7 {
        let end = if b == 6 { record.a[1] } else { record.ends[b] };
        if end == start {
            continue;
        }
        let shown = seen(b);
        if shown && !open {
            (open, first) = (true, start);
        } else if !shown && open {
            runs.push((first, start - first));
            open = false;
        }
        start = end;
    }
    if open {
        runs.push((first, start - first));
    }
    runs
}

fn check_compute_entry(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    entry: &str,
    options: &naga::back::hlsl::Options,
) {
    let stage = naga::ShaderStage::Compute;
    let mut hlsl = String::new();
    naga::back::hlsl::Writer::new(
        &mut hlsl,
        options,
        &naga::back::hlsl::PipelineOptions {
            entry_point: Some((stage, entry.to_owned())),
            multisampled: false,
        },
    )
    .write(module, info, None)
    .unwrap_or_else(|e| panic!("{entry} HLSL: {e}"));
    assert!(!hlsl.is_empty());

    let (msl, _) = naga::back::msl::write_string(
        module,
        info,
        &naga::back::msl::Options {
            fake_missing_bindings: true,
            ..Default::default()
        },
        &naga::back::msl::PipelineOptions {
            entry_point: Some((stage, entry.to_owned())),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{entry} MSL: {e}"));
    assert!(!msl.is_empty());
}

/// The pass's module and the compute Hi-Z occlusion module validate without
/// the early depth test (Metal, DirectX 12, Adreno), and the `Early` raster
/// fallback validates with it.
#[test]
fn the_shaders_validate() {
    let _gpu = test_gpu::lock();
    use naga::valid::Capabilities as C;
    let no_early = C::all() - C::EARLY_DEPTH_TEST;
    let pass = CULLING_SHADER;
    let hiz = [pass, OCCLUSION_SHADER].concat();
    let early = [pass, OCCLUSION_SHADER, EARLY_FS_BOX].concat();
    for (source, capabilities) in [(pass, no_early), (&hiz, no_early), (&early, C::all())] {
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
            .validate(&module)
            .unwrap();
    }
    let module = naga::front::wgsl::parse_str(&hiz).unwrap();
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), no_early)
        .validate(&module)
        .unwrap();
    for entry in ["prepare_boxes", "test_boxes"] {
        check_compute_entry(&module, &info, entry, &naga::back::hlsl::Options::default());
    }
}

/// `GpuCulling::new_hiz` + `Cull`'s Hi-Z pyramid occludes a section behind a
/// reversed-Z wall while keeping sections in front of the wall or over sky.
#[test]
fn hiz_occlusion_culls_hidden_section_and_keeps_visible_sections() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    if !test_gpu::supports_depth_load(&adapter) {
        test_gpu::skip_or_fail("adapter lacks depth textureLoad");
        return;
    }
    let Some((device, queue)) = test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::SUBGROUP,
            ..Default::default()
        },
    ) else {
        return;
    };
    if !super::super::cull::compute_hiz_supported(&adapter, &device)
        || device.limits().max_storage_buffers_per_shader_stage < 8
    {
        test_gpu::skip_or_fail("lacks compute Hi-Z or 8 compute storage buffers");
        return;
    }
    let mut cull = super::super::cull::Cull::try_new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        super::super::cull::DepthTest::Compute,
    )
    .unwrap_or_else(|e| panic!("Cull::new(Compute) failed on qualifying adapter: {e}"));
    let hiz_layout = cull
        .hiz_read_layout()
        .expect("Compute cull must expose hiz_read_layout");
    let mut gpu = permuted_scan(&device, Some(OcclusionTest::Hiz(hiz_layout)))
        .expect("GpuCulling::new_hiz must succeed on qualifying adapter");
    assert!(gpu.uses_hiz());

    // Populate a 64x36 reversed-Z depth buffer: clear to 0.0 (sky) and write a
    // solid occluder wall at depth 0.001 over the right half (ndc.x in [0, 1]).
    const WALL_WGSL: &str = "
@vertex fn vs(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
    let x = select(0.0, 1.0, v == 1u || v == 2u || v == 5u);
    let y = select(-1.0, 1.0, v == 2u || v == 4u || v == 5u);
    return vec4<f32>(x, y, 0.001, 1.0);
}
";
    let wall_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gpu hiz test wall"),
        source: wgpu::ShaderSource::Wgsl(WALL_WGSL.into()),
    });
    let wall_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gpu hiz test wall"),
        ..Default::default()
    });
    let wall_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("gpu hiz test wall"),
        layout: Some(&wall_pl),
        vertex: wgpu::VertexState {
            module: &wall_mod,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: None,
        multiview_mask: None,
        cache: None,
    });
    let depth = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("gpu hiz test depth"),
            size: wgpu::Extent3d {
                width: 64,
                height: 36,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());

    let proj = Mat4::perspective_rh(70f32.to_radians(), 64.0 / 36.0, 256.0, 0.05);
    let (frustum, _) = through(proj);
    let section_box = rounded_box(None);
    // Three sections all in frustum and neither near nor big:
    // - (2, 0, -5): right half behind wall (max_z ~ 0.00060 < 0.001) -> occluded
    // - (1, 0, -3): right half in front of wall (max_z ~ 0.00142 > 0.001) -> visible
    // - (-2, 0, -3): left half over sky (0.0) -> visible
    let occluded_id = gpu
        .records
        .insert(Record::new((2, 0, -5), 0, 0, 16, section_box));
    let front_id = gpu
        .records
        .insert(Record::new((1, 0, -3), 0, 256, 16, section_box));
    // Put both visible draws on page 0 in band 0, across the 64-ID
    // block boundary so scan2 must preserve their order.
    for _ in 2..64 {
        gpu.records
            .insert(Record::new((0, 0, 5), 0, 0, 16, section_box));
    }
    let sky_id = gpu
        .records
        .insert(Record::new((-2, 0, -3), 0, 512, 16, section_box));
    gpu.records.remove_all(2..64);

    let mut uploads = Uploads::new(&device);
    let queue_wrap = Queue::new(queue, false);
    cull.bind_depth(&device, &depth);
    let mut encoder = device.create_command_encoder(&Default::default());
    let input = FrameInputs::new(DVec3::new(0.0, 8.0, 0.0), 0, 16, 8, &frustum)
        .with_view_proj(proj)
        .with_occlude(true);
    let prepared = gpu.prepare(
        &device,
        &queue_wrap,
        &mut uploads,
        &mut encoder,
        &input,
        None,
    );
    assert_eq!(prepared, Prepared::Gpu);
    assert!(gpu.occluding());
    gpu.dispatch(&mut encoder, None);
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gpu hiz wall"),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&wall_pipe);
        pass.draw(0..6, 0..1);
    }
    cull.build_hiz(&mut encoder, None);
    let hiz_group = cull.hiz_read_group().expect("hiz read group");
    gpu.test_hiz(&mut encoder, hiz_group, None);
    gpu.compact(&mut encoder, None);
    uploads.finish(&encoder);
    queue_wrap.submit([encoder.finish()]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

    let pages = u64::from(gpu.pass_pages);
    let counts = read(
        &device,
        &queue_wrap,
        &gpu.counts.buffer,
        (STATS + 2 * pages) * 4,
    );
    let tested = counts[BOX as usize + 1];
    let hidden = counts[HIDDEN];
    let drawn2 = counts[10];
    assert_eq!(tested, 3, "all 3 sections queued for Hi-Z test: {counts:?}");
    assert_eq!(
        hidden, 1,
        "exactly 1 section occluded behind wall: {counts:?}"
    );
    assert_eq!(
        drawn2, 2,
        "2 visible sections emitted to phase 2: {counts:?}"
    );
    // Inspect the emitted phase-2 indirect draws so an inverted horizontal UV
    // (which would hide sky and keep occluded while preserving counts) fails.
    let total_slots = gpu
        .pages
        .iter()
        .map(|&(_, first, size)| u64::from(first) + u64::from(size))
        .max()
        .unwrap_or(0);
    assert!(total_slots > 0, "phase 2 must have active page draw slots");
    let draws = read(&device, &queue_wrap, &gpu.draws.buffer, total_slots * 20);
    let mut emitted = Vec::new();
    for &(page, first, size) in &gpu.pages {
        let count = counts[(STATS + pages + u64::from(page)) as usize];
        assert!(
            count <= size,
            "page {page}: phase-2 draw count {count} exceeds region {size}"
        );
        let slice = &draws[first as usize * 5..][..count as usize * 5];
        let (entries, rem) = slice.as_chunks::<5>();
        assert!(rem.is_empty());
        for d in entries {
            assert_eq!([d[0], d[1], d[2]], [16 * 6, 1, 0], "phase-2 draw: {d:?}");
            emitted.push((d[4], d[3]));
        }
    }
    let expected = [(front_id, 256), (sky_id, 512)];
    assert_eq!(
        emitted.as_slice(),
        expected.as_slice(),
        "phase 2 must draw front ({front_id}) and sky ({sky_id}) only, not occluded ({occluded_id})"
    );
}

/// Ids, page counts, flags and changes against a plain list of what each id
/// holds: the lowest free id comes back, flagged only if inserted so, free
/// ids at the end leave, counts follow moves (to pages past the last too), a
/// move keeps the box and the flag, a free is a change, a flag set changes
/// its record only when it differs, the flagged ones are counted through
/// inserts, flags, removals and clears, and more changes than updates take
/// mark the whole table.
#[test]
fn records_keep_ids_page_counts_and_moves() {
    let _gpu = test_gpu::lock();
    let mut records = Records::default();
    let a = records.insert(Record::new((0, 0, 0), 0, 0, 1, 7));
    let b = records.insert(Record::new((1, 0, 0), 0, 256, 2, 9));
    records.relocate(b, 5, 512);
    assert_eq!(records.page_sections(), [1, 0, 0, 0, 0, 1]);
    assert_eq!(records.at(b), Some(&Record::new((1, 0, 0), 5, 512, 2, 9)));
    records.remove(a);
    assert_eq!((records.ids(), records.live(), records.at(a)), (2, 1, None));
    assert_eq!(records.insert(Record::new((2, 0, 0), 1, 0, 3, 11)), a);
    records.remove(b);
    assert_eq!(
        (records.ids(), records.page_sections()),
        (1, &[0, 1, 0, 0, 0, 0][..])
    );

    // The free ids by their bits, which must be exactly the free records below the
    // table's end, none of them below `first_free`.
    let free_ids = |r: &Records| -> Vec<usize> {
        let set = |id: usize| {
            r.free
                .get(id / 64)
                .is_some_and(|&w| (w >> (id % 64)) & 1 == 1)
        };
        let span = r.records.len().max(r.free.len() * 64);
        let free = |id: usize| r.records.get(id).is_some_and(|x| x.page().is_none());
        assert!((0..span).all(|id| set(id) == free(id)), "free bits");
        assert!(
            r.free[..r.first_free.min(r.free.len())]
                .iter()
                .all(|&w| w == 0)
        );
        (0..span).filter(|&id| set(id)).collect()
    };
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // What each id holds; `None`: a free id.
    let mut model: Vec<Option<Placed>> = vec![Some(((2, 0, 0), 1, 0, 3, 11, false))];
    for step in 0..4_000 {
        let live: Vec<u32> = (0..model.len() as u32)
            .filter(|&id| model[id as usize].is_some())
            .collect();
        let (page, start) = (
            rng.below(4 + step / 500),
            u64::from(rng.below(1 << 20)) * 256,
        );
        let dirty = records.dirty.len();
        match rng.below(6) {
            op if op < 2 || live.is_empty() => {
                let key = (rng.range(-9, 9), rng.range(0, 23), rng.range(-9, 9));
                let (quads, boxed) = (1 + rng.below(500), rng.below(1 << 30));
                let fading = rng.below(4) == 0;
                let lowest = model
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(model.len());
                let record = Record::new(key, page, start, quads, boxed).fading(fading);
                assert_eq!(records.insert(record) as usize, lowest);
                if lowest == model.len() {
                    model.push(None);
                }
                model[lowest] = Some((key, page, start, quads, boxed, fading));
            }
            op => {
                let id = live[rng.below(live.len() as u32) as usize];
                let held = model[id as usize].as_mut().expect("a live id");
                if op < 4 {
                    records.relocate(id, page, start);
                    (held.1, held.2) = (page, start);
                } else if op == 4 {
                    let on = rng.below(2) == 0;
                    records.set_fading(id, on);
                    let changed = usize::from(held.5 != on);
                    assert_eq!(records.dirty.len(), dirty + changed, "step {step}");
                    held.5 = on;
                } else {
                    records.remove(id);
                    // Marked: the GPU must have it free before the pass culls.
                    assert_eq!(records.dirty.last(), Some(&id), "step {step}");
                    model[id as usize] = None;
                    while model.last() == Some(&None) {
                        model.pop();
                    }
                }
            }
        }
        assert_eq!(records.ids() as usize, model.len(), "step {step}");
        assert_eq!(records.live(), model.iter().flatten().count());
        let flagged = model.iter().flatten().filter(|held| held.5).count();
        assert_eq!(records.fading() as usize, flagged, "step {step}");
        let mut pages = vec![0; records.page_sections().len()];
        for (id, held) in model.iter().enumerate() {
            let record = held.map(|(key, page, start, quads, boxed, fading)| {
                pages[page as usize] += 1;
                Record::new(key, page, start, quads, boxed).fading(fading)
            });
            assert_eq!(
                records.at(id as u32),
                record.as_ref(),
                "step {step}, id {id}"
            );
        }
        assert_eq!(records.page_sections(), pages, "step {step}");
        free_ids(&records);
    }

    // A few, then many at once, as a teleport drops them (onto free ids, past one
    // at the table's new end): the table removing each leaves.
    let (mut each, mut all) = (Records::default(), Records::default());
    for n in 0..1_000 {
        let (key, page, start) = ((n % 31, n % 24, n / 31), n as u32 % 3, n as u64 * 256);
        let record = Record::new(key, page, start, 1, 0).fading(n % 7 == 0);
        assert_eq!(each.insert(record), all.insert(record));
    }
    let gone: Vec<u32> = (0..1_000).filter(|id| id % 3 != 1 || *id >= 900).collect();
    let counts = |r: &Records| (r.ids(), r.live(), r.fading());
    for ids in [&[1u32, 4, 898][..], &gone[..]] {
        for &id in ids {
            each.remove(id);
        }
        all.remove_all(ids.iter().copied());
        assert_eq!(counts(&all), counts(&each));
        assert_eq!(all.page_sections(), each.page_sections());
        assert_eq!(free_ids(&all), free_ids(&each));
        assert_eq!(all.dirty, each.dirty);
        assert!((0..each.ids()).all(|id| all.at(id) == each.at(id)));
    }
    // The lowest free id comes back first, then the next (0 left with `gone`, 1 before).
    assert_eq!((all.take_free(), all.take_free()), (Some(0), Some(1)));
    assert_eq!(all.ids(), 896);
    // All of them: an empty table.
    let live: Vec<u32> = (0..all.ids()).filter(|&id| all.at(id).is_some()).collect();
    all.remove_all(live);
    assert_eq!((all.ids(), all.live(), all.free.len()), (0, 0, 0));
    assert!(all.page_sections().iter().all(|&n| n == 0));

    assert!(records.fading() > 0);
    records.clear();
    assert_eq!((records.ids(), records.live(), records.fading()), (0, 0, 0));
    assert!(records.page_sections().is_empty() && records.dirty.is_empty());
    for x in 0..DIRTY_LIMIT as i32 {
        records.insert(Record::new((x, 0, 0), 0, 0, 1, 0));
    }
    assert!(!records.all_dirty && records.dirty.len() == DIRTY_LIMIT);
    records.relocate(0, 1, 256);
    assert!(records.all_dirty && records.dirty.is_empty());
    records.clear();
    assert!(!records.all_dirty);
    assert_eq!(records.insert(Record::new((0, 0, 0), 0, 0, 1, 0)), 0);
}

/// A box holds the bounds it is made from, rounded out to whole blocks, and
/// reaches its cell along every axis; bounds past what it holds, or not
/// finite, are `UNBOUNDED`; no bounds are the cell.
#[test]
fn boxes_round_outward_and_meet_their_cell() {
    let _gpu = test_gpu::lock();
    // Each axis's low and high ends.
    let ends = |packed: u32| -> [[i32; 2]; 3] {
        std::array::from_fn(|axis| {
            let code = |shift: usize| ((packed >> (shift + 5 * axis)) & 31) as i32;
            [code(0) - CODE_OFFSET, code(15) - CODE_OFFSET]
        })
    };
    assert_eq!(ends(rounded_box(None)), [[0, 16]; 3]);
    for (low, high, rounded) in [
        (-1.5, 17.5, Some([-2, 18])),
        (-6.0, 22.0, Some([-6, 22])),
        (18.0, 20.0, Some([16, 20])),
        (-5.0, -3.0, Some([-5, 0])),
        (-0.5, 0.5, Some([-1, 1])),
        (-8.0, 23.0, Some([-8, 23])),
        (-8.5, 4.0, None),
        (3.0, 23.25, None),
        (f32::NAN, 4.0, None),
        (0.0, f32::INFINITY, None),
        (f32::NEG_INFINITY, 0.0, None),
    ] {
        for axis in 0..3 {
            let mut bounds = [Vec3::new(1.0, 2.0, 3.0), Vec3::new(14.0, 15.0, 16.0)];
            (bounds[0][axis], bounds[1][axis]) = (low, high);
            let packed = rounded_box(Some(bounds));
            match rounded {
                Some(rounded) => assert_eq!(ends(packed)[axis], rounded, "{low}..{high}"),
                None => assert_eq!(packed, UNBOUNDED, "{low}..{high}"),
            }
        }
    }
}

/// `Params`, `Section` and `Update` as the shader lays them out, and the
/// constants both sides use.
#[test]
fn params_and_records_match_the_shader() {
    let _gpu = test_gpu::lock();
    let module = naga::front::wgsl::parse_str(CULLING_SHADER).unwrap();
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).unwrap();
    // A struct's size and its members' offsets.
    let layout = |name: &str| {
        let (handle, ty) = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name}"));
        let naga::TypeInner::Struct { members, .. } = &ty.inner else {
            panic!("{name} is a struct");
        };
        let members = members
            .iter()
            .map(|m| (m.name.clone().unwrap(), m.offset as usize));
        (layouter[handle].size as usize, members.collect::<Vec<_>>())
    };
    use std::mem::{offset_of, size_of};
    let (size, members) = layout("Params");
    assert_eq!(size, size_of::<Params>());
    for (name, offset) in [
        ("ids", offset_of!(Params, ids)),
        ("updates", offset_of!(Params, updates)),
        ("pages", offset_of!(Params, pages)),
        ("regions", offset_of!(Params, regions)),
        ("signs", offset_of!(Params, signs)),
        ("near", offset_of!(Params, near)),
        ("cam_x", offset_of!(Params, cam_x)),
        ("cam_z", offset_of!(Params, cam_z)),
        ("first", offset_of!(Params, first)),
        ("cells", offset_of!(Params, cells)),
        ("w", offset_of!(Params, w)),
        ("reach", offset_of!(Params, reach)),
        ("reach_height", offset_of!(Params, reach_height)),
        ("reach_sections", offset_of!(Params, reach_sections)),
        ("flags", offset_of!(Params, flags)),
        ("eyes", offset_of!(Params, eyes)),
        ("occl", offset_of!(Params, occl)),
        ("view_proj", offset_of!(Params, view_proj)),
    ] {
        assert!(members.contains(&(name.into(), offset)), "Params.{name}");
    }
    let named = |pairs: &[(&str, usize)]| {
        let pairs = pairs.iter().map(|&(n, o)| (n.to_owned(), o));
        pairs.collect::<Vec<_>>()
    };
    let key = [
        ("key", offset_of!(Record, key)),
        ("a", offset_of!(Record, a)),
        ("ends", offset_of!(Record, ends)),
        ("keys", offset_of!(Record, keys)),
    ];
    assert_eq!(layout("Section"), (size_of::<Record>(), named(&key)));
    let id = [
        ("id", offset_of!(Update, id)),
        ("section", offset_of!(Update, record)),
    ];
    assert_eq!(layout("Update"), (size_of::<Update>(), named(&id)));
    assert_eq!((size_of::<Record>(), size_of::<Update>()), (80, 96));
    assert_eq!(size_of::<Params>(), 208);
    let constant = |name: &str| {
        let (_, c) = module
            .constants
            .iter()
            .find(|(_, c)| c.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name}"));
        match module.global_expressions[c.init] {
            naga::Expression::Literal(naga::Literal::U32(value)) => u64::from(value),
            ref e => panic!("{name}: {e:?}"),
        }
    };
    // A whole section's instance w: `section_instance`'s bare UV step.
    let step = super::super::section_instance([0.0; 3], 0, 1.0)[3];
    assert_eq!(step, 1.0 / crate::mesher::UV_STEPS);
    for (name, value) in [
        ("STEP_BITS", u64::from(step.to_bits())),
        ("ROW", u64::from(ROW)),
        ("BLOCK", u64::from(WORKGROUP)),
        ("BANDS", BANDS),
        ("STATS", STATS),
        ("UNBOUNDED", u64::from(UNBOUNDED)),
        ("REACH", u64::from(REACH)),
        ("SKY", u64::from(SKY)),
        ("FADING", u64::from(FADING)),
        ("EYE", u64::from(EYE)),
        ("RUN_WORDS", RUN_WORDS),
    ] {
        assert_eq!(constant(name), value, "{name}");
    }
    // A section's draws and flags fit below its distance band, and its
    // band fits below its page in its first `runs` word.
    let band_shift = constant("BAND_SHIFT");
    let page_shift = constant("PAGE_SHIFT");
    assert!(u64::from(RUNS) < 1 << band_shift);
    assert!(BANDS <= 1 << (page_shift - band_shift));
}

/// The shader's `near` is `in_view_distance`, on every column out to 140
/// from the camera's at every render distance to 130.
#[test]
fn the_shaders_near_is_in_view_distance() {
    let _gpu = test_gpu::lock();
    let (cam_x, cam_z) = (-37, 1_234_567);
    for r in 0..=130 {
        let params = Params {
            near: r,
            cam_x,
            cam_z,
            ..Default::default()
        };
        for dx in -140..=140 {
            for dz in -140..=140 {
                let (x, z) = (cam_x + dx, cam_z + dz);
                assert_eq!(
                    near(&params, x, z),
                    in_view_distance((cam_x, cam_z), r, x, z),
                    "distance {r}, ({dx}, {dz})"
                );
            }
        }
    }
}

/// Keys order as their floats do, -0 as 0: both zeros, the smallest and
/// largest subnormals, the smallest normal, a sixteenth, a section, millions,
/// the largest float and the infinities, of either sign, and 100,000 random
/// floats, sorted, each against the next, which covers every pair. No
/// float's key passes a NaN threshold's, either way.
#[test]
fn order_keys_compare_as_their_floats() {
    let _gpu = test_gpu::lock();
    let mut floats = Vec::new();
    for x in [
        0.0,
        f32::from_bits(1),
        f32::from_bits(0x007F_FFFF),
        f32::MIN_POSITIVE,
        1.0 / 16.0,
        16.0,
        3.0e7,
        f32::MAX,
        f32::INFINITY,
    ] {
        floats.extend([x, -x]);
    }
    let special = floats.len();
    let mut rng = Rng(0x6A09_E667_F3BC_C908);
    while floats.len() < special + 100_000 {
        let x = f32::from_bits(rng.bits() as u32);
        if !x.is_nan() {
            floats.push(x);
        }
    }
    floats.sort_by(f32::total_cmp);
    for pair in floats.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let keys = order_key(a).cmp(&order_key(b));
        assert_eq!(Some(keys), a.partial_cmp(&b), "{a:e}, {b:e}");
    }
    for &x in &floats {
        assert!(order_key(x) < threshold_key(f32::NAN, true), "{x:e}");
        assert!(order_key(x) > threshold_key(f32::NAN, false), "{x:e}");
    }
}

/// The shader's runs for a record (`shader_runs`, from `Record::facing` and
/// the eye's keys) are the CPU frame's (`facing_runs`, every part): for
/// meshes as the workers sort them, for parts of every size with planes
/// around the section, with planes the sort never makes (±∞, NaN) and
/// sixteenths whose threshold is 0, and for one not sorted; from eyes in and
/// around the section, some millions of blocks away, and on each threshold,
/// a float either side of it, both zeros and the smallest subnormals. They
/// number at most `RUNS`, in order and apart. A mesh sorted for two passes,
/// which GPU culling never meets, is drawn whole.
#[test]
fn the_shaders_runs_are_facing_runs() {
    let _gpu = test_gpu::lock();
    let mut rng = Rng(0xBB67_AE85_84CA_A73B);
    let mut meshes: Vec<Sides> = (0..2_000).map(|_| sorted_sides(&mut rng)).collect();
    let special = [
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0 / 16.0,
        -1.0 / 16.0,
        0.0,
        f32::NAN,
    ];
    for n in 0..1_500 {
        let quads = 1 + rng.below(40);
        meshes.push(if n < 1_000 {
            sides_of(&mut rng, quads)
        } else {
            let ends = part_ends(&mut rng, quads);
            let planes = std::array::from_fn(|_| special[rng.below(6) as usize]);
            Sides::from_parts(ends, false, true, planes)
        });
    }
    meshes.push(Sides::unsorted(9));
    let ends = part_ends(&mut rng, 30);
    meshes.push(Sides::from_parts(ends, true, true, [8.0; 7]));
    // The axis each bucket faces along (`BUCKETS`; the other bucket's unused).
    let axes = [0, 2, 0, 1, 2, 0, 1];
    let tiny = f32::from_bits(1);
    let (mut compared, mut several) = (0, 0);
    for sides in &meshes {
        let quads = sides.quads();
        if quads == 0 {
            // No record (`SectionGpu::gpu_recorded`).
            continue;
        }
        let record = Record::new((0, 0, 0), 0, 0, quads, 0).facing(sides);
        let Some((_, t)) = sides.thresholds() else {
            let eye = [order_key(0.0); 3];
            assert_eq!(shader_runs(&record, Some(eye)), [(0, quads)], "{sides:?}");
            continue;
        };
        let around = |rng: &mut Rng| [0, 1, 2].map(|_| rng.range(-4, 19) as f32 + rng.unit());
        let mut eyes = Vec::new();
        for b in [0, 1, 3, 4, 5, 6] {
            for x in [
                t[b],
                t[b].next_up(),
                t[b].next_down(),
                0.0,
                -0.0,
                tiny,
                -tiny,
            ] {
                if !x.is_nan() {
                    let mut eye = around(&mut rng);
                    eye[axes[b]] = x;
                    eyes.push((eye, [0.0; 3]));
                }
            }
        }
        for _ in 0..12 {
            let far = |rng: &mut Rng| match rng.below(8) {
                0 => rng.range(-30_000_000, 30_000_000) as f32,
                _ => rng.range(-3, 2) as f32 * 16.0,
            };
            let origin = [0, 1, 2].map(|_| far(&mut rng));
            let eye = [0, 1, 2].map(|_| rng.range(-40, 39) as f32 + rng.unit());
            eyes.push((eye, origin));
        }
        for (eye, origin) in eyes {
            let keys = [0, 1, 2].map(|a| order_key(eye[a] - origin[a]));
            let gpu = shader_runs(&record, Some(keys));
            let mut cpu = Vec::new();
            let eye = Some(Vec3::from(eye));
            super::super::facing_runs(sides, eye, origin, |first, count| {
                cpu.push((first, count));
            });
            assert_eq!(gpu, cpu, "{sides:?} from {eye:?} at {origin:?}");
            assert!(gpu.len() <= RUNS as usize, "{gpu:?}");
            assert!(gpu.windows(2).all(|w| w[0].0 + w[0].1 < w[1].0), "{gpu:?}");
            compared += 1;
            several += usize::from(gpu.len() >= 3);
        }
        let mut every = Vec::new();
        super::super::facing_runs(sides, None, [0.0; 3], |first, count| {
            every.push((first, count));
        });
        assert_eq!(shader_runs(&record, None), every, "{sides:?}");
    }
    assert!(
        several > 100,
        "{several} of {compared} in three runs or more"
    );
}

/// However its buckets hold quads and face the eye, a section has at most
/// `RUNS` runs, the draws `runs` and the regions have room for: two runs
/// are apart by a bucket left out. Some have that many, and the runs hold
/// exactly the quads of the buckets seen.
#[test]
fn a_section_has_at_most_four_runs() {
    let _gpu = test_gpu::lock();
    let eye = [order_key(0.0); 3];
    let mut most = 0;
    // Each bucket empty (0), seen (1) or left out (2); the other never left out.
    for pattern in 0..3u32.pow(7) {
        let state: [u32; 7] = std::array::from_fn(|b| pattern / 3u32.pow(b as u32) % 3);
        if state[2] == 2 {
            continue;
        }
        // A quad in each bucket that holds any.
        let ends: [u32; 7] =
            std::array::from_fn(|b| state[..=b].iter().filter(|&&s| s != 0).count() as u32);
        let mut record = Record::new((0, 0, 0), 0, 0, ends[6], 0);
        record.ends = std::array::from_fn(|b| ends[b]);
        // Below the eye's keys or past them, as the bucket faces.
        let key = |b: usize| {
            if (state[b] == 1) == (b < 4) {
                0
            } else {
                u32::MAX
            }
        };
        record.keys = [0, 1, 3, 4, 5, 6].map(key);
        let runs = shader_runs(&record, Some(eye));
        let seen = state.iter().filter(|&&s| s == 1).count() as u32;
        assert_eq!(runs.iter().map(|r| r.1).sum::<u32>(), seen, "{state:?}");
        assert!(runs.len() <= RUNS as usize, "{state:?}: {runs:?}");
        most = most.max(runs.len());
    }
    assert_eq!(most, RUNS as usize);
}

/// A frame whose planes' sums could leave i32 is the CPU's (`tables` gives
/// `None`): the camera 20 million blocks above or below the level, in any
/// view, or not finite; so is one whose eye is NaN along an axis, which no
/// key orders. Three million blocks out, they fit, and so does an eye at
/// infinity.
#[test]
fn planes_past_i32_take_the_cpu_path() {
    let _gpu = test_gpu::lock();
    let mut rng = Rng(0x0F1E_2D3C_4B5A_6978);
    let mut words = Vec::new();
    for _ in 0..500 {
        let (frustum, _) = view(&mut rng);
        let x = f64::from(rng.range(-30_000_000, 30_000_000)) + f64::from(rng.unit());
        let z = f64::from(rng.range(-30_000_000, 30_000_000)) + f64::from(rng.unit());
        let radius = rng.range(2, 128);
        for (y, fits) in [
            (2.0e7, false),
            (-2.0e7, false),
            (3.0e6, true),
            (-3.0e6, true),
            (64.5, true),
        ] {
            let input = inputs(DVec3::new(x, y, z), radius, &frustum);
            assert_eq!(tables(&input, &mut words).is_some(), fits, "y {y}");
        }
        for camera in [
            DVec3::new(f64::NAN, 64.0, z),
            DVec3::new(f64::INFINITY, 64.0, z),
            DVec3::new(x, f64::INFINITY, z),
        ] {
            let input = inputs(camera, radius, &frustum);
            assert!(tables(&input, &mut words).is_none(), "{camera}");
        }
        for (eye, fits) in [
            (Vec3::new(0.5, f32::NAN, -0.25), false),
            (Vec3::NEG_INFINITY, true),
        ] {
            let input = FrameInputs::new(
                DVec3::new(x, 64.5, z),
                crate::chunk::MIN_Y,
                24,
                radius,
                &frustum,
            )
            .with_eye(Some(eye));
            assert_eq!(tables(&input, &mut words).is_some(), fits, "eye {eye}");
        }
    }
}

/// The integer test keeps every section the walk keeps (`Resident::visible`,
/// a GPU frame's camera alone), whatever its bounds: inside its cell,
/// overhanging it, a rotated model's reach, wholly outside it along an axis,
/// flat, none, or past what a box holds; in columns tested section by section
/// and in short columns entirely inside the frustum; around cameras out to 30
/// million blocks and 100,000 above and below the level, in views of every
/// shape, most of them toward the sections, one with a plane that is not
/// finite. It rejects a real share of the sections within the distance. Its
/// eye keys for a section the walk keeps are the view's eye less the walk's
/// origin, the difference facing compares.
#[test]
fn the_integer_test_keeps_what_the_walk_keeps() {
    let _gpu = test_gpu::lock();
    let mut rng = Rng(0x5DEE_CE66_D1CE_4E5B);
    let mut words = Vec::new();
    let (mut listed, mut near_sections, mut rejected, mut inside) = (0, 0, 0, 0);
    for case in 0..48 {
        let radius = 2 + case % 11;
        // Short columns of three sections, at the camera's height, in a view
        // along them: many lie entirely inside the frustum.
        let ahead = case % 4 == 3;
        let aimed = matches!(case % 8, 0 | 1 | 4 | 5);
        let wide = |rng: &mut Rng| {
            let blocks = if case % 3 == 0 { 30_000_000 } else { 2_000 };
            f64::from(rng.range(-blocks, blocks)) + f64::from(rng.unit())
        };
        let height = match case % 8 {
            0 => 1.0e5,
            4 => -1.0e5,
            _ if ahead => 8.0,
            _ => f64::from(rng.range(-2_100, 2_100)),
        };
        let camera = DVec3::new(
            wide(&mut rng),
            height + f64::from(rng.unit()),
            wide(&mut rng),
        );
        let (cx, cz) = resident::camera_column(camera);
        let (mut frustum, eye) = if ahead {
            let (yaw, pitch) = (rng.unit() * 360.0, rng.unit() * 10.0 - 5.0);
            let lens = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
            through(lens * crate::camera::view_matrix(yaw, pitch))
        } else if aimed {
            // Toward the sections, give or take 10 degrees, and out past them.
            let middle = DVec3::new(f64::from(cx * 16 + 8), 128.0, f64::from(cz * 16 + 8));
            let to = middle - camera;
            let yaw = (-to.x).atan2(to.z).to_degrees() as f32;
            let pitch = (-to.y / to.length()).asin().to_degrees() as f32;
            let turn = |rng: &mut Rng| (rng.unit() - 0.5) * 20.0;
            let yaw = yaw + turn(&mut rng);
            let pitch = (pitch + turn(&mut rng)).clamp(-90.0, 90.0);
            looking(&mut rng, yaw, pitch, to.length() as f32 + 400.0)
        } else {
            view(&mut rng)
        };
        if case == 9 {
            // Not finite: it rejects nothing, as in `intersects`.
            let mut planes = frustum.planes();
            planes[3] = Vec4::NAN;
            frustum = Frustum::new(planes);
        }
        let rows = if ahead { 3..6 } else { 0..24 };
        // Each section's value is its record's box.
        let mut r = resident::Resident::default();
        let mut sections = Vec::new();
        for x in cx - radius - 2..=cx + radius + 2 {
            for z in cz - radius - 2..=cz + radius + 2 {
                let (mut low, mut high) = (i32::MAX, i32::MIN);
                for y in rows.clone() {
                    if rng.below(4) == 0 {
                        continue;
                    }
                    let b = bounds(&mut rng);
                    r.insert_with_bounds((x, y, z), rounded_box(b), b);
                    sections.push((x, y, z));
                    (low, high) = (low.min(y), high.max(y));
                }
                if low > high || !in_view_distance((cx, cz), radius, x, z) {
                    continue;
                }
                let min_y = crate::chunk::MIN_Y;
                let min = resident::origin((x, low, z), min_y, camera).as_vec3();
                let top = resident::origin((x, high, z), min_y, camera).as_vec3();
                inside += usize::from(frustum.contains(min, top + Vec3::splat(16.0)));
            }
        }
        let input =
            FrameInputs::new(camera, crate::chunk::MIN_Y, 24, radius, &frustum).with_eye(Some(eye));
        let mut params =
            tables(&input, &mut words).unwrap_or_else(|| panic!("case {case}: the planes fit"));
        params.pages = 1;
        assert_eq!(params.flags, EYE, "case {case}");
        let [nx, ny, nz, _] = params.cells.map(|n| n as usize);
        // Every term rounds up: at least the plane's component times its
        // origin or box end, which f64 holds exactly.
        let n = nx + ny + nz;
        let planes = frustum.planes().into_iter().enumerate();
        for (j, p) in planes.filter(|(_, p)| p.is_finite()) {
            for i in 0..n {
                let axis = usize::from(i >= nx) + usize::from(i >= nx + ny);
                let exact = SCALE * f64::from(p[axis]) * f64::from(f32::from_bits(words[i]));
                assert!(
                    f64::from(words[n + j * n + i] as i32) >= exact,
                    "case {case}, plane {j}"
                );
            }
            for k in 0..96 {
                let exact = SCALE * f64::from(p[k / 32]) * f64::from(k as i32 % 32 - CODE_OFFSET);
                assert!(
                    f64::from(words[7 * n + 96 * j + k] as i32) >= exact,
                    "case {case}, plane {j}"
                );
            }
        }
        let mut out = Vec::new();
        r.visible(camera, radius, &frustum, |_| true, |_, _| false, &mut out);
        for v in &out {
            let record = Record::new(v.key, 0, 0, 1, *r.get(v.slot));
            assert!(
                keeps(&params, &words, &record),
                "case {case}: {:?} in view",
                v.key
            );
            let c = [
                v.key.0 - params.first[0],
                v.key.1,
                v.key.2 - params.first[2],
            ];
            let c = c.map(|c| c as usize);
            let e = params.eyes as usize;
            let keys = [
                words[e + c[0]],
                words[e + nx + c[1]],
                words[e + nx + ny + c[2]],
            ];
            let rel = [0, 1, 2].map(|a| order_key(eye[a] - v.origin[a]));
            assert_eq!(keys, rel, "case {case}: {:?}'s eye", v.key);
        }
        listed += out.len();
        for &key in &sections {
            if in_view_distance((cx, cz), radius, key.0, key.2) {
                let record = Record::new(key, 0, 0, 1, *r.find(key).expect("resident"));
                near_sections += 1;
                rejected += usize::from(!keeps(&params, &words, &record));
            }
        }
    }
    assert!(listed > 5_000, "{listed} in view");
    assert!(
        rejected * 10 > near_sections && rejected < near_sections,
        "{rejected} of {near_sections} within the distance left out"
    );
    assert!(inside > 20, "{inside} columns entirely inside");
}

/// Where the walk's f32 test stops keeping a section, the integer test still
/// keeps it. A plane through a box's corner, or a column box's, and the
/// camera moved along its normal until `Frustum::intersects` (or `contains`)
/// flips, by bisection: at the last camera it keeps, the integer test keeps
/// the section (every section of the column), and the plane's exact value
/// there is below 0 by no more than the margin covers. 100,000 blocks above
/// the level and more, it is below by more than a 256th of a block
/// somewhere: the margin is needed.
#[test]
fn the_margin_covers_production_rounding() {
    let _gpu = test_gpu::lock();
    let mut rng = Rng(0x1405_7B7E_F767_814F);
    let min_y = crate::chunk::MIN_Y;
    let mut words = Vec::new();
    // The largest shortfall found at each height.
    let mut worst = [0.0f64; 4];
    for (h, lift) in [64.0, 1.0e4, 1.0e5, 1.0e6].into_iter().enumerate() {
        for trial in 0..400 {
            let base = DVec3::new(
                f64::from(rng.range(-3_000, 3_000)) + f64::from(rng.unit()),
                lift + f64::from(rng.unit()),
                f64::from(rng.range(-3_000, 3_000)) + f64::from(rng.unit()),
            );
            let (cx, cz) = resident::camera_column(base);
            let (x, z) = (cx + rng.range(-1, 1), cz + rng.range(-1, 1));
            // Up to four sections of a column, each with whole-block bounds of
            // its own (`rounded_box` keeps them as they are).
            let low = rng.range(0, 20);
            let high = low + rng.range(0, 3);
            let mut rows: Vec<(i32, [Vec3; 2])> = (low..=high)
                .map(|y| {
                    let [ex, ey, ez] = [0, 1, 2].map(|_| {
                        let start = rng.range(-8, 16);
                        [start, rng.range(start.max(0), 23)].map(|end| end as f32)
                    });
                    let min = Vec3::new(ex[0], ey[0], ez[0]);
                    (y, [min, Vec3::new(ex[1], ey[1], ez[1])])
                })
                .collect();
            // A normal leaning along y, where the origins are largest.
            let normal = loop {
                let n = DVec3::new(
                    f64::from(rng.unit()) - 0.5,
                    f64::from(rng.unit()) - 0.5,
                    f64::from(rng.unit()) - 0.5,
                );
                if n.length() > 0.1 && n.y.abs() > 0.3 * n.length() {
                    break n.normalize();
                }
            };
            let column = trial % 2 == 1;
            // The box the plane runs through. In a column, the section at the
            // column box's corner gets that cell's lowest corner along the plane
            // as its box: `keeps` there has only the margin to spare.
            let at = usize::from(column && normal.y < 0.0) * (rows.len() - 1);
            if column {
                let c = Vec3::from_array(std::array::from_fn(|i| {
                    if normal[i] >= 0.0 { 0.0 } else { 16.0 }
                }));
                rows[at].1 = [c, c];
            }
            let origin = |camera: DVec3, y: i32| resident::origin((x, y, z), min_y, camera);
            // Along an axis the plane is at least 0 along, `intersects` looks at a
            // box's high end and `contains` at the column box's low end: on the
            // `[c, c]` box, the same corner.
            let (y, [min, max]) = rows[at];
            let o = origin(base, y);
            let corner = DVec3::from_array(std::array::from_fn(|i| {
                o[i] + f64::from(if normal[i] >= 0.0 { max[i] } else { min[i] })
            }));
            let plane = normal.extend(-normal.dot(corner)).as_vec4();
            let plane = plane / plane.truncate().length();
            let frustum = Frustum::new([plane, Vec4::W, Vec4::W, Vec4::W, Vec4::W, Vec4::W]);
            let walk_keeps = |t: f64| {
                let camera = base + normal * t;
                let o = origin(camera, low).as_vec3();
                if column {
                    let top = origin(camera, high).as_vec3() + Vec3::splat(16.0);
                    frustum.contains(o, top)
                } else {
                    let [min, max] = rows[0].1;
                    frustum.intersects(o + min, o + max)
                }
            };
            let (mut kept, mut left) = (-4.0, 4.0);
            assert!(
                walk_keeps(kept) && !walk_keeps(left),
                "height {lift}, trial {trial}: the plane runs by"
            );
            for _ in 0..64 {
                let t = 0.5 * (kept + left);
                if walk_keeps(t) {
                    kept = t;
                } else {
                    left = t;
                }
            }
            let camera = base + normal * kept;
            let mut params = tables(&inputs(camera, 3, &frustum), &mut words)
                .unwrap_or_else(|| panic!("height {lift}, trial {trial}: the planes fit"));
            params.pages = 1;
            let tested = if column { &rows[..] } else { &rows[..1] };
            for &(y, b) in tested {
                let record = Record::new((x, y, z), 0, 0, 1, rounded_box(Some(b)));
                assert!(
                    keeps(&params, &words, &record),
                    "height {lift}, trial {trial}: ({x}, {y}, {z}) kept"
                );
            }
            // The plane's lowest exact value, from the f32 origins, at the corner
            // the test looks at of each tested box (in a column the `[c, c]` box's,
            // its cells' lowest), and the margin's bound on what the walk rounds.
            let p = plane.as_dvec4();
            let (mut value, mut most) = (f64::INFINITY, 0.0f64);
            for &(y, [min, max]) in tested {
                let o = origin(camera, y).as_vec3();
                let end = |i: usize| f64::from(if p[i] >= 0.0 { max[i] } else { min[i] });
                let exact: f64 = (0..3).map(|i| p[i] * (f64::from(o[i]) + end(i))).sum();
                let corners: f64 = (0..3)
                    .map(|i| p[i].abs() * (f64::from(o[i]).abs() + 24.0))
                    .sum();
                value = value.min(exact + p.w);
                most = most.max(6.0 * UNIT * corners + 2.0 * UNIT * p.w.abs());
            }
            let short = (-value).max(0.0);
            assert!(
                short <= most,
                "height {lift}, trial {trial}: {short} below 0, past {most}"
            );
            worst[h] = worst[h].max(short);
        }
    }
    assert!(worst[2].max(worst[3]) > 1.0 / SCALE, "{worst:?}");
}

include!("tests/draw.rs");
