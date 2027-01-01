// Animated sprites copied from the shared atlas to the sheet a pack's core/item
// samples (hud/copy_sprites.rs). One invocation per texel; the job is the z
// coordinate.
struct Job {
    // Top left texel in the atlas and in the sheet.
    from_atlas: vec2<u32>,
    to: vec2<u32>,
    size: vec2<u32>,
}

@group(0) @binding(0) var<storage, read> jobs: array<Job>;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var sheet: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let job = jobs[id.z];
    if id.x >= job.size.x || id.y >= job.size.y {
        return;
    }
    textureStore(sheet, job.to + id.xy, textureLoad(atlas, job.from_atlas + id.xy, 0));
}
