/// A device on `adapter` that draws counts with first instances, if it
/// can. Not Intel's Gen11 and Gen12 Vulkan driver, which gets first
/// instances wrong and is never offered GPU culling (`supported`).
fn device(adapter: &wgpu::Adapter, name: &str) -> Option<(wgpu::Device, wgpu::Queue)> {
    let needed =
        wgpu::Features::MULTI_DRAW_INDIRECT_COUNT | wgpu::Features::INDIRECT_FIRST_INSTANCE;
    let optional = adapter.features()
        & (wgpu::Features::SUBGROUP
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
            | wgpu::Features::SHADER_EARLY_DEPTH_TEST);
    if !adapter.features().contains(needed)
        || super::super::flat::is_broken_intel_vulkan(&adapter.get_info())
    {
        return None;
    }
    eprintln!("GPU culling on {} ({name})", adapter.get_info().name);
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: needed | optional,
        ..Default::default()
    }))
    .ok()
}

/// `test` on each device here that draws counts with first instances
/// (`test_gpu::each_adapter`).
fn on_each_device(mut test: impl FnMut(&wgpu::Device, &Queue)) {
    let mut tested = false;
    for (adapter, name) in test_gpu::each_adapter() {
        if let Some((device, queue)) = device(&adapter, name) {
            test(&device, &Queue::new(queue, false));
            tested = true;
        }
    }
    if !tested {
        test_gpu::skip_or_fail("no GPU with indirect count draws");
    }
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer, bytes: u64) -> Vec<u32> {
    let (tx, rx) = std::sync::mpsc::channel();
    wgpu::util::DownloadBuffer::read_buffer(device, queue, &buffer.slice(..bytes), move |result| {
        tx.send(result.unwrap().to_vec()).unwrap()
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    bytemuck::pod_collect_to_vec(&rx.recv().unwrap())
}

/// The pass draws exactly what its CPU reference (`keeps`, and cave
/// culling's `Reach::contains`) keeps: a draw of each run of its solid
/// quads that can face the eye, the runs a CPU frame draws
/// (`facing_runs`), or of all of them where a frame has no eye, from its
/// page and the run's first vertex, with the instance the CPU path gives a
/// whole section, every page's draws in id order and each section's in its
/// runs' order. Its buckets by facing side are drawn at random; one case
/// puts the camera on a section's corner, its eye a subnormal float past it
/// along x and on +0 and -0 along y and z, with a quad in each of its side
/// buckets and every threshold 0: a CPU frame draws the +X one alone, and
/// so must a GPU, including one that flushes subnormal floats or compares a
/// bucket's keys loosely. One table serves
/// every case, changed between them as sections come, go and move (ids
/// reused, records written as updates and whole), cleared once as for
/// another world, and kept through a frame the CPU draws; in frusta of every
/// shape, one with a plane that is not finite, with boxes of every kind,
/// and from cameras near the world's origin and 20 million blocks out. Most
/// cases have a cave-culling graph, its box as wide as the walk's,
/// narrower, or a column wider, full height or clamped, its sky band
/// reached or not: the pass reads the copy it holds when a frame brings the
/// same graph (once through a bind group made anew), sends a new one after
/// a frame the CPU draws, and makes its copy anew for one too large for its
/// room. A fifth of the sections fade, flagged anew before each case
/// (`FADING`, sent as updates or with the whole table): the pass leaves
/// them to the CPU.
#[test]
fn the_gpu_draws_what_the_integer_test_keeps() {
    let _gpu = test_gpu::lock();
    on_each_device(draws_match);
}

fn permuted_scan(device: &wgpu::Device, test: Option<OcclusionTest<'_>>) -> Option<GpuCulling> {
    // Model a GPU with adjacent local invocation IDs exchanged within
    // each subgroup. All 256 blocks still participate, in a different
    // order from the hardware lanes. The draw order must stay the same.
    let swap =
        |source: &str| source.replace("scan_page(group.x, lane,", "scan_page(group.x, lane ^ 1u,");
    GpuCulling::create_with_shaders(device, test, &swap(CULLING_SHADER), &swap(OCCLUSION_SHADER))
}

fn draws_match(device: &wgpu::Device, queue: &Queue) {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    // The flags have their own sequence: the cases are otherwise as before.
    let mut flags = Rng(0x9E37_79B9_7F4A_7C15);
    // So have the sections' buckets and whether a frame has an eye.
    let mut shapes = Rng(0x3C6E_F372_FE94_F82B);
    let (min_y, height) = (-64, 24);
    let mut gpu = permuted_scan(device, None).expect("the pass");
    let mut uploads = Uploads::new(device);
    let mut held: BTreeMap<u32, (Placed, Sides)> = BTreeMap::new();
    // Fading sections the frustum and the graph keep, left to the CPU.
    let (mut camera, mut compared, mut culled, mut faded) = (DVec3::ZERO, 0, 0, 0);
    let mut words = Vec::new();
    // Cave culling's graph while a case has one (its generation, from x and
    // z, radius, height and whether its search reached the sky) and its bits.
    let (mut graph, mut bits) = (None, Vec::new());
    // Sections the frustum keeps with a graph, those it leaves out, and
    // those above its box it leaves out and keeps.
    let (mut graphed, mut unreached, mut band) = (0, 0, [0; 2]);
    // Sections drawn from an eye, those with a bucket left out, those in
    // three runs or more; the record at the section's edge, and whether it
    // was drawn.
    let (mut eyed, mut hidden, mut several) = (0, 0, 0);
    let (mut edge, mut edge_drawn) = (None, false);
    // Timed in detail as the renderer does: the commands, and so the draws, stay the same.
    let mut timing = PassTiming::new(device, queue);
    if let Some(t) = &mut timing {
        t.set_detail(true);
    }
    for case in 0..25 {
        let radius = [2, 5, 9][case % 3];
        let at_edge = case == 24;
        // Case 4 looks from case 3's camera, 20 million blocks out, while
        // every section moves and none comes: the whole table is written
        // though it keeps its room. Cases 11 and 18 look from the camera of
        // the case before, whose graph they keep. Case 24's is on a
        // section's corner, its eye a subnormal float past it along x and
        // on it along y and z.
        if !matches!(case, 4 | 11 | 18) {
            let far = |axis| if case % 4 == axis { 10_000.0 } else { 1.0 };
            camera = DVec3::new(
                f64::from(rng.range(-2_000, 2_000)) * far(3) + f64::from(rng.unit()),
                f64::from(rng.range(-60, 300)) + f64::from(rng.unit()),
                f64::from(rng.range(-2_000, 2_000)) * far(1) + f64::from(rng.unit()),
            );
        }
        if at_edge {
            camera.x = (camera.x / 16.0).floor() * 16.0;
            camera.y = f64::from(min_y + 16 * 3);
            camera.z = (camera.z / 16.0).floor() * 16.0;
        }
        let (mut frustum, center) = view(&mut rng);
        if case == 9 {
            let mut planes = frustum.planes();
            planes[rng.below(6) as usize] = Vec4::NAN;
            frustum = Frustum::new(planes);
        }
        // The eye in two cases of three, the view's own (`projection_center`).
        let eye = if at_edge {
            Some(Vec3::new(f32::from_bits(1), 0.0, -0.0))
        } else {
            (shapes.below(3) > 0).then_some(center)
        };
        let (cx, cz) = resident::camera_column(camera);
        // None in a quarter of the cases (cave culling off). Else around the
        // camera's column, as wide as the walk's search (the distance and 2)
        // or anything from 1 column to past the distance, full height or
        // clamped as over low ground, its sky band reached in half the cases,
        // three quarters of its cells reached. Cases 11 and 18 bring the
        // graph of the case before: the pass reads the copy it holds, 18
        // through a bind group made anew. Case 7's is new and comes first with
        // a frame the CPU draws; case 20's, 131 KB, is past the copy's room.
        if !matches!(case, 11 | 18) {
            let given = matches!(case, 4 | 7 | 10 | 17 | 20) || rng.below(4) != 0;
            graph = given.then(|| {
                let span = match case {
                    20 => 100,
                    _ if rng.below(2) == 0 => radius + 2,
                    _ => rng.range(1, radius + 3),
                };
                let rows = if case % 4 < 2 && case != 20 {
                    rng.range(3, 8)
                } else {
                    height + 2
                };
                let cells = ((2 * span + 1).pow(2) * rows) as usize;
                bits.clear();
                bits.extend((0..cells.div_ceil(32)).map(|_| rng.bits() as u32 | rng.bits() as u32));
                let from = (cx + rng.range(-1, 1), cz + rng.range(-1, 1));
                (rng.bits(), from, span, rows, case % 8 < 4)
            });
        }
        // Cave culling off at the edge: its section is drawn whatever a graph says.
        let graph_given = graph.filter(|_| !at_edge);
        let reach = graph_given.map(|(generation, from, span, rows, sky_reached)| Reach {
            generation,
            from_x: from.0,
            from_z: from.1,
            radius: span,
            y0: -1,
            height: rows,
            sections: height,
            sky_reached,
            bits: &bits,
        });
        if case == 12 {
            // Another world.
            gpu.records.clear();
            held.clear();
        }
        // A third of the sections go and a sixth move, some to pages
        // past the last.
        let mut ids: Vec<u32> = held.keys().copied().collect();
        for _ in 0..ids.len() / 3 {
            let id = ids.swap_remove(rng.below(ids.len() as u32) as usize);
            gpu.records.remove(id);
            held.remove(&id);
        }
        let mut moves = ids.len() / 6;
        while !ids.is_empty() && (moves > 0 || (case == 4 && !gpu.records.all_dirty)) {
            moves = moves.saturating_sub(1);
            let id = ids[rng.below(ids.len() as u32) as usize];
            let (page, start) = (rng.below(6), u64::from(rng.below(40_000)) * 256);
            gpu.records.relocate(id, page, start);
            let (placed, _) = held.get_mut(&id).expect("a live id");
            (placed.1, placed.2) = (page, start);
        }
        // New sections around the camera, within the distance and past it.
        let place = |gpu: &mut GpuCulling,
                     held: &mut BTreeMap<u32, (Placed, Sides)>,
                     rng: &mut Rng,
                     shapes: &mut Rng| {
            let near = |rng: &mut Rng| rng.range(-radius - 3, radius + 3);
            let key = (cx + near(rng), rng.range(0, height - 1), cz + near(rng));
            let (page, start) = (rng.below(3), u64::from(rng.below(40_000)) * 256);
            let quads = 1 + rng.below(2_000);
            let boxed = rounded_box(bounds(rng));
            let sides = sides_of(shapes, quads);
            let record = Record::new(key, page, start, quads, boxed).facing(&sides);
            let id = gpu.records.insert(record);
            let placed = (key, page, start, quads, boxed, false);
            assert!(held.insert(id, (placed, sides)).is_none(), "id {id} twice");
        };
        let new = if case == 4 { 0 } else { 3_000 };
        for _ in 0..new {
            place(&mut gpu, &mut held, &mut rng, &mut shapes);
        }
        let room = gpu.sections.bytes;
        if case == 18 {
            // Past the table's room: it grows, and is written whole.
            while u64::from(gpu.records.ids()) * Record::BYTES <= room {
                place(&mut gpu, &mut held, &mut rng, &mut shapes);
            }
        }
        // A fifth of the sections fade: the flags that change go up as
        // updates, or with the whole table (cases 4 and 18), and through
        // case 7's frame the CPU draws.
        for (&id, (placed, _)) in held.iter_mut() {
            placed.5 = flags.below(5) == 0;
            gpu.records.set_fading(id, placed.5);
        }
        if at_edge {
            // A section at the camera with a quad in each side bucket, each
            // threshold 0: the eye is a subnormal float past +X's, on +Z's,
            // +Y's, -Z's and -Y's, and behind -X's, so only +X's is drawn.
            let ends = [1, 1, 2, 2, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6];
            let planes = [1.0, 1.0, 0.0, 1.0, -1.0, -1.0, -1.0].map(|p| p / 16.0);
            let sides = Sides::from_parts(ends, false, true, planes);
            let key = (cx, 3, cz);
            let record = Record::new(key, 0, 0, 6, UNBOUNDED).facing(&sides);
            let id = gpu.records.insert(record);
            let placed = (key, 0, 0, 6, UNBOUNDED, false);
            assert!(held.insert(id, (placed, sides)).is_none(), "id {id} twice");
            edge = Some(id);
        }
        let whole = gpu.records.all_dirty;
        if let Some(t) = &mut timing {
            t.begin(device, queue);
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let input = FrameInputs::new(camera, min_y, height, radius, &frustum)
            .with_reach(reach)
            .with_eye(eye)
            .with_occlude(false);
        if case == 7 {
            // Planes past the integers: the CPU draws that frame, nothing is
            // written, and the records that changed wait for the next.
            let up = input.with_camera(camera + DVec3::Y * 2.0e7);
            let prepared = gpu.prepare(device, queue, &mut uploads, &mut encoder, &up, None);
            assert_eq!(prepared, Prepared::Cpu, "case 7");
            assert!(gpu.records.all_dirty || !gpu.records.dirty.is_empty());
        }
        let prepared = gpu.prepare(
            device,
            queue,
            &mut uploads,
            &mut encoder,
            &input,
            timing.as_mut(),
        );
        assert_eq!(prepared, Prepared::Gpu, "case {case}");
        match case {
            4 => assert!(
                whole && gpu.sections.bytes == room,
                "case 4: in place, whole"
            ),
            18 => assert!(gpu.sections.bytes > room, "case 18: the table grows"),
            20 => assert!(gpu.reach.bytes > 1 << 16, "case 20: the graph's copy grows"),
            _ => {}
        }
        let mut params = tables(&input, &mut words).expect("the planes fit");
        params.pages = gpu.pass_pages;
        let (mut expected, mut kept_sections) = (Vec::new(), 0);
        for (&id, &((key, page, start, quads, boxed, fading), sides)) in &held {
            let record = Record::new(key, page, start, quads, boxed).facing(&sides);
            let kept = keeps(&params, &words, &record.fading(fading));
            let reached = reach.is_none_or(|r| r.contains(key));
            // In view, but fading: the CPU's.
            faded += usize::from(fading && reached && keeps(&params, &words, &record));
            if kept && let Some(r) = reach {
                graphed += 1;
                unreached += usize::from(!reached);
                // Above the box, over its columns: the sky band.
                let over =
                    (key.0 - r.from_x).abs() <= r.radius && (key.2 - r.from_z).abs() <= r.radius;
                if over && key.1 >= r.y0 + r.height {
                    band[usize::from(reached)] += 1;
                }
            }
            if kept && reached {
                let origin = resident::origin(key, min_y, camera).as_vec3();
                let instance = super::super::section_instance(origin.to_array(), 0, 1.0);
                let instance = instance.map(f32::to_bits);
                // A draw per run of it the CPU frame draws, from the run's
                // first vertex.
                let (mut runs, mut drawn) = (0, 0);
                super::super::facing_runs(&sides, eye, origin.to_array(), |first, count| {
                    expected.push((page, start as u32 + first * 4, count * 6, instance));
                    runs += 1;
                    drawn += count;
                });
                kept_sections += 1;
                if eye.is_some() {
                    eyed += 1;
                    hidden += usize::from(drawn < quads);
                    several += usize::from(runs >= 3);
                }
                if Some(id) == edge {
                    assert_eq!((runs, drawn), (1, 1), "case {case}: the bucket at the edge");
                    edge_drawn = true;
                }
            } else if !fading && in_view_distance((cx, cz), radius, key.0, key.2) {
                culled += 1;
            }
        }
        gpu.dispatch(&mut encoder, timing.as_mut());
        // Its statistics come back with a CPU part of the case's own.
        let cpu = [case * 7, case * 3, case];
        gpu.copy_stats(&mut encoder, case as u64, cpu);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        if let Some(t) = &mut timing {
            t.submitted(queue);
        }
        gpu.submitted().expect("a readback free")();
        let pages = u64::from(gpu.pass_pages);
        let counts = read(device, queue, &gpu.counts.buffer, (STATS + pages) * 4);
        let draws = read(device, queue, &gpu.draws.buffer, gpu.draws.bytes);
        let origins = read(device, queue, &gpu.origins.buffer, u64::from(gpu.ids) * 16);
        let mut got = Vec::new();
        let band_of = |key: (i32, i32, i32)| -> u32 {
            let dx = (key.0 - params.cam_x).abs();
            let dz = (key.2 - params.cam_z).abs();
            let d2 = (dx * dx + dz * dz) as u32;
            match d2 {
                0..16 => 0,
                16..64 => 1,
                64..256 => 2,
                _ => 3,
            }
        };
        for &(page, first, size) in &gpu.pages {
            let count = counts[(STATS + u64::from(page)) as usize];
            assert!(
                count <= size,
                "case {case}, page {page}: {count} draws, room {size}"
            );
            let mut last = None;
            for d in draws[first as usize * 5..][..count as usize * 5].chunks(5) {
                // Front-to-back by distance band, then id order and each
                // section's runs' order.
                let key = held[&d[4]].0.0;
                let key_order = (band_of(key), d[4], d[3]);
                assert!(
                    last < Some(key_order),
                    "case {case}, page {page}: out of order ({last:?} vs {key_order:?})"
                );
                last = Some(key_order);
                assert_eq!([d[1], d[2]], [1, 0], "case {case}: one instance, index 0");
                let instance = &origins[d[4] as usize * 4..][..4];
                let instance: [u32; 4] = instance.try_into().unwrap();
                got.push((page, d[3], d[0], instance));
            }
        }
        let draw_count = expected.len() as u32;
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got.len(), expected.len(), "case {case}: draws");
        assert_eq!(got, expected, "case {case}");
        assert_eq!(
            counts[..2],
            [kept_sections, draw_count],
            "case {case}: sections kept, draws"
        );
        // The reads above waited for the GPU.
        let (kept, drawn) = (kept_sections as usize, draw_count as usize);
        assert_eq!(
            gpu.collect(device),
            Some((case as u64, [cpu[0] + kept, cpu[1] + drawn, cpu[2]])),
            "case {case}: statistics"
        );
        compared += kept_sections as usize;
    }
    // Not a comparison of empty lists, nor of a test that keeps everything.
    // The graphs leave out a real share of what the frustum keeps, and their
    // sky band keeps sections above a box in some cases and not in others.
    // The flags leave out about a fifth of what they would keep. From an eye,
    // most sections have a bucket left out and some take three draws or
    // more, and the bucket at the section's edge is drawn.
    assert!(compared > 2_000, "{compared} sections drawn");
    assert!(
        hidden * 2 > eyed && several * 50 > eyed,
        "of {eyed} from an eye, {hidden} with a bucket left out, {several} in three runs"
    );
    assert!(edge_drawn, "the bucket at the section's edge");
    if let Some(t) = &timing {
        let parts = t.part_medians();
        let names = |pass: &str| {
            let parts = parts.iter().find(|p| p.0 == pass)?;
            Some(parts.1.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())
        };
        assert_eq!(
            names("GPU culling"),
            Some(vec!["apply", "cull", "scan", "scatter"]),
            "{parts:?}"
        );
    }
    assert!(culled > 2_000, "{culled} within the distance left out");
    assert!(faded * 10 > compared, "{faded} fading of {compared} drawn");
    assert!(
        unreached * 10 > graphed && unreached < graphed,
        "{unreached} of {graphed} in view unreached"
    );
    assert!(
        band[0] > 0 && band[1] > 0,
        "the sky band left out and kept {band:?}"
    );
}

/// Detail times both phases and the uploads and leaves counts and draws as an untimed frame's.
#[test]
fn detail_times_both_phases_and_leaves_the_draws_alone() {
    let _gpu = test_gpu::lock();
    let mut timed = false;
    on_each_device(|device, queue| {
        let mut rng = Rng(0x1F83_D9AB_FB41_BD6B);
        let (frustum, _) = view(&mut rng);
        let records: Vec<Record> = (0..400)
            .map(|i| {
                let key = (rng.range(-6, 6), rng.range(0, 23), rng.range(-6, 6));
                Record::new(
                    key,
                    i % 3,
                    u64::from(i) * 1024,
                    1 + rng.below(500),
                    UNBOUNDED,
                )
            })
            .collect();
        let mut timing = PassTiming::new(device, queue);
        let early = device
            .features()
            .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST);
        let Some(t) = timing.as_mut().filter(|_| early) else {
            eprintln!("no timestamps or early depth test: skipped");
            return;
        };
        timed = true;
        t.set_detail(true);
        let run = |timing: &mut Option<PassTiming>| {
            let mut gpu =
                GpuCulling::new(device, Some(wgpu::TextureFormat::Rgba8Unorm)).expect("the pass");
            let mut uploads = Uploads::new(device);
            for r in &records {
                gpu.records.insert(*r);
            }
            let mut out = Vec::new();
            for frame in 0..12 {
                if let Some(t) = timing {
                    t.begin(device, queue);
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                let input = FrameInputs::new(DVec3::new(0.5, 70.0, 0.5), -64, 24, 5, &frustum)
                    .with_occlude(true);
                let prepared = gpu.prepare(
                    device,
                    queue,
                    &mut uploads,
                    &mut encoder,
                    &input,
                    timing.as_mut(),
                );
                assert_eq!(prepared, Prepared::Gpu, "frame {frame}");
                assert!(gpu.occluding(), "frame {frame}: phase 2 runs");
                gpu.dispatch(&mut encoder, timing.as_mut());
                gpu.compact(&mut encoder, timing.as_mut());
                uploads.finish(&encoder);
                queue.submit([encoder.finish()]);
                if let Some(t) = timing {
                    t.submitted(queue);
                }
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let pages = u64::from(gpu.pass_pages);
                out.push((
                    read(device, queue, &gpu.counts.buffer, (STATS + 2 * pages) * 4),
                    read(device, queue, &gpu.draws.buffer, gpu.draws.bytes),
                ));
            }
            out
        };
        let timed = run(&mut timing);
        let plain = run(&mut None);
        assert_eq!(timed, plain, "detail changes what is drawn");
        let t = timing.as_ref().expect("the timer");
        let parts = t.part_medians();
        let names = |pass: &str| {
            let parts = parts.iter().find(|p| p.0 == pass)?;
            Some(parts.1.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())
        };
        assert_eq!(
            names("GPU culling"),
            Some(vec!["apply", "cull", "scan", "scatter"]),
            "{parts:?}"
        );
        assert_eq!(
            names("GPU culling phase 2"),
            Some(vec!["count2", "scan2", "scatter2"]),
            "{parts:?}"
        );
        // The uploads are a pass of their own, never a part of one.
        assert_eq!(names("GPU culling uploads"), None, "{parts:?}");
        let passes = t.medians();
        assert_eq!(
            passes.iter().any(|p| p.0 == "GPU culling uploads"),
            t.detail_support().encoder_stamps,
            "{passes:?}"
        );
    });
    test_gpu::require_any_tested(timed, "no GPU with timestamps and early depth test");
}

/// The statistics come back with their frame, in place and from the submit
/// thread, submitted as gfx.rs submits frames (`submit_later`, or in place
/// with its `after` handed back): three frames on their way fill the ring, a
/// fourth's are skipped, `collect` takes in the newest; and a readback whose
/// buffer the device lost after its mapping goes `FAILED`, never copied into
/// or unmapped again (as `timing::GpuTimer`'s), so the statistics stop.
#[test]
fn the_statistics_come_back_with_their_frame() {
    let _gpu = test_gpu::lock();
    use super::super::submit::{AfterSubmit, Job};
    on_each_device(|device, queue| {
        for threaded in [false, true] {
            let queue = Queue::new((**queue).clone(), threaded);
            let mut gpu = GpuCulling::new(device, None).expect("the pass");
            // As if the pass kept 5 sections and drew 7 times.
            queue.write_buffer(&gpu.counts.buffer, 0, bytemuck::cast_slice(&[5_u32, 7]));
            // Whether the frame's statistics went out.
            let frame = |gpu: &mut GpuCulling, f: u64| {
                let mut encoder = device.create_command_encoder(&Default::default());
                gpu.copy_stats(&mut encoder, f, [f as usize, 10, 3]);
                let after = gpu.submitted().map(|g| Box::new(g) as AfterSubmit);
                let sent = after.is_some();
                let job = Job {
                    head: Vec::new(),
                    encoder,
                    surface: None,
                    after,
                };
                if let Err(back) = queue.submit_later(job) {
                    queue.submit([back.encoder.finish()]);
                    if let Some(read) = back.after {
                        read();
                    }
                }
                sent
            };
            let landed = |gpu: &mut GpuCulling| {
                queue.landed();
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                gpu.collect(device)
            };
            for f in 1..=3 {
                assert!(frame(&mut gpu, f), "frame {f}, threaded {threaded}");
            }
            assert!(!frame(&mut gpu, 4), "a full ring, threaded {threaded}");
            assert_eq!(landed(&mut gpu), Some((3, [3 + 5, 10 + 7, 3])));
            assert_eq!(gpu.collect(device), None);
            assert!(frame(&mut gpu, 5));
            assert_eq!(landed(&mut gpu), Some((5, [5 + 5, 10 + 7, 3])));
            // Frame 6's buffer destroyed after its mapping (#6320).
            let lost = gpu.next;
            assert!(frame(&mut gpu, 6));
            queue.landed();
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            gpu.readbacks[lost].buffer.destroy();
            assert_eq!(gpu.collect(device), None);
            for f in 7..=12 {
                let sent = frame(&mut gpu, f);
                let back = landed(&mut gpu);
                let state = gpu.readbacks[lost].state.load(Ordering::Acquire);
                assert_eq!(state, FAILED, "frame {f}, threaded {threaded}");
                // The two other readbacks, then none.
                assert_eq!(sent, f <= 8, "frame {f}, threaded {threaded}");
                assert_eq!(back.is_some(), f <= 8, "frame {f}, threaded {threaded}");
            }
        }
    });
}

/// `draw`'s count draws draw what the pass kept, page by page: each kept
/// section's quads from its own range, all of them without an eye and those
/// of its runs that can face one with it, with its own origin, which the
/// draw's first instance picks out of the instance-rate origins (on DirectX
/// 12 too, where no count draw's first instance reaches `instance_index`),
/// and nothing past a page's count, though its region still holds the frame
/// before's longer list. Nor the sections that went since, the table's last
/// among them. Drawn through the terrain's vertex layouts, each quad writes
/// its origin's bits to a pixel of its own; a quad turned away leaves its
/// pixel clear.
#[test]
fn the_count_draws_draw_each_kept_section_with_its_origin() {
    let _gpu = test_gpu::lock();
    on_each_device(draws_land);
}

/// `draws_land`'s shaders: a quad's corners put it on its pixel, which
/// gets the bits of the origin it is drawn with.
const ORIGINS: &str = "
struct Quad {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) origin: vec4<u32>,
}
@vertex fn vs(@location(0) position: vec3<f32>, @location(5) origin: vec4<f32>) -> Quad {
    return Quad(vec4<f32>(position.xy, 0.0, 1.0), bitcast<vec4<u32>>(origin));
}
@fragment fn fs(quad: Quad) -> @location(0) vec4<u32> {
    return quad.origin;
}
";

fn draws_land(device: &wgpu::Device, queue: &Queue) {
    use crate::mesher::TerrainVertex;
    // Section i's quad q covers pixel (4 * (i % 16) + q, i / 16). The
    // sections take turns on pages 0, 1 and 3, a grain each: page 2 has none.
    const SECTIONS: u32 = 192;
    let (width, height) = (64, SECTIONS / 16);
    let stride = std::mem::size_of::<TerrainVertex>() as u64;
    let grain = super::super::arena::GRAIN;
    let mut arena = Arena::new(device, stride, grain, false);
    for _ in 0..4 {
        assert!(arena.open_page(device, u64::from(SECTIONS / 3) * grain));
    }
    let mut gpu = GpuCulling::new(device, None).expect("the pass");
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // The sections' buckets by facing side have their own sequence.
    let mut shapes = Rng(0xA54F_F53A_5F1D_36F1);
    let (radius, min_y, levels) = (4, -64, 24);
    let corner = |x: u32, y: u32| TerrainVertex {
        pos: [
            x as f32 / width as f32 * 2.0 - 1.0,
            1.0 - y as f32 / height as f32 * 2.0,
            0.0,
        ],
        ..bytemuck::Zeroable::zeroed()
    };
    let mut sections = Vec::new();
    for i in 0..SECTIONS {
        let (page, start) = ([0, 1, 3][i as usize % 3], u64::from(i / 3) * grain);
        let quads = 1 + rng.below(4);
        let (x, y) = (4 * (i % 16), i / 16);
        let vertices: Vec<_> = (x..x + quads)
            .flat_map(|x| [(x, y), (x + 1, y), (x + 1, y + 1), (x, y + 1)])
            .map(|(x, y)| corner(x, y))
            .collect();
        let bytes = bytemuck::cast_slice(&vertices);
        queue.write_buffer(arena.buffer(page), start * stride, bytes);
        let near = |rng: &mut Rng| rng.range(-radius, radius);
        let key = (near(&mut rng), rng.range(0, levels - 1), near(&mut rng));
        let sides = sides_of(&mut shapes, quads);
        let record = Record::new(key, page, start, quads, rounded_box(bounds(&mut rng)));
        let record = record.facing(&sides);
        gpu.records.insert(record);
        sections.push((key, sides, record));
    }
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(ORIGINS.into()),
    });
    let origins = wgpu::vertex_attr_array![5 => Float32x4];
    let buffers = [
        Some(wgpu::VertexBufferLayout {
            array_stride: stride,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &super::super::TERRAIN_ATTRIBUTES,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &origins,
        }),
    ];
    let format = wgpu::TextureFormat::Rgba32Uint;
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            buffers: &buffers,
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&Default::default());
    let pixels = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(width * height) * 16,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let indices = super::super::Renderer::quad_indices(device, 4).expect("quad indices");
    let mut uploads = Uploads::new(device);
    // The first frame's planes reject nothing: it keeps every section within
    // the distance, and draws all their quads. The second, from another
    // camera in the same column, keeps those in its view: fewer, and draws
    // those of their quads that can face its eye.
    let all = Frustum::new([Vec4::W; 6]);
    let lens = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let (ahead, eye) = through(lens * crate::camera::view_matrix(0.0, 0.0));
    let frames = [
        (DVec3::new(8.375, 70.625, 3.125), &all, None),
        (DVec3::new(2.75, -3.5, 13.875), &ahead, Some(eye)),
    ];
    let (mut words, mut before) = (Vec::new(), usize::MAX);
    for (frame, (camera, frustum, eye)) in frames.into_iter().enumerate() {
        if frame == 1 {
            // Every fifth section goes before the second frame, and the last 20,
            // which the table's end leaves: the GPU still holds what the first
            // frame drew of them.
            for (id, section) in sections.iter_mut().enumerate() {
                if id % 5 == 0 || id >= SECTIONS as usize - 20 {
                    gpu.records.remove(id as u32);
                    section.2 = Record::FREE;
                }
            }
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let input = FrameInputs::new(camera, min_y, levels, radius, frustum).with_eye(eye);
        let prepared = gpu.prepare(device, queue, &mut uploads, &mut encoder, &input, None);
        assert_eq!(prepared, Prepared::Gpu, "frame {frame}");
        let mut params = tables(&input, &mut words).expect("the planes fit");
        params.pages = gpu.pass_pages;
        let mut expected = vec![[0; 4]; (width * height) as usize];
        let (mut kept, mut hidden) = (0, 0);
        for (i, &(key, sides, record)) in sections.iter().enumerate() {
            if keeps(&params, &words, &record) {
                let origin = resident::origin(key, min_y, camera).as_vec3();
                let instance = super::super::section_instance(origin.to_array(), 0, 1.0);
                let at = i / 16 * width as usize + 4 * (i % 16);
                hidden += sides.quads();
                super::super::facing_runs(&sides, eye, origin.to_array(), |first, count| {
                    let first = at + first as usize;
                    expected[first..first + count as usize].fill(instance.map(f32::to_bits));
                    hidden -= count;
                });
                kept += 1;
            }
        }
        assert!(kept > 0 && kept < before, "frame {frame}: {kept} kept");
        assert_eq!(
            hidden > 0,
            eye.is_some(),
            "frame {frame}: {hidden} quads turned away"
        );
        before = kept;
        gpu.dispatch(&mut encoder, None);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        gpu.draw(&mut pass, &arena, |_| None, 0, None);
        drop(pass);
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &pixels,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 16),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let got = read(device, queue, &pixels, pixels.size());
        let row = width as usize;
        for (p, (got, want)) in got.chunks(4).zip(&expected).enumerate() {
            let (i, q) = (p / row * 16 + p % row / 4, p % 4);
            assert_eq!(got, want, "frame {frame}, section {i}, quad {q}");
        }
    }
}

/// A world that left gives its memory back (#19332): `release` returns the buffers the
/// pass grew to the sizes `new` made, leaves the records, fades and per-frame lists
/// empty, and the pass takes a record again afterwards.
#[test]
fn a_world_that_left_gives_its_buffers_back() {
    let _gpu = test_gpu::lock();
    on_each_device(|device, _queue| {
        let mut gpu = GpuCulling::new(device, None).expect("the pass");
        let (sections, updates) = (gpu.sections.bytes, gpu.updates.bytes);
        // A world's peak: buffers grown past the sizes they were made at.
        assert_eq!(gpu.sections.reserve(device, sections * 8), Some(true));
        assert_eq!(gpu.updates.reserve(device, updates * 8), Some(true));
        let end = std::time::Instant::now();
        gpu.records.insert(Record::new((1, 2, 3), 0, 0, 4, 0));
        gpu.fades.push(end, (1, 2, 3));
        gpu.pages.push((0, 0, 4));
        gpu.words.extend([0, 4]);
        gpu.release(device);
        assert_eq!(gpu.sections.bytes, sections, "the sections' buffer's size");
        assert_eq!(gpu.updates.bytes, updates, "the updates' buffer's size");
        assert_eq!(gpu.records.ids(), 0, "no records");
        assert!(gpu.fades.due.is_empty(), "no fades");
        assert!(
            gpu.pages.is_empty() && gpu.words.is_empty(),
            "no per-frame lists"
        );
        // The next world's sections take ids from the start again.
        assert_eq!(gpu.records.insert(Record::new((0, 0, 0), 0, 0, 4, 0)), 0);
    });
}

#[test]
fn non_subgroup_fallback_shader_validates() {
    for src in [
        with_subgroups(CULLING_SHADER, false),
        with_subgroups(&[CULLING_SHADER, OCCLUSION_SHADER].concat(), false),
    ] {
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
    }
}

#[test]
fn subgroup_shader_validates() {
    for src in [
        with_subgroups(CULLING_SHADER, true),
        with_subgroups(&[CULLING_SHADER, OCCLUSION_SHADER].concat(), true),
    ] {
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::SUBGROUP,
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));

        for ep in module
            .entry_points
            .iter()
            .filter(|ep| ep.stage == naga::ShaderStage::Compute)
        {
            let stage = ep.stage;
            let entry_name = &ep.name;

            check_compute_entry(
                &module,
                &info,
                entry_name,
                &naga::back::hlsl::Options {
                    shader_model: naga::back::hlsl::ShaderModel::V6_0,
                    ..Default::default()
                },
            );

            let spv = naga::back::spv::write_vec(
                &module,
                &info,
                &naga::back::spv::Options::default(),
                Some(&naga::back::spv::PipelineOptions {
                    shader_stage: stage,
                    entry_point: entry_name.clone(),
                }),
            )
            .unwrap_or_else(|e| panic!("{entry_name} SPIR-V: {e}"));
            assert!(!spv.is_empty());
        }
    }
}
