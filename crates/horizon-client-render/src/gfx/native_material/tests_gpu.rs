/// A pack whose files name the light-source fields and `full_lightmap` reads what the
/// engine's terrain reads for its HDR look (terrain.wgsl's `solid_finish_at`): the tier and
/// whether the sprite shines whole, from the vertex colour's alpha byte as mesher.rs writes it
/// for blocks of each kind (a froglight, lava's surface among them) and as lod/mesh.rs writes
/// it for a far tile of glowstone and of a froglight; the
/// sprite's threshold, at either array; and the lightmap at full light, which the frame takes
/// from the renderer's lightmap (`native_post::full_lightmap`).
#[test]
fn a_pack_reads_the_light_sources_the_engine_s_look_reads() {
    use crate::mesher::{WHOLE, as_fluid, emitting, giving_off, hdr_tier};
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    // The terrain's fragments sample more textures than the default limit allows.
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    // (block, its light level, a fluid's surface, its sprite's layer): 4 layers an array
    // here, and bit 15 of a layer the opaque leaves' flag.
    let blocks = [
        ("stone", 0, false, 0u32),
        ("ochre_froglight", 15, false, 1),
        ("torch", 14, false, 2),
        ("glowstone", 15, false, 3),
        ("campfire", 15, false, 5),
        ("redstone_torch", 7, false, 6),
        ("lava", 15, true, 7 | 0x8000),
    ];
    // (alpha byte, layer, tier as mesher.rs gives it).
    let mut cases: Vec<(u32, u32, u8)> = blocks
        .iter()
        .map(|&(name, level, fluid, layer)| {
            let tier = hdr_tier(name, level);
            let color = giving_off(emitting(0xFF80_8080, tier), level);
            let color = if fluid { as_fluid(color) } else { color };
            (color >> 24, layer, tier)
        })
        .collect();
    // Distant terrain keeps its block's tier and whole flag: far tiles of glowstone and of a
    // froglight, as the LOD mesher emits them.
    for (name, layer) in [("glowstone", 4u32), ("pearlescent_froglight", 4)] {
        let tier = hdr_tier(name, 15);
        let vertex = crate::lod::far_top_vertex((tier, 15), layer as u16);
        cases.push((vertex.color >> 24, layer, tier));
    }
    let n = cases.len();
    let list = |f: fn(&(u32, u32, u8)) -> u32| {
        let items: Vec<String> = cases.iter().map(|c| format!("{}u", f(c))).collect();
        items.join(", ")
    };
    let entries = format!(
        "
@vertex fn test_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    return vec4(vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}}
struct TestOut {{
    @location(0) pack: vec4<f32>,
    @location(1) engine: vec4<f32>,
}}
// Column i of the first row: case i, the pack's light source and the engine's. The second row:
// the frame's full light and the engine's lightmap at full light.
@fragment fn test_fs(@builtin(position) p: vec4<f32>) -> TestOut {{
    var alphas = array<u32, {n}>({alphas});
    var layers = array<u32, {n}>({layers});
    let i = min(u32(p.x), {n}u - 1u);
    let color = vec4(0.5, 0.5, 0.5, f32(alphas[i]) / 255.0);
    let layer = layers[i];
    var m = horizon_material_out(vec3(0.0), vec2(0.5), layer, color, vec2(240.0), vec2(0u), 1.0);
    m.clip = p;
    m.uv = vec2(f32(p.y > 1.0));
    let engine = {PREFIX}terrain_vertex(vec3(0.0), vec2(0.0), layer, color, vec2(240u),
        vec3(0.0), 1.0);
    let whole = engine.emission > 4u;
    let tier = select(engine.emission, engine.emission - 4u, whole);
    let l = layer & 0x7fffu;
    let t = textureLoad({PREFIX}emission_thresholds,
        vec2(i32(l % {PREFIX}SPRITE_SPLIT), i32(l / {PREFIX}SPRITE_SPLIT)), 0).r;
    let full = horizon_line_in({PREFIX}sample_lightmap(15.0, 15.0).rgb);
    var out: TestOut;
    out.pack = horizon_material_color(m, false);
    out.engine = select(vec4(f32(tier), f32(whole), t, 1.0), vec4(full, 1.0), p.y > 1.0);
    return out;
}}
",
        alphas = list(|c| c.0),
        layers = list(|c| c.1),
    );
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n";
    let material = "fn material(input: MaterialInput) -> Surface {\n    \
                if input.uv.x > 0.5 {\n        \
                    return Surface(vec4<f32>(frame.full_lightmap, 1.0));\n    \
                }\n    \
                let whole = select(0.0, 1.0, input.light_source_whole);\n    \
                return Surface(vec4<f32>(f32(input.light_source_tier), whole,\n        \
                    input.light_source_threshold, 1.0));\n}\n";
    let files = [(MANIFEST, manifest), ("material.wgsl", material)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let mut report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report.stages.remove(0);
    assert!(stage.light_source());
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    // A frame of linear light: the material's colour comes out as it returned it.
    let inputs = (false, false, false, true, false);
    let source = shader_source(&source, &[], &[], inputs, true) + &entries;
    // The renderer's lightmap, distinct at full light.
    let mut lightmap = [0u8; 16 * 16 * 4];
    for (i, byte) in lightmap.iter_mut().enumerate() {
        *byte = (i * 7 % 251) as u8;
    }
    lightmap[(15 * 16 + 15) * 4..][..4].copy_from_slice(&[200, 150, 90, 255]);
    // The thresholds of 2 arrays of 4 layers, each its own.
    let threshold = |l: u32| 20 + 25 * l as u8;
    let thresholds: Vec<u8> = (0..8).flat_map(|l| [threshold(l), 9, 7, 255]).collect();
    let (globals, empty) = super::super::native_pack::tests::terrain_layouts(&device);
    let mut frame = super::super::native_post::NativeFrame::new(
        &device,
        None,
        Vec::new(),
        Default::default(),
        None,
        true,
    )
    .unwrap();
    frame.full_lightmap = super::super::native_post::full_lightmap(&lightmap);
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let renderer = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let display = crate::gfx::output::DisplayValues::SDR;
    frame.write(&queue, &renderer, [16, 2], display);
    let texture = |[width, height, layers]: [u32; 3], usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: usage | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let sampled = wgpu::TextureUsages::TEXTURE_BINDING;
    let filled = |size: [u32; 3], bytes: &[u8]| {
        let t = texture(size, sampled);
        queue.write_texture(
            t.as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: None,
            },
            t.size(),
        );
        t.create_view(&Default::default())
    };
    let array = texture([4, 4, 2], sampled).create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let lightmap_view = filled([16, 16, 1], &lightmap);
    let thresholds_view = filled([4, 2, 1], &thresholds);
    let sampler = device.create_sampler(&Default::default());
    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16384,
        usage: wgpu::BufferUsages::UNIFORM,
        mapped_at_creation: false,
    });
    let resource = |binding: u32| match binding {
        0 => uniform.as_entire_binding(),
        2 | 4 => wgpu::BindingResource::Sampler(&sampler),
        3 => wgpu::BindingResource::TextureView(&lightmap_view),
        12 => wgpu::BindingResource::TextureView(&thresholds_view),
        _ => wgpu::BindingResource::TextureView(&array),
    };
    let entries: Vec<_> = (0..=12)
        .map(|binding| wgpu::BindGroupEntry {
            binding,
            resource: resource(binding),
        })
        .collect();
    let terrain = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &globals,
        entries: &entries,
    });
    let none = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &empty,
        entries: &[],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        bind_group_layouts: &[
            Some(&globals),
            Some(&empty),
            Some(&empty),
            Some(&frame.layout),
        ],
        ..Default::default()
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
    });
    let constants = [
        ("horizon_terrain_SPRITE_ARRAYS", 2.0),
        ("horizon_terrain_SPRITE_SPLIT", 4.0),
    ];
    let options = wgpu::PipelineCompilationOptions {
        constants: &constants,
        ..Default::default()
    };
    let format = wgpu::TextureFormat::Rgba32Float;
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("test_vs"),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("test_fs"),
            compilation_options: options,
            targets: &[Some(format.into()), Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    // 16 texels of 16 bytes: a row is the 256 bytes a copy's rows align to.
    let targets = [0, 1].map(|_| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 16,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    });
    let views = targets
        .each_ref()
        .map(|t| t.create_view(&Default::default()));
    let mut encoder = device.create_command_encoder(&Default::default());
    let attachments = views.each_ref().map(|view| {
        Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &attachments,
        ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &terrain, &[]);
    pass.set_bind_group(1, &none, &[]);
    pass.set_bind_group(2, &none, &[]);
    pass.set_bind_group(3, &frame.group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    let reads = targets.each_ref().map(|target| {
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 512,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        read
    });
    queue.submit([encoder.finish()]);
    for read in &reads {
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    }
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let [pack, engine] = reads.map(|read| -> Vec<[f32; 4]> {
        bytemuck::pod_collect_to_vec(&read.slice(..).get_mapped_range().unwrap())
    });
    for (i, &(alpha, layer, tier)) in cases.iter().enumerate() {
        let l = layer & 0x7fff;
        let want = [
            f32::from(tier & !WHOLE),
            f32::from(u8::from(tier & WHOLE != 0)),
            f32::from(threshold(l)) / 255.0,
            1.0,
        ];
        let close = |got: [f32; 4]| (0..4).all(|c| (got[c] - want[c]).abs() < 1e-6);
        let case = format!("alpha {alpha:#04x}, layer {layer:#x}");
        assert!(
            close(pack[i]),
            "{case}: the pack read {:?}, not {want:?}",
            pack[i]
        );
        assert!(close(engine[i]), "{case}: the engine read {:?}", engine[i]);
    }
    let full = [200.0f32, 150.0, 90.0].map(|c| (c / 255.0).powf(2.2));
    for (got, who) in [(pack[16], "the pack"), (engine[16], "the engine")] {
        let close = (0..3).all(|c| (got[c] - full[c]).abs() < 1e-5);
        assert!(close, "{who} read the full light {got:?}, not {full:?}");
    }
}

/// A narrow page at a nonzero offset, including a face with its own alpha codes
/// (so its corners are fetched indirectly). Material and shadow lookups must see
/// each quad's original tint, face, shade and four AO values after a page move.
#[test]
fn narrow_corners_keep_their_own_looks() {
    use crate::mesher::{QuadLook, narrow};
    use wgpu::util::DeviceExt;

    const QUADS: usize = 97;
    const START: usize = 64;
    let mut geometry = vec![
        [
            0xff48_aac3,
            0x7f99_3319,
            0xe480_0800,
            0x0456_8155,
            0x00de_fabc,
            0x0325_0321
        ];
        QUADS
    ];
    geometry[11][3] |= 1 << 28;
    let looks: Vec<_> = (0..QUADS)
        .map(|q| {
            let k = (q % 17) as u32;
            QuadLook([
                0x0500_0000 | (k % 6) << 27 | (k * 0x010203),
                0x8040_2010 + k,
            ])
        })
        .collect();
    let mut encoded = Vec::new();
    assert!(narrow::with_looks(
        &mut geometry,
        QUADS,
        &looks,
        &mut encoded
    ));
    assert!(geometry.len() < QUADS);
    let mut page = vec![[0u32; 6]; START];
    page.extend(geometry);
    let mut side = vec![QuadLook::default(); START];
    side.extend(encoded);

    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    let source = vanilla_terrain()
        + &section_corner()
        + crate::gfx::looks::LOOK_WGSL
        + &format!(
            "
@group(0) @binding(29) var<storage, read_write> decoded: array<vec2<u32>>;
@compute @workgroup_size(4)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    let v = horizon_terrain_NARROW_BASE + {START}u * 8u + id.x;
    let corner = horizon_terrain_section_corner(v);
    decoded[id.x] = horizon_look(horizon_look_address(corner, v));
}}"
        );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let buffer = |contents: &[u8]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        })
    };
    let output = buffer(bytemuck::cast_slice(&[QuadLook::default(); 4 * QUADS]));
    let bind = |index, binding, buf: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(index),
            entries: &[wgpu::BindGroupEntry {
                binding,
                resource: buf.as_entire_binding(),
            }],
        })
    };
    let groups = [
        bind(0, 29, &output),
        bind(
            1,
            crate::gfx::flat::ARENA_BINDING,
            &buffer(bytemuck::cast_slice(&page)),
        ),
        bind(2, 0, &buffer(bytemuck::cast_slice(&side))),
    ];
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for (i, group) in groups.iter().enumerate() {
            pass.set_bind_group(i as u32, group, &[]);
        }
        pass.dispatch_workgroups(QUADS as u32, 1, 1);
    }
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    wgpu::util::DownloadBuffer::read_buffer(&device, &queue, &output.slice(..), move |r| {
        tx.send(r.unwrap().to_vec()).unwrap()
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let decoded: Vec<QuadLook> = bytemuck::pod_collect_to_vec(&rx.recv().unwrap());
    assert_eq!(decoded.len(), 4 * QUADS);
    for (q, actual) in decoded.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(actual, &[looks[q]; 4], "quad {q}");
    }
}

/// A pack's material and shadow pass take their solid corners through the engine's own
/// section path (terrain.wgsl's `section_corner` and `corner_inputs`, prefixed into the
/// material's module): for the same compact records and the same wide vertex words, every
/// field comes out of the pack's module bit for bit as out of the engine's terrain, on every
/// device here, and the two layouts agree (#16127).
#[test]
fn a_pack_s_solid_corners_are_the_engine_s() {
    use crate::mesher::{TerrainVertex, packed};
    use wgpu::util::DeviceExt;
    // Records of every orientation, UV corner choice, light, grey level, tint and alpha
    // code (`packed`'s word layout), and the vertices each one stands for.
    let mut seed = 0x2545_f491u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 2
    };
    let mut records: Vec<Option<[u32; 6]>> = (0..64u32)
        .map(|i| {
            let orient = next() & 0xfff | (i % 3) << 12 | (next() & 0xf) << 14;
            let [c0, c1, c2] = [next() % 6, next() % 6, next() % 6];
            Some([
                next() << 2,
                next() << 2,
                next() << 2,
                next() & 0xffff | (next() & 0xfff) << 16 | c0 << 28,
                next() & 0xff_ffff | c1 << 24 | c2 << 27,
                next() & 0xfff | orient << 12,
            ])
        })
        .collect();
    let mut quads: Vec<[TerrainVertex; 4]> = records
        .iter()
        .map(|r| std::array::from_fn(|c| packed::packed_vertex(&r.unwrap(), c)))
        .collect();
    // A quad off the block grid keeps its vertices (`packed::FULL`).
    let mut spill = quads[5];
    for (v, y) in spill.iter_mut().zip([8.5, 3.25, 0.125, 15.75]) {
        v.pos[1] = y;
    }
    quads.push(spill);
    records.push(None);
    let compact = packed::place(&records, &quads);
    assert_eq!(packed::packed_quads(&compact, quads.len()), 64);
    let wide: Vec<TerrainVertex> = quads.concat();
    let corners = wide.len() as u32;
    // Each corner's fields as the section path `p` (the engine's names, or the material's
    // prefixed ones) gives them, by its index in the layout.
    let entries = |p: &str| {
        format!(
            "
@group(2) @binding(0) var<storage, read_write> test_out: array<array<u32, 12>>;
@vertex fn test_corner(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {{
    let c = {p}corner_inputs({p}section_corner(v).c);
    let q = bitcast<vec3<u32>>(c.position);
    let t = bitcast<vec4<u32>>(c.color);
    test_out[v & 0xfffffffu] = array<u32, 12>(q.x, q.y, q.z, c.uv.x, c.uv.y, c.layer, t.x,
        t.y, t.z, t.w, c.light.x, c.light.y);
    return vec4(2.0, 2.0, 2.0, 1.0);
}}
@fragment fn test_fs() -> @location(0) vec4<f32> {{
    return vec4(0.0);
}}
"
        )
    };
    let engine = super::super::world_warp::with_warp(
        &(super::super::wgsl_prefix::HDR_LIGHT.to_owned()
            + section(TERRAIN, "struct Globals {", "// Sky (SkyRenderer)")
            + &entries("")),
    );
    let stage = stage(
        "override gain: f32 = 1.0;\n\
             fn material(input: MaterialInput) -> Surface { return Surface(input.albedo * gain); }\n",
    );
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let pack = shader_source(
        &source,
        &[],
        &[],
        (false, false, false, false, false),
        false,
    ) + &entries(PREFIX);
    let instance = crate::gfx::test_gpu::instance();
    let mut tested = Vec::new();
    for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all())) {
        let info = adapter.get_info();
        let device_name = format!("{} ({:?})", info.name, info.backend);
        let features = wgpu::Features::VERTEX_WRITABLE_STORAGE;
        if !adapter.features().contains(features) {
            eprintln!("{device_name}: no vertex storage writes");
            continue;
        }
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                ..Default::default()
            }))
        else {
            continue;
        };
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let group_layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let arena = super::super::flat::ARENA_BINDING;
        let pages = group_layout(&[storage(arena, true)]);
        let outs = group_layout(&[storage(0, false)]);
        let empty = group_layout(&[]);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&empty), Some(&pages), Some(&outs)],
            ..Default::default()
        });
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = |source: &str| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("test_corner"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::PointList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("test_fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = [pipeline(&engine), pipeline(&pack)];
        let buffer = |bytes: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytes,
                usage,
            })
        };
        let bind = |layout, binding, buffer: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                }],
            })
        };
        // The page in each layout, and the draw's vertex indices into it: the vertices
        // themselves, or a record's corners from `PACKED_BASE` on.
        let storage_usage = wgpu::BufferUsages::STORAGE;
        let wide_page = buffer(bytemuck::cast_slice(&wide), storage_usage);
        let compact_page = buffer(bytemuck::cast_slice(&compact), storage_usage);
        let layouts =
            [(&wide_page, 0), (&compact_page, packed::PACKED_BASE)].map(|(page, base)| {
                let indices: Vec<u32> = (0..corners).map(|i| base + i).collect();
                let indices = buffer(bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX);
                (bind(&pages, arena, page), indices)
            });
        let out_size = u64::from(corners) * 48;
        let out = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: out_size,
                usage,
                mapped_at_creation: false,
            })
        };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&Default::default());
        let empty_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &empty,
            entries: &[],
        });
        let draw = |pipeline: &wgpu::RenderPipeline, (page, indices): &(_, wgpu::Buffer)| {
            let written = out(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
            let read = out(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
            let out_group = bind(&outs, 0, &written);
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Default::default(),
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &empty_group, &[]);
            pass.set_bind_group(1, page, &[]);
            pass.set_bind_group(2, &out_group, &[]);
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..corners, 0, 0..1);
            drop(pass);
            encoder.copy_buffer_to_buffer(&written, 0, &read, 0, out_size);
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            bytemuck::pod_collect_to_vec::<_, [u32; 12]>(
                &read.slice(..).get_mapped_range().unwrap(),
            )
        };
        let fields = [
            "position.x",
            "position.y",
            "position.z",
            "uv.x",
            "uv.y",
            "layer",
            "color.r",
            "color.g",
            "color.b",
            "color.a",
            "light.x",
            "light.y",
        ];
        let engine_wide = draw(&pipelines[0], &layouts[0]);
        for (name, pipeline, layout) in [
            ("the engine's records", &pipelines[0], &layouts[1]),
            ("the pack's vertices", &pipelines[1], &layouts[0]),
            ("the pack's records", &pipelines[1], &layouts[1]),
        ] {
            let got = draw(pipeline, layout);
            for (i, (want, got)) in engine_wide.iter().zip(&got).enumerate() {
                for (field, (x, y)) in fields.iter().zip(want.iter().zip(got)) {
                    assert_eq!(x, y, "{device_name}: {name}, corner {i}'s {field}");
                }
            }
        }
        // The engine read the vertex words as they are.
        for (i, (got, v)) in engine_wide.iter().zip(&wide).enumerate() {
            let light = [u32::from(v.light & 0xff), u32::from(v.light >> 8)];
            let words = [
                v.pos.map(f32::to_bits).to_vec(),
                v.uv.map(u32::from).to_vec(),
            ];
            assert_eq!(got[..5], words.concat()[..], "{device_name}: corner {i}");
            assert_eq!(got[5], u32::from(v.layer), "{device_name}: corner {i}");
            assert_eq!(got[10..], light[..], "{device_name}: corner {i}");
        }
        tested.push(device_name);
    }
    crate::gfx::test_gpu::require_any_tested(
        !tested.is_empty(),
        "no device with VERTEX_WRITABLE_STORAGE",
    );
    eprintln!("compared on {tested:?}");
}

/// The block LabPBR reader over maps stacked past the device's layers per array (gfx.rs
/// `native_pbr_maps`): two arrays of two layers stand one under the other, and layer `l`
/// reads array `l / 2`'s row, layer `l % 2`. Before, layers 2 and 3 read the defaults.
#[test]
fn the_block_pbr_reader_finds_layers_past_the_first_array() {
    use wgpu::util::DeviceExt;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
        eprintln!("no GPU: skipped");
        return;
    };
    let value = |global: u8, map: u8| (global + 1) * 50 + map * 10;
    // Layer-major: each layer is 2 wide and 4 tall, array 0's sprite in rows 0-1, array 1's
    // in rows 2-3.
    let maps = [0u8, 1].map(|map| {
        let data: Vec<u8> = (0..2u8)
            .flat_map(|layer| {
                (0..4u8).flat_map(move |row| {
                    let global = (row / 2) * 2 + layer;
                    [value(global, map), 0, 0, 255].repeat(2)
                })
            })
            .collect();
        let texture = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 4,
                    depth_or_array_layers: 2,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            Default::default(),
            &data,
        );
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    });
    let sprites = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
    let source = format!(
        "@group(0) @binding(0) var horizon_terrain_sprite_sampler: sampler;
@group(0) @binding(1) var horizon_terrain_sprites: texture_2d_array<f32>;
@group(0) @binding(2) var<storage, read_write> out: array<f32, 10>;
{}
@compute @workgroup_size(1) fn main() {{
    for (var l = 0u; l < 5u; l++) {{
        out[l] = horizon_block_pbr(vec2<f32>(0.5), l, 0.0, 0u).r;
        out[5u + l] = horizon_block_pbr(vec2<f32>(0.5), l, 0.0, 1u).r;
    }}
}}
",
        horizon_shader_api::stages::PBR_MAPS_TERRAIN.replace("@group(3)", "@group(0)")
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 40,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let sampler = device.create_sampler(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&sprites),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: out.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: wgpu::BindingResource::TextureView(&maps[0]),
            },
            wgpu::BindGroupEntry {
                binding: 13,
                resource: wgpu::BindingResource::TextureView(&maps[1]),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    wgpu::util::DownloadBuffer::read_buffer(&device, &queue, &out.slice(..), move |result| {
        tx.send(result.unwrap().to_vec()).unwrap()
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let read: Vec<f32> = bytemuck::cast_slice(&rx.recv().unwrap()).to_vec();
    let byte = |v: f32| (v * 255.0).round() as u8;
    for l in 0..4u8 {
        assert_eq!(byte(read[l as usize]), value(l, 0), "normal of layer {l}");
        assert_eq!(
            byte(read[5 + l as usize]),
            value(l, 1),
            "specular of layer {l}"
        );
    }
    // Past the stacked arrays: the defaults, a flat normal and no specular.
    assert_eq!((byte(read[4]), byte(read[9])), (128, 0));
}

#[test]
fn mesh_output_budget_fits_8_and_16_quads_and_skips_32_quads() {
    const BUDGET_32K: u32 = 32 * 1024;
    assert!(
        mesh_shader::MeshShaderConfig::new(8).fits_output(HORIZON_MATERIAL_WIRE_BYTES, BUDGET_32K)
    );
    assert!(
        mesh_shader::MeshShaderConfig::new(16).fits_output(HORIZON_MATERIAL_WIRE_BYTES, BUDGET_32K)
    );
    assert!(
        !mesh_shader::MeshShaderConfig::new(32)
            .fits_output(HORIZON_MATERIAL_WIRE_BYTES, BUDGET_32K)
    );
}

#[test]
fn mesh_variant_validates_for_example_packs_and_minimal_fixture() {
    use std::collections::BTreeMap;

    let validate = |label: &str, wgsl: &str| {
        let parsed = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|e| panic!("{label} WGSL parse failed:\n{}", e.emit_to_string(wgsl)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&parsed)
        .unwrap_or_else(|e| panic!("{label} naga validation failed: {e}"));
        assert!(
            parsed
                .entry_points
                .iter()
                .any(|ep| ep.stage == naga::ShaderStage::Mesh && ep.name == "horizon_material_ms"),
            "{label}: missing horizon_material_ms mesh entry point"
        );
        assert!(
            parsed
                .entry_points
                .iter()
                .any(|ep| ep.stage == naga::ShaderStage::Fragment
                    && ep.name == "horizon_material_fs_solid"),
            "{label}: missing horizon_material_fs_solid fragment entry point"
        );
    };

    // 1. Minimal [material] fixture (no [vertex], no looks).
    let mut files = BTreeMap::new();
    files.insert(
            MANIFEST.to_owned(),
            b"schema = 1\nid = \"minimal_mesh\"\nname = \"Minimal Mesh\"\nversion = \"1.0.0\"\napi = \"0.2\"\n[material]\nfile = \"mat.wgsl\"\n".to_vec(),
        );
    files.insert(
            "mat.wgsl".to_owned(),
            b"fn material(input: MaterialInput) -> Surface {\n    set_surface(input.normal, 0.25, 0.5);\n    return Surface(vec4(input.albedo.rgb * input.tint.rgb, input.albedo.a));\n}\n"
                .to_vec(),
        );
    let minimal_report = check(&Pack::from_files(files).unwrap()).unwrap();
    let minimal_stage = minimal_report
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Material)
        .unwrap();
    let minimal_source = minimal_stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let minimal_inputs = (
        false,
        false,
        minimal_stage.shaded_tint(),
        minimal_stage.light_source(),
        minimal_stage.lit_tint(),
    );
    // Legacy shader_source must remain untouched (no wgpu_mesh_shader enable or mesh entry).
    let legacy = shader_source(&minimal_source, &[], &[], minimal_inputs, false);
    assert!(!legacy.contains("enable wgpu_mesh_shader"));
    assert!(!legacy.contains("horizon_material_ms"));

    for slice_quads in [8u32, 16u32] {
        let cfg = mesh_shader::MeshShaderConfig::new(slice_quads);
        let wgsl = mesh_shader_source(&minimal_source, &[], &[], minimal_inputs, false, cfg, false);
        validate(&format!("minimal_fixture_{slice_quads}q"), &wgsl);
    }

    // 2. Every example pack in crates/horizon-shader-api/packs/* that has [material].
    let packs_dir = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../horizon-shader-api/packs"
    ));
    let mut validated_packs = Vec::new();
    for entry in std::fs::read_dir(packs_dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_dir() {
            continue;
        }
        let pack_name = path.file_name().unwrap().to_string_lossy().into_owned();
        let pack = Pack::read(&path)
            .unwrap_or_else(|e| panic!("failed to read example pack {pack_name}: {e}"));
        let report = check(&pack)
            .unwrap_or_else(|e| panic!("failed to check example pack {pack_name}: {e:?}"));
        let Some(stage) = report.stages.iter().find(|s| s.kind == StageKind::Material) else {
            continue;
        };
        let has_vertex = report.manifest.vertex.is_some();
        if has_vertex {
            continue;
        }
        let inputs = (
            false,
            false,
            stage.shaded_tint(),
            stage.light_source(),
            stage.lit_tint(),
        );
        let cfg = mesh_shader::MeshShaderConfig::new(16);
        let base_src = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
        let wgsl = mesh_shader_source(&base_src, &[], &[], inputs, false, cfg, false);
        validate(&format!("{pack_name}_material_mesh"), &wgsl);
        if let Some(scene_src) = &stage.scene_source {
            let scene_full = scene_src.clone() + crate::gfx::looks::NO_LOOK_WGSL;
            let scene_wgsl = mesh_shader_source(&scene_full, &[], &[], inputs, false, cfg, false);
            validate(&format!("{pack_name}_material_scene_mesh"), &scene_wgsl);
        }
        validated_packs.push(pack_name);
    }
    assert!(
        validated_packs.iter().any(|p| p == "horizon_hdr"),
        "expected horizon_hdr example pack to be validated, got {validated_packs:?}"
    );
    eprintln!("validated mesh variant for example packs: {validated_packs:?}");
}

#[test]
fn mesh_variant_invariant_support_probe() {
    use std::collections::BTreeMap;

    let mut files = BTreeMap::new();
    files.insert(
            MANIFEST.to_owned(),
            b"schema = 1\nid = \"invariant_probe\"\nname = \"Invariant Probe\"\nversion = \"1.0.0\"\napi = \"0.2\"\n[material]\nfile = \"mat.wgsl\"\n".to_vec(),
        );
    files.insert(
        "mat.wgsl".to_owned(),
        b"fn material(input: MaterialInput) -> Surface {\n    return Surface(input.albedo);\n}\n"
            .to_vec(),
    );
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Material)
        .unwrap();
    let src = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let cfg = mesh_shader::MeshShaderConfig::new(16);
    let wgsl_inv = mesh_shader_source(
        &src,
        &[],
        &[],
        (false, false, false, false, false),
        false,
        cfg,
        true,
    );
    let parsed_inv = naga::front::wgsl::parse_str(&wgsl_inv).unwrap();
    let naga_inv = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&parsed_inv);
    eprintln!(
        "Naga validation with @invariant on mesh output: {:?}",
        naga_inv.is_ok()
    );
    if let Err(ref e) = naga_inv {
        eprintln!("Naga @invariant error: {e}");
    }

    // Also validate without @invariant (must always succeed).
    let wgsl_no_inv = mesh_shader_source(
        &src,
        &[],
        &[],
        (false, false, false, false, false),
        false,
        cfg,
        false,
    );
    let parsed_no_inv = naga::front::wgsl::parse_str(&wgsl_no_inv).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&parsed_no_inv)
    .expect("mesh variant without @invariant must validate in Naga");
}
