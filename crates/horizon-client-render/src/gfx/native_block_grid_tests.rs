//! `blocks = true` (#25548): a `[[before_world]]` pass and a post pass read the blocks around the
//! camera through `block_at`, as the renderer binds them (bindings 85 and 86), from a grid the
//! game feeds (`BlockGrid::update`), and a pack whose files name none has no grid.
use super::super::super::native_pack::NativePack;
use super::material_tests::{built, device};
use super::trace_tests::World;
use crate::chunk::Chunk;
use crate::chunk_map::ChunkMap;
use crate::gfx::block_grid::word;
use horizon_items::blocks::Fluid;
use std::sync::Arc;

const MANIFEST: &str = "blocks = true\n[[resource]]\nname = \"r\"\nbuffer = 16\nelement = \"u32\"\n\
                        keep = \"view\"\n[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\n\
                        workgroup = [1, 1, 1]\nwrites = [\"r\"]\n[[post]]\nfile = \"p.wgsl\"\n\
                        reads = [\"r\"]\n";
/// The block under the camera's fluid amount, into `r`.
const BEFORE_WORLD: &str = "fn compute(input: ComputeInput) {\n    \
                            r[0] = block_at(block_cell(vec3<f32>(0.0, -1.0, 0.0))).fluid_level;\n}\n";
/// Red the block under the camera's material / 8, green what the `[[before_world]]` pass read
/// / 8, blue whether it is filled and water.
const POST: &str = "fn post(input: PostInput) -> vec4<f32> {\n    \
                    let b = block_at(block_cell(vec3<f32>(0.0, -1.0, 0.0)));\n    \
                    let wet = b.filled && b.fluid == BLOCK_FLUID_WATER;\n    \
                    return vec4<f32>(f32(b.material) / 8.0, f32(r[0]) / 8.0, f32(wet), 1.0);\n}\n";

/// Frame 1 of `pack`: its inputs, its `[[before_world]]` passes, then its chain over `world`;
/// the screen's first pixel.
fn frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    world: &World,
    pack: &mut NativePack,
) -> [u8; 4] {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut inputs = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    inputs.pack.frame_timing = Some(crate::gfx::pack_uniforms::FrameTiming::nth(1, 50.0));
    let display = crate::gfx::output::DisplayValues::SDR;
    pack.write(queue, &inputs, [4, 4], display, None);
    let mut encoder = device.create_command_encoder(&Default::default());
    pack.before_world(device, &mut encoder, None);
    pack.bind_terrain(device, None);
    let view = world.screen.create_view(&Default::default());
    let targets = (
        &world.color,
        &world.depth,
        &pack.frame.surface_view,
        &pack.frame.albedo_view,
        &pack.frame.translucent_surface_view,
    );
    (pack.post).run(device, &mut encoder, targets, &view, [4, 4], None, None);
    let buffer = crate::gfx::copy_frame(device, &mut encoder, &world.screen, [4, 4]);
    queue.submit([encoder.finish()]);
    (buffer.slice(..)).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let pixel = buffer.slice(..).get_mapped_range().unwrap()[..4].try_into();
    pixel.unwrap()
}

/// `want` as the screen shows it (`horizon_encode`), within 1 of `got`.
fn shows(got: [u8; 4], want: [f32; 3]) -> bool {
    let shown = want.map(|v| (v.powf(1.0 / 2.2) * 255.0).round() as u8);
    got.iter().zip(shown).all(|(g, w)| g.abs_diff(w) <= 1)
}

#[test]
fn passes_read_the_blocks_around_the_camera() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let files = [("w.wgsl", BEFORE_WORLD), ("p.wgsl", POST)];
    let (mut pack, _) = built(&device, &queue, None, MANIFEST, &files).unwrap();
    let world = World::new(&device);
    // Before the game feeds it, every cell is air.
    assert!(shows(frame(&device, &queue, &world, &mut pack), [0.0; 3]));
    // State 1: a waterlogged block of material 4, its water at amount 4, under the camera.
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(0, 64, 0, 1);
    let mut chunks = ChunkMap::default();
    chunks.insert((0, 0), Arc::new(chunk));
    let words: Arc<[u32]> = Arc::from([0, word((Fluid::Water, 4), false, 4)]);
    let camera = glam::DVec3::new(0.5, 65.5, 0.5);
    let grid = pack
        .frame
        .block_grid
        .as_mut()
        .expect("the passes read the blocks");
    grid.set_words(words);
    grid.update(&queue, camera, &chunks, (1, 1));
    grid.settle(&queue);
    // The corner of the grid uploaded.
    grid.update(&queue, camera, &chunks, (1, 1));
    let got = frame(&device, &queue, &world, &mut pack);
    assert!(shows(got, [0.5, 0.5, 1.0]), "{got:?}");
    // Another world: the old world's texels stay in the texture until the new one's rebuild
    // lands, but `block_at` reads air meanwhile.
    let grid = pack.frame.block_grid.as_mut().unwrap();
    grid.clear();
    grid.update(&queue, camera, &ChunkMap::default(), (2, 2));
    let got = frame(&device, &queue, &world, &mut pack);
    assert!(shows(got, [0.0; 3]), "{got:?}");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// After a world change, `block_at` reads air even in a cell that is inside the grid and whose
/// texel still holds the old world's block: the guard, not the cell falling outside the grid.
#[test]
fn a_cleared_grid_reads_air_inside_it() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    // The camera at (0.5, 65.5, 0.5) puts the grid's corner at (-64, 0, -64), so the block at
    // (0, 64, 0) is cell (64, 64, 64), named here without `block_cell`.
    let post = "fn post(input: PostInput) -> vec4<f32> {\n    \
                let b = block_at(vec3<i32>(64, 64, 64));\n    \
                return vec4<f32>(f32(b.material) / 8.0, f32(r[0]) / 8.0, f32(b.filled), 1.0);\n}\n";
    let files = [("w.wgsl", BEFORE_WORLD), ("p.wgsl", post)];
    let (mut pack, _) = built(&device, &queue, None, MANIFEST, &files).unwrap();
    let world = World::new(&device);
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(0, 64, 0, 1);
    let mut chunks = ChunkMap::default();
    chunks.insert((0, 0), Arc::new(chunk));
    let words: Arc<[u32]> = Arc::from([0, word((Fluid::Water, 4), false, 4)]);
    let camera = glam::DVec3::new(0.5, 65.5, 0.5);
    let grid = pack.frame.block_grid.as_mut().unwrap();
    grid.set_words(words);
    grid.update(&queue, camera, &chunks, (1, 1));
    grid.settle(&queue);
    grid.update(&queue, camera, &chunks, (1, 1));
    let got = frame(&device, &queue, &world, &mut pack);
    assert!(shows(got, [0.5, 0.5, 1.0]), "{got:?}");
    // The old block's texel is still in the texture; the cell is still inside the grid.
    let grid = pack.frame.block_grid.as_mut().unwrap();
    grid.clear();
    grid.update(&queue, camera, &ChunkMap::default(), (2, 2));
    let got = frame(&device, &queue, &world, &mut pack);
    assert!(shows(got, [0.0, 0.0, 0.0]), "{got:?}");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// A pack whose `[[before_world]]` pass alone reads the blocks: its post passes' layouts don't
/// spend a texture slot on the grid, and the chain still runs.
#[test]
fn post_passes_that_name_no_block_bind_no_grid() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let post = "fn post(input: PostInput) -> vec4<f32> { return vec4<f32>(f32(r[0]) / 8.0); }\n";
    let files = [("w.wgsl", BEFORE_WORLD), ("p.wgsl", post)];
    let (mut pack, _) = built(&device, &queue, None, MANIFEST, &files).unwrap();
    assert!(pack.frame.block_grid.is_some());
    let grid = |entries: &[wgpu::BindGroupLayoutEntry]| {
        (entries.iter()).any(|e| super::super::is_block_binding(e.binding))
    };
    assert!(!grid(&pack.post.entries));
    let kept = pack.post.kept.as_ref().expect("r is kept");
    // The ordinary pass first, then the `[[before_world]]` one.
    assert!(!grid(&kept.passes[0].entries));
    assert!(grid(&kept.passes[1].entries));
    let world = World::new(&device);
    frame(&device, &queue, &world, &mut pack);
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Two post passes with kept resources, one reading the blocks: only that one's layout spends a
/// texture slot on the grid, so the other keeps its slots for its kept textures.
#[test]
fn only_the_post_pass_that_reads_blocks_binds_the_grid() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let manifest = format!("{MANIFEST}[[post]]\nfile = \"q.wgsl\"\nreads = [\"r\"]\n");
    let plain = "fn post(input: PostInput) -> vec4<f32> { return input.color * f32(r[0]); }\n";
    let files = [
        ("w.wgsl", BEFORE_WORLD),
        ("p.wgsl", POST),
        ("q.wgsl", plain),
    ];
    let (mut pack, _) = built(&device, &queue, None, &manifest, &files).unwrap();
    let grid = |entries: &[wgpu::BindGroupLayoutEntry]| {
        (entries.iter()).any(|e| super::super::is_block_binding(e.binding))
    };
    let kept = pack.post.kept.as_ref().expect("r is kept");
    // The ordinary passes in order, then the `[[before_world]]` one.
    assert!(grid(&kept.passes[0].entries));
    assert!(!grid(&kept.passes[1].entries));
    assert!(grid(&kept.passes[2].entries));
    let world = World::new(&device);
    frame(&device, &queue, &world, &mut pack);
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// `blocks = true` costs a pack whose files name none of its names nothing: no grid.
#[test]
fn a_pack_that_names_no_block_has_no_grid() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let plain = "fn compute(input: ComputeInput) { r[0] = 1u; }\n";
    let post = "fn post(input: PostInput) -> vec4<f32> { return input.color * f32(r[0]); }\n";
    let files = [("w.wgsl", plain), ("p.wgsl", post)];
    let (pack, _) = built(&device, &queue, None, MANIFEST, &files).unwrap();
    assert!(pack.frame.block_grid.is_none());
}
