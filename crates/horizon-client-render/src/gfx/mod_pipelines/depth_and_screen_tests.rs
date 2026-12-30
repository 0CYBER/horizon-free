/// A pipeline that reads the scene depth gets the opaque world behind each fragment: its
/// distance along the fragment's ray and its position, from the copy taken after the first
/// stage. At that first stage, and over the sky, it reads sky; a frame whose depth-reading
/// quads are all at the first stage takes no copy.
#[test]
fn a_pipeline_reads_the_opaque_depth_behind_its_fragment() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // Red: the distance in tens of blocks; green: sky; blue: how far ahead the surface is.
    let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let distance = pipeline_scene_distance(input);
    let sky = distance > 1.0e37;
    let ahead = -pipeline_scene_position(input).z;
    return vec4<f32>(select(distance / 10.0, 0.0, sky), select(0.0, 1.0, sky), select(ahead / 10.0, 0.0, sky), 1.0);
}";
    let id = Identifier::parse("test:p0").unwrap();
    let registered = [RenderPipeline::new(
        id.clone(),
        id,
        PipelineBlend::Translucent,
        WorldDepth::ThroughWalls,
    )
    .reads_scene_depth()];
    let set = Pipelines::build(&registered, 5, |_| Ok(reads.to_owned())).unwrap();
    let vertices = [
        quad([0.0, 0.0, 64.0, 32.0], 2.0, [255; 4]),
        quad([0.0, 32.0, 64.0, 64.0], 2.0, [255; 4]),
    ]
    .concat();
    let run = |stage| PipelineRun {
        slot: 0,
        stage,
        quads: 1,
        screen: false,
    };
    // The top half at AfterSky, the bottom half at AfterOpaqueBlocks.
    let runs = [run(0), run(1)];
    let batch = quad_batch(&set, &vertices, &runs);
    let format = wgpu::TextureFormat::Rgba16Float;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    assert!(primitives.pipelines.wants_scene_depth());
    let sky = [0.0, 1.0, 0.0, 1.0];
    assert_near(at(32, 8), sky, 0.002, "AfterSky reads the sky");
    // The wall 5 blocks ahead, behind the pixel (x, y): along its ray from the camera.
    let behind = |x: u32, y: u32| {
        let screen = Vec3::new(
            (x as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0,
            1.0 - (y as f32 + 0.5) / SIZE as f32 * 2.0,
            wall(),
        );
        view_proj().inverse().project_point3(screen)
    };
    for (x, y) in [(32, 48), (0, 63), (63, 32)] {
        let wall = behind(x, y);
        assert!(
            (wall.z + 5.0).abs() < 1e-3,
            "the wall is 5 blocks ahead: {wall}"
        );
        assert_near(
            at(x, y),
            [stored(wall.length() / 10.0), 0.0, stored(0.5), 1.0],
            0.003,
            &format!(
                "the wall behind ({x}, {y}), {} blocks along its ray",
                wall.length()
            ),
        );
    }

    let at = render_over(&gpu, &mut primitives, format, batch, STAGES - 1, 0.0);
    assert_near(at(32, 48), sky, 0.002, "nothing opaque: the sky");

    // A bobbed view's rays start off the camera: the distance runs from where they start.
    BOB.set(Vec3::new(1.5, 1.0, 0.0));
    let bobbed = [
        quad([0.0, 0.0, 64.0, 32.0], 2.0, [255; 4]),
        quad([0.0, 32.0, 64.0, 64.0], 2.0, [255; 4]),
    ]
    .concat();
    let at = render(
        &gpu,
        &mut primitives,
        format,
        Batch {
            vertices: &bobbed,
            ..batch
        },
        STAGES - 1,
    );
    let eye = Vec3::new(-1.5, -1.0, 0.0);
    for (x, y) in [(32, 48), (0, 63), (63, 32)] {
        let along = behind(x, y).distance(eye);
        assert_near(
            at(x, y),
            [stored(along / 10.0), 0.0, stored(0.5), 1.0],
            0.003,
            &format!("the wall behind ({x}, {y}) in a bobbed view, {along} blocks along its ray"),
        );
    }
    BOB.set(Vec3::ZERO);

    let early = [run(0), run(0)];
    let batch = Batch {
        runs: &early,
        ..batch
    };
    drop(render(&gpu, &mut primitives, format, batch, STAGES - 1));
    assert!(
        !primitives.pipelines.wants_scene_depth(),
        "AfterSky alone needs no copy"
    );
}

/// A depth-reading pipeline drawn right after a textured one in the same pass still reads
/// the scene depth: switching pipelines whose texture groups differ keeps the depth bound.
#[test]
fn a_depth_reader_after_a_textured_one_still_reads_the_depth() {
    use mod_api::PipelineTexture;
    use wgpu::util::DeviceExt;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (device, queue) = (&gpu.0, &gpu.1);
    // Green over the wall, red over the sky; the textured one adds its white texel's nothing.
    let wall = "vec4<f32>(0.0, 1.0, 0.0, 1.0), pipeline_scene_depth(input) > 0.0)";
    let textured = format!(
        "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {{
    return pipeline_texture(input.uv) * 0.0 + select(vec4<f32>(1.0, 0.0, 0.0, 1.0), {wall};
}}"
    );
    let plain = format!(
        "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {{
    return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), {wall};
}}"
    );
    let id = |slot: usize| Identifier::parse(&format!("test:p{slot}")).unwrap();
    let pipeline = |slot| {
        RenderPipeline::new(
            id(slot),
            id(slot),
            PipelineBlend::Translucent,
            WorldDepth::ThroughWalls,
        )
        .reads_scene_depth()
    };
    let registered = [
        pipeline(0).textured(PipelineTexture::Sprite(id(0))),
        pipeline(1),
    ];
    let set = Pipelines::build(&registered, 9, |file| {
        Ok(if file.ends_with("p0.wgsl") {
            &textured
        } else {
            &plain
        }
        .clone())
    })
    .unwrap();
    let atlas = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &[255; 4],
    );
    let atlas = atlas.create_view(&Default::default());
    let sprite = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(device, (format, false));
    let sources = TextureSources {
        atlas: &atlas,
        sprite: &sprite,
    };
    primitives
        .pipelines
        .build(device, &set, Some(sources))
        .unwrap()
        .publish();
    let vertices = [
        quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
        quad([32.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
    ]
    .concat();
    let runs = [0, 1].map(|slot| PipelineRun {
        slot,
        stage: 1,
        quads: 1,
        screen: false,
    });
    let batch = quad_batch(&set, &vertices, &runs);
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    let green = [0.0, 255.0, 0.0, 255.0];
    assert_near(at(16, 32), green, 0.0, "the textured reader");
    assert_near(at(48, 32), green, 0.0, "the plain reader after it");
}

/// Without the video memory for the copy, the frame's depth-reading pipelines read sky and
/// nothing invalid is kept: the next frame makes the copy and reads the wall.
#[test]
fn a_scene_depth_copy_without_room_reads_sky_and_is_made_again() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), vec4<f32>(0.0, 1.0, 0.0, 1.0), pipeline_scene_depth(input) > 0.0);
}";
    let id = Identifier::parse("test:p0").unwrap();
    let registered = [RenderPipeline::new(
        id.clone(),
        id,
        PipelineBlend::Translucent,
        WorldDepth::ThroughWalls,
    )
    .reads_scene_depth()];
    let set = Pipelines::build(&registered, 5, |_| Ok(reads.to_owned())).unwrap();
    let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]);
    let runs = [PipelineRun {
        slot: 0,
        stage: 1,
        quads: 1,
        screen: false,
    }];
    let batch = quad_batch(&set, &vertices, &runs);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let (sky, wall) = ([255.0, 0.0, 0.0, 255.0], [0.0, 255.0, 0.0, 255.0]);
    crate::gfx::frame_targets::NO_ROOM.set(1);
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    crate::gfx::frame_targets::NO_ROOM.set(0);
    assert_near(at(32, 32), sky, 0.0, "no room for the copy: the sky");
    assert!(primitives.pipelines.scene.is_none(), "nothing kept");
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    assert_near(at(32, 32), wall, 0.0, "the next frame makes it");

    // A scaled screenshot's frame makes it unchecked (its own scopes catch a failure), so
    // the next window frame makes it again rather than keep what may be invalid.
    primitives.pipelines.scene = None;
    let at = crate::gfx::frame_targets::in_screenshot(|| {
        render(&gpu, &mut primitives, format, batch, STAGES - 1)
    });
    assert_near(at(32, 32), wall, 0.0, "the screenshot reads the wall");
    assert!(
        primitives
            .pipelines
            .scene
            .as_ref()
            .is_some_and(|s| !s.checked)
    );
    drop(render(&gpu, &mut primitives, format, batch, STAGES - 1));
    assert!(
        primitives
            .pipelines
            .scene
            .as_ref()
            .is_some_and(|s| s.checked),
        "made again, checked, by the next window frame"
    );
}

/// `input.front_facing` is true on the side a quad's corners run top left, bottom left,
/// bottom right, top right, as world quads are given, and false on the other.
#[test]
fn front_facing_tells_the_two_sides_of_a_quad_apart() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let side = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), vec4<f32>(0.0, 1.0, 0.0, 1.0), input.front_facing);
}";
    let set = load(
        6,
        &[(side, PipelineBlend::Translucent, WorldDepth::ThroughWalls)],
    );
    let front = quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]);
    let mut back = quad([32.0, 0.0, 64.0, 64.0], 2.0, [255; 4]);
    back.reverse();
    let vertices = [front, back].concat();
    let runs = [PipelineRun {
        slot: 0,
        stage: 4,
        quads: 2,
        screen: false,
    }];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let batch = quad_batch(&set, &vertices, &runs);
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    assert_near(at(16, 32), [0.0, 255.0, 0.0, 255.0], 0.0, "the front");
    assert_near(at(48, 32), [255.0, 0.0, 0.0, 255.0], 0.0, "the back");
}

/// A pipeline reads what the mod wrote into its buffer; a later frame's write of part of it
/// keeps the rest. What was written outlives a frame whose uploads were lost and a resource
/// reload, which builds a new renderer.
#[test]
fn a_pipeline_reads_what_the_mod_wrote_and_a_partial_write_keeps_the_rest() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return select(data[0], data[1], input.uv.y > 0.5);
}";
    // An id of its own: what was written is kept by pipeline id, for the whole process.
    let id = Identifier::parse("test:written").unwrap();
    let kept_id = id.clone();
    let registered = [RenderPipeline::new(
        id.clone(),
        id,
        PipelineBlend::Translucent,
        WorldDepth::ThroughWalls,
    )
    .reads_buffer("data", 32)];
    let load =
        |generation| Pipelines::build(&registered, generation, |_| Ok(reads.to_owned())).unwrap();
    let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]);
    let runs = [PipelineRun {
        slot: 0,
        stage: 4,
        quads: 1,
        screen: false,
    }];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let floats = |values: &[[f32; 4]]| -> Vec<u8> { bytemuck::cast_slice(values).to_vec() };
    let (red, green, blue) = (
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    let draw = |primitives: &mut WorldPrimitives,
                set: &Pipelines,
                writes: &[PipelineBufferWrite],
                bytes: &[u8]| {
        // As the game does: each write is kept as it is queued.
        for write in writes {
            let at = write.bytes.start as usize..write.bytes.end as usize;
            keep_write(&kept_id, write.buffer, 32, write.offset, &bytes[at]);
        }
        let batch = Batch {
            set: Some(set),
            vertices: &vertices,
            runs: &runs,
            writes,
            bytes,
            ..Default::default()
        };
        let at = render(&gpu, primitives, format, batch, STAGES - 1);
        (at(32, 8), at(32, 56))
    };
    let write = |offset, bytes| PipelineBufferWrite {
        slot: 0,
        buffer: 0,
        offset,
        bytes,
    };
    let first = load(1);
    let both = floats(&[red, green]);
    let (top, bottom) = draw(&mut primitives, &first, &[write(0, 0..32)], &both);
    assert_near(top, [255.0, 0.0, 0.0, 255.0], 0.0, "the first vec4");
    assert_near(bottom, [0.0, 255.0, 0.0, 255.0], 0.0, "the second vec4");

    let second = floats(&[blue]);
    let (top, bottom) = draw(&mut primitives, &first, &[write(16, 0..16)], &second);
    assert_near(
        top,
        [255.0, 0.0, 0.0, 255.0],
        0.0,
        "kept from the last frame",
    );
    assert_near(bottom, [0.0, 0.0, 255.0, 255.0], 0.0, "written over");

    // A frame that returned before preparing: its write was kept, never queued to a frame.
    keep_write(&kept_id, 0, 32, 0, bytemuck::cast_slice(&[green]));
    let (top, bottom) = draw(&mut primitives, &first, &[], &[]);
    assert_near(
        top,
        [0.0, 255.0, 0.0, 255.0],
        0.0,
        "a write of a skipped frame",
    );
    assert_near(bottom, [0.0, 0.0, 255.0, 255.0], 0.0, "the rest as it was");
    keep_write(&kept_id, 0, 32, 0, bytemuck::cast_slice(&[red]));
    let (top, _) = draw(&mut primitives, &first, &[], &[]);
    assert_near(top, [255.0, 0.0, 0.0, 255.0], 0.0, "written back");

    // An empty write is accepted and never queued: no frame missed it, so none uploads every
    // buffer again (the GPU's copy, cleared behind the renderer's back, stays cleared).
    keep_write(&kept_id, 0, 32, 0, &[]);
    gpu.1
        .write_buffer(&primitives.pipelines.buffers[0][0], 0, &[0; 32]);
    let (top, _) = draw(&mut primitives, &first, &[], &[]);
    assert!(top[0] < 128.0, "uploaded again for an empty write: {top:?}");

    // A frame given up: its uploads never reached the buffer.
    gpu.1
        .write_buffer(&primitives.pipelines.buffers[0][0], 0, &[0; 32]);
    primitives.pipelines.forget();
    let (top, bottom) = draw(&mut primitives, &first, &[], &[]);
    assert_near(
        top,
        [255.0, 0.0, 0.0, 255.0],
        0.0,
        "uploaded again after a lost frame",
    );
    assert_near(
        bottom,
        [0.0, 0.0, 255.0, 255.0],
        0.0,
        "uploaded again after a lost frame",
    );

    let mut reloaded = WorldPrimitives::new(&gpu.0, (format, false));
    let (top, bottom) = draw(&mut reloaded, &load(2), &[], &[]);
    assert_near(top, [255.0, 0.0, 0.0, 255.0], 0.0, "kept in a new renderer");
    assert_near(
        bottom,
        [0.0, 0.0, 255.0, 255.0],
        0.0,
        "kept in a new renderer",
    );
}

/// A depth-writing pipeline's surface hides what draws behind it afterwards, at the depth of
/// the point it returned rather than its quad's: a quad between that point and the wall is
/// hidden, one in front of it is drawn.
#[test]
fn a_depth_writing_pipeline_hides_what_draws_behind_its_surface() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // Blue, on a surface 3 blocks ahead behind a quad 2 ahead.
    let surface = "fn pipeline_fragment(input: PipelineInput) -> PipelineSurface {
    return PipelineSurface(vec4<f32>(0.0, 0.0, 1.0, 1.0), input.position * 1.5);
}";
    let id = |name: &str| Identifier::parse(name).unwrap();
    let registered = [
        RenderPipeline::new(
            id("test:surface"),
            id("test:surface"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .writes_depth(),
        RenderPipeline::new(
            id("test:plain"),
            id("test:plain"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        ),
    ];
    let set = Pipelines::build(&registered, 4, |file| {
        Ok(if file.ends_with("surface.wgsl") {
            surface
        } else {
            PASS
        }
        .to_owned())
    })
    .unwrap();
    let red = [255, 0, 0, 255];
    let vertices = [
        quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
        // Behind the surface (and in front of the wall 5 ahead), just behind it, just in front.
        quad([0.0, 0.0, 21.0, 64.0], 4.0, red),
        quad([21.0, 0.0, 42.0, 64.0], 3.1, red),
        quad([42.0, 0.0, 64.0, 64.0], 2.9, red),
    ]
    .concat();
    let runs = [
        PipelineRun {
            slot: 0,
            stage: 4,
            quads: 1,
            screen: false,
        },
        PipelineRun {
            slot: 1,
            stage: 4,
            quads: 3,
            screen: false,
        },
    ];
    let batch = quad_batch(&set, &vertices, &runs);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    let (blue, red) = ([0.0, 0.0, 255.0, 255.0], [255.0, 0.0, 0.0, 255.0]);
    assert_near(at(10, 32), blue, 0.0, "behind the surface: hidden");
    assert_near(
        at(31, 32),
        blue,
        0.0,
        "a tenth of a block behind it: hidden",
    );
    assert_near(
        at(53, 32),
        red,
        0.0,
        "a tenth of a block in front of it: drawn",
    );
}

/// A depth-writing pipeline that returns a position not a number or infinite draws nothing
/// there, and writes no depth: the quad behind it is drawn.
#[test]
fn a_depth_writing_pipeline_draws_nothing_at_a_position_not_finite() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // NaN on the left third, +infinity in the middle, -infinity on the right; blue.
    let surface = "fn pipeline_fragment(input: PipelineInput) -> PipelineSurface {
    var bits = 0x7fc00000u;
    if input.uv.x > 0.66 { bits = 0xff800000u; } else if input.uv.x > 0.33 { bits = 0x7f800000u; }
    let odd = vec3(bitcast<f32>(bits));
    return PipelineSurface(vec4<f32>(0.0, 0.0, 1.0, 1.0), input.position + odd);
}";
    let id = |name: &str| Identifier::parse(name).unwrap();
    let registered = [
        RenderPipeline::new(
            id("test:odd"),
            id("test:odd"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .writes_depth(),
        RenderPipeline::new(
            id("test:plain"),
            id("test:plain"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        ),
    ];
    let set = Pipelines::build(&registered, 5, |file| {
        Ok(if file.ends_with("odd.wgsl") {
            surface
        } else {
            PASS
        }
        .to_owned())
    })
    .unwrap();
    let vertices = [
        quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
        quad([0.0, 0.0, 64.0, 64.0], 4.0, [255, 0, 0, 255]),
    ]
    .concat();
    let runs = [
        PipelineRun {
            slot: 0,
            stage: 4,
            quads: 1,
            screen: false,
        },
        PipelineRun {
            slot: 1,
            stage: 4,
            quads: 1,
            screen: false,
        },
    ];
    let batch = quad_batch(&set, &vertices, &runs);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
    for (x, what) in [(10, "NaN"), (32, "+infinity"), (53, "-infinity")] {
        assert_near(at(x, 32), [255.0, 0.0, 0.0, 255.0], 0.0, what);
    }
}

/// A pipeline whose buffers the device has no room for is refused as the GPU refuses a
/// shader: an optional one resolves invalid and the others build.
#[test]
fn a_pipeline_without_room_for_its_buffers_is_refused() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return data[0]; }";
    let id = |name: &str| Identifier::parse(name).unwrap();
    let pipeline = |name: &str| {
        RenderPipeline::new(
            id(name),
            id(name),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .optional()
    };
    let registered = [
        pipeline("test:roomless").reads_buffer("data", 16),
        pipeline("test:plain"),
    ];
    let set = Pipelines::build(&registered, 3, |file| {
        Ok(if file.ends_with("plain.wgsl") {
            PASS
        } else {
            reads
        }
        .to_owned())
    })
    .unwrap();
    let mut renderer = ModPipelines::new(&gpu.0, wgpu::TextureFormat::Rgba8Unorm);
    NO_ROOM.set(1);
    renderer.build(&gpu.0, &set, None).unwrap().publish();
    NO_ROOM.set(0);
    assert_eq!(
        set.resolve(&id("test:roomless")),
        Err(mod_api::RenderPipelineError::Invalid)
    );
    assert!(set.resolve(&id("test:plain")).is_ok());
}

/// A real device made with one storage buffer per shader stage, as a GPU below the
/// pipeline's count reports it: the optional pipeline reading two is refused before anything
/// is made for it, with no error on the device, while one reading a single buffer and a
/// plain one build.
#[test]
fn an_optional_pipeline_reading_more_buffers_than_the_gpu_allows_is_refused() {
    let _gpu = crate::gfx::test_gpu::lock();
    let instance = crate::gfx::test_gpu::instance();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let descriptor = wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits {
            max_storage_buffers_per_shader_stage: 1,
            max_storage_buffers_in_vertex_stage: 1,
            max_storage_buffers_in_fragment_stage: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let (device, _queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
    assert_eq!(device.limits().max_storage_buffers_per_shader_stage, 1);
    let id = |name: &str| Identifier::parse(name).unwrap();
    let pipeline = |name: &str| {
        RenderPipeline::new(
            id(name),
            id(name),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .optional()
    };
    let registered = [
        pipeline("test:two")
            .reads_buffer("a", 16)
            .reads_buffer("b", 16),
        pipeline("test:one").reads_buffer("a", 16),
        pipeline("test:plain"),
    ];
    let set = Pipelines::build(&registered, 3, |file| {
        Ok(if file.ends_with("two.wgsl") {
            "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return a[0] + b[0]; }"
        } else if file.ends_with("one.wgsl") {
            "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return a[0]; }"
        } else {
            PASS
        }
        .to_owned())
    })
    .unwrap();
    let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = ModPipelines::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    renderer.build(&device, &set, None).unwrap().publish();
    assert!(pollster::block_on(errors.pop()).is_none());
    assert_eq!(
        set.resolve(&id("test:two")),
        Err(mod_api::RenderPipelineError::Invalid)
    );
    assert!(set.resolve(&id("test:one")).is_ok());
    assert!(set.resolve(&id("test:plain")).is_ok());
}

/// A screen draw as the game queues it (`WorldGeometry::pipeline_screen`): corners for the
/// renderer to place, texture coordinates 0 to 1 from the top left, white.
fn screen() -> [PipelineVertex; 4] {
    [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]].map(|uv| PipelineVertex {
        pos: [0.0; 3],
        uv,
        color: !0,
    })
}

/// A screen draw covers every pixel of the view, in front of the wall 5 blocks ahead though
/// it tests depth, and hands each pixel the ray through its centre: `position - frame.eye`
/// is the ray's direction, in a bobbed view too, the scene distance is the wall's along it,
/// and `uv` runs 0 to 1 from the top left.
#[test]
fn a_screen_draw_covers_the_view_and_hands_each_pixel_its_ray() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // Red and green: the ray's x and y from -1 to 1 as 0 to 1; blue: the scene distance in
    // tens of blocks.
    let ray = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let ray = normalize(input.position - frame.eye);
    return vec4<f32>(ray.xy * 0.5 + 0.5, pipeline_scene_distance(input) / 10.0, 1.0);
}";
    let uv = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(input.uv, 0.0, 1.0);
}";
    let id = |name: &str| Identifier::parse(name).unwrap();
    let registered = [
        RenderPipeline::new(
            id("test:ray"),
            id("test:ray"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .reads_scene_depth(),
        RenderPipeline::new(
            id("test:uv"),
            id("test:uv"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        ),
    ];
    let set = Pipelines::build(&registered, 9, |file| {
        Ok(if file.ends_with("ray.wgsl") { ray } else { uv }.to_owned())
    })
    .unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let vertices = screen();
    let mut drawn = |slot| {
        let runs = [PipelineRun {
            slot,
            stage: 1,
            quads: 1,
            screen: true,
        }];
        let batch = quad_batch(&set, &vertices, &runs);
        render(&gpu, &mut primitives, format, batch, STAGES - 1)
    };

    // The view bob's translation rides in the projection: its rays start off the camera.
    for bob in [Vec3::ZERO, Vec3::new(1.5, 1.0, 0.0)] {
        BOB.set(bob);
        let at = drawn(0);
        let inverse = view_proj().inverse();
        let eye = -bob;
        for y in 0..SIZE {
            for x in 0..SIZE {
                let wall = inverse.project_point3(Vec3::new(
                    (x as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0,
                    1.0 - (y as f32 + 0.5) / SIZE as f32 * 2.0,
                    wall(),
                ));
                let ray = (wall - eye).normalize();
                assert_near(
                    at(x, y),
                    [
                        stored(ray.x * 0.5 + 0.5),
                        stored(ray.y * 0.5 + 0.5),
                        stored(wall.distance(eye) / 10.0),
                        1.0,
                    ],
                    0.004,
                    &format!("pixel ({x}, {y}) with the bob {bob}, its ray {ray}"),
                );
            }
        }
        // The centre looks straight ahead.
        let centre = (inverse.project_point3(Vec3::new(0.0, 0.0, wall())) - eye).normalize();
        assert!(centre.abs_diff_eq(Vec3::NEG_Z, 1e-5), "{centre}");
    }
    BOB.set(Vec3::ZERO);

    let at = drawn(1);
    let half = 0.5 / SIZE as f32;
    assert_near(
        at(0, 0),
        [stored(half), stored(half), 0.0, 1.0],
        0.004,
        "top left",
    );
    assert_near(
        at(SIZE - 1, SIZE - 1),
        [stored(1.0 - half), stored(1.0 - half), 0.0, 1.0],
        0.004,
        "bottom right",
    );
}

/// Where a quad 6000 blocks away is cut by the far plane (512 blocks here), a screen draw
/// that reaches as far along its rays still draws: it lies on the near plane.
#[test]
fn a_screen_draw_is_not_cut_by_the_far_plane() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // Green where the opaque world is farther than 6000 blocks along the ray: over the sky.
    let far = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let reached = pipeline_scene_distance(input) > 6000.0;
    return vec4<f32>(0.0, select(0.0, 1.0, reached), 0.0, input.color.a);
}";
    let id = Identifier::parse("test:p0").unwrap();
    let registered = [RenderPipeline::new(
        id.clone(),
        id,
        PipelineBlend::Translucent,
        WorldDepth::Tested,
    )
    .reads_scene_depth()];
    let set = Pipelines::build(&registered, 4, |_| Ok(far.to_owned())).unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
    let clear = CLEAR as f32;
    let mut drawn = |vertices: &[PipelineVertex], screen: bool| {
        let runs = [PipelineRun {
            slot: 0,
            stage: 1,
            quads: 1,
            screen,
        }];
        let batch = quad_batch(&set, vertices, &runs);
        render_over(&gpu, &mut primitives, format, batch, STAGES - 1, 0.0)(32, 32)
    };
    let quad = quad([0.0, 0.0, 64.0, 64.0], 6000.0, [255; 4]);
    assert_near(
        drawn(&quad, false),
        [clear, clear, clear, 1.0],
        0.004,
        "a quad 6000 blocks away is cut",
    );
    assert_near(
        drawn(&screen(), true),
        [0.0, 1.0, 0.0, 1.0],
        0.004,
        "a screen draw reaching 6000 blocks",
    );
}
