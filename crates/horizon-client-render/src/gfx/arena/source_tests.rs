//! Original sidecar lifetime controls, executed explicitly on an offscreen adapter.
use super::*;
use crate::mesher::{TerrainSource, TerrainVertex};

fn read(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    offset: u64,
    size: u64,
) -> Vec<u8> {
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, offset, &out, 0, size);
    queue.submit([encoder.finish()]);
    out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    out.slice(..).get_mapped_range().unwrap().to_vec()
}

/// A fallback frame uses a different stride to the storage records. Exercise an upload
/// away from the page start, grow the page, then compact the quad into another page.
#[test]
fn section_attributes_survive_growth_and_compaction() {
    use crate::gfx::{pack_atlas::Face, test_gpu, upload::Uploads};
    let _gpu = test_gpu::lock();
    let Some((_, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    let mut arena = Arena::translucent(&device, 24, GRAIN * 2);
    arena.page_limit = GRAIN * 3;
    arena.set_attributes(true);
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut uploads = Uploads::new(&device);
    let _prefix = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    let from = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    let vertices = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]
        .map(|pos| TerrainVertex::new(pos, [pos[0], pos[1]], 0, u32::MAX, 0));
    let source = TerrainSource::new(0, [0; 3], 13, true);
    Face::upload(
        &mut uploads,
        &mut encoder,
        arena.sources(from.0).unwrap(),
        from.1,
        &vertices,
        &[source],
        &[20, 92],
        crate::mesher::UV_STEPS as u16,
    );
    let grown = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    assert_eq!(grown.0, from.0);
    let to = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    assert_ne!(from.0, to.0);
    arena.copy(&mut encoder, from, to, 4);
    uploads.finish(&encoder);
    queue.submit([encoder.finish()]);
    let bytes = read(
        &device,
        &queue,
        arena.sources(to.0).unwrap(),
        to.1 * Face::STRIDE,
        4 * Face::STRIDE,
    );
    for corner in bytes.as_chunks::<{ Face::STRIDE as usize }>().0 {
        let words = bytemuck::pod_read_unaligned::<[u32; 6]>(corner);
        assert_eq!(words[4], 92, "fluid material");
        assert_eq!((words[5] >> 14) & 15, 13, "emission");
    }
    arena.set_attributes(false);
    assert!(arena.sources(from.0).is_none() && arena.sources(to.0).is_none());
}

#[test]
#[ignore = "daily"]
fn terrain_source_arena_gpu_grow_move_recycle_and_refusal() {
    let _gpu = crate::gfx::test_gpu::lock();
    let instance = crate::gfx::test_gpu::instance();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
        .expect("GPU control requires an adapter");
    eprintln!("TERRAIN_SOURCE_ARENA_ADAPTER {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut arena = Arena::new(&device, 24, GRAIN, true);
    arena.page_limit = GRAIN * 2;
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut uploads = super::super::upload::Uploads::new(&device);
    let first = arena.alloc(&device, &mut encoder, 4).unwrap();
    assert!(
        arena.sources(first.0).is_none(),
        "default geometry allocates no source buffer"
    );
    let geometry = [TerrainVertex::new([2.25, 3.75, 4.5], [0.25, 0.75], 7, 0xff123456, 0x8070); 4];
    uploads.buffer(
        &mut encoder,
        arena.buffer(first.0),
        first.1 * 24,
        bytemuck::cast_slice(&geometry),
    );
    let source = TerrainSource::new(71, [2, 3, 4], 13, false);
    arena.write_sources(
        &device,
        &mut encoder,
        &mut uploads,
        first.0,
        first.1,
        4,
        &[source],
    );
    let second = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    assert_eq!(second, (first.0, GRAIN), "grew the first page");
    let third = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
    assert_ne!(third.0, first.0, "move crosses pages");
    arena.copy(&mut encoder, first, third, 4);
    arena.release(first.0, first.1, 4);
    let reused = arena.alloc_existing(4).unwrap();
    assert_eq!(reused, first);
    arena.write_sources(
        &device,
        &mut encoder,
        &mut uploads,
        reused.0,
        reused.1,
        4,
        &[],
    );
    uploads.finish(&encoder);
    queue.submit([encoder.finish()]);
    assert_eq!(
        read(
            &device,
            &queue,
            arena.sources(third.0).unwrap(),
            third.1 * 8,
            8
        ),
        bytemuck::bytes_of(&source)
    );
    assert_eq!(
        read(
            &device,
            &queue,
            arena.sources(first.0).unwrap(),
            first.1 * 8,
            8
        ),
        [0; 8]
    );
    assert_eq!(
        read(&device, &queue, arena.buffer(third.0), third.1 * 24, 96),
        bytemuck::cast_slice::<_, u8>(&geometry)
    );

    // A real requested binding limit refuses metadata/table allocation. The native
    // vertex allocation still fits; this is a controlled refusal, not a real OOM.
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: 256,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits,
        ..Default::default()
    }))
    .unwrap();
    let mut arena = Arena::translucent(&device, 24, GRAIN);
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut uploads = super::super::upload::Uploads::new(&device);
    let at = arena.alloc(&device, &mut encoder, 4).unwrap();
    uploads.buffer(
        &mut encoder,
        arena.buffer(at.0),
        at.1 * 24,
        bytemuck::cast_slice(&geometry),
    );
    arena.write_sources(
        &device,
        &mut encoder,
        &mut uploads,
        at.0,
        at.1,
        4,
        &[source],
    );
    assert!(
        arena.sources(at.0).is_none(),
        "sidecar refused without losing vertices"
    );
    assert!(super::super::pack_post::block_ids(&device, &queue, &[0; 128], &[0, 1]).is_none());
    uploads.finish(&encoder);
    queue.submit([encoder.finish()]);
    assert_eq!(
        read(&device, &queue, arena.buffer(at.0), at.1 * 24, 96),
        bytemuck::cast_slice::<_, u8>(&geometry)
    );
}
