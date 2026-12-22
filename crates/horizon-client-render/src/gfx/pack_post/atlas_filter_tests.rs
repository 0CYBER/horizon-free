//! The block atlas's sampler follows the player's Texture Filtering / Max Anisotropy: with
//! anisotropic filtering on, `gtexture` (and the atlas as a custom texture, the path the probe
//! packs #9307 used) samples like vanilla's `LevelRenderer.chunkLayerSampler`: linear, with the
//! chosen anisotropy (#23294). Without it the nearest-texel sampler stays. A sampler change
//! also makes the cached shadow map draw again, since its cutouts read the atlas.
use super::destination_tests::Fixture;
use super::*;
use std::io::{Cursor, Write};

const VERTEX: &str = "#version 120\nvarying vec2 uv;\nvoid main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";

/// The atlas as composite's `noisetex`, read at level 0.5 at a point between two texel centres.
fn pack() -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    add(
        "shaders/shaders.properties",
        "texture.composite.noisetex=minecraft:textures/atlas/blocks.png\n",
    );
    add("shaders/composite.vsh", VERTEX);
    add(
        "shaders/composite.fsh",
        "#version 130\nuniform sampler2D noisetex;\nvoid main() {\n/* DRAWBUFFERS:0 */\n\
         \x20   gl_FragData[0] = vec4(vec3(textureLod(noisetex, vec2(0.3, 0.5), 0.5).r), 1.0);\n}\n",
    );
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "original-atlas-filtering",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default())
}

/// A 4x4, two-level atlas: level 0 alternates black and white columns (`[0, 255, 0, 255]`), and
/// level 1 is flat mid grey. At `u = 0.3` a nearest minification filter reads the white texel,
/// while a linear one blends in its black neighbour.
fn atlas(gpu: &Fixture) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Original filtered atlas"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (level, side) in [(0u32, 4u32), (1, 2)] {
        let mut pixels = Vec::new();
        for _ in 0..side {
            for x in 0..side {
                let v = match (level, x % 2) {
                    (0, 1) => 255u8,
                    (0, _) => 0u8,
                    _ => 128u8,
                };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

fn post(gpu: &Fixture) -> PackPost {
    // The pack reads no lightmap: any texture serves.
    let lightmap = atlas(gpu);
    PackPost::new(
        &gpu.device,
        &gpu.queue,
        &gpu.adapter,
        pack(),
        wgpu::TextureFormat::Rgba8Unorm,
        World {
            atlas: Some((atlas(gpu), [4, 4])),
            material_maps: None,
            lightmap,
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: [16, 16],
            clouds: None,
            weather: false,
            hand: false,
        },
        &Default::default(),
    )
    .expect("the pack runs")
}

#[test]
fn the_atlas_sampler_follows_texture_filtering() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let mut post = post(&gpu);
    let red = |pixels: &[[u8; 4]]| pixels[0][0];
    // No anisotropic filtering: nearest texels within the level, as before (#9307).
    let nearest = red(&gpu.render(&mut post, [4, 4]));
    // Anisotropic filtering: the sampler turns linear and takes the anisotropy; the cached
    // bind groups name the old sampler, so they are made again.
    for anisotropy in [2, 4, 8] {
        post.set_texture_filtering(&gpu.device, 2, anisotropy);
        let linear = red(&gpu.render(&mut post, [4, 4]));
        if gpu.blends_exactly() {
            // Half of 255 and 128, and the linear read of 0.7 * 255 and 0.3 * 0.
            assert!(nearest.abs_diff(192) <= 2, "nearest read {nearest}");
            assert!(linear.abs_diff(153) <= 2, "linear read {linear}");
        }
        assert!(
            linear < nearest,
            "anisotropy {anisotropy}: linear minification read {linear}, nearest {nearest}"
        );
    }
    // None and RGSS are not anisotropic: nearest texels again.
    for filtering in [0, 1] {
        post.set_texture_filtering(&gpu.device, filtering, 1);
        assert_eq!(
            red(&gpu.render(&mut post, [4, 4])),
            nearest,
            "filtering {filtering} reads the atlas with nearest minification"
        );
    }
}

/// A pack whose `shadowcomp` counts the shadow passes that actually drew, with the shadow
/// cache opt-in (`Frame::shadow_cache`); a cache hit skips the draw and the count stays.
fn shadow_pack() -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(
            format!("shaders/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    add(
        "shaders.properties",
        "shadow.enabled=true\nbufferObject.0=32\n",
    );
    add(
        "shadowcomp.csh",
        "#version 430\nlayout(local_size_x=1) in;\nconst ivec3 workGroups=ivec3(1);\n\
         layout(std430,binding=0) buffer State { uint v[]; };\n\
         void main(){atomicAdd(v[3],1u);}\n",
    );
    add(
        "final.vsh",
        "#version 120\nvoid main() { gl_Position=ftransform(); }\n",
    );
    add(
        "final.fsh",
        "#version 120\nvoid main() { gl_FragColor=vec4(0.0, 0.0, 0.0, 1.0); }\n",
    );
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "original-shadow-cache-filtering",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default())
}

#[test]
fn changing_the_atlas_sampler_redraws_cached_shadows() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let mut post = gpu.build(shadow_pack());
    // One ordinary frame makes the shadow targets and draws the shadow map once.
    gpu.render(&mut post, [8, 8]);
    assert!(post.shadow_targets.is_some());
    let hud = crate::hud::HudBatch::scratch([8, 8]);
    let mut frame = super::depth_test::fixture_frame(&hud);
    frame.shadow_cache = true;

    /// The `shadowcomp` counter (`v[3]`, byte offset 12 of `bufferObject.0`).
    fn shadow_draws(gpu: &Fixture, post: &PackPost) -> u32 {
        let read = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Original shadow draw counter"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(
            post.buffers.indirect_source(0, 12).unwrap(),
            12,
            &read,
            0,
            4,
        );
        gpu.queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes = read.slice(..).get_mapped_range().unwrap();
        u32::from_le_bytes(bytes[..4].try_into().unwrap())
    }
    let draw = |post: &mut PackPost| -> u32 {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        post.run_shadow(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &mut |_, _, _, _, _| {},
            &frame,
            None,
        );
        gpu.queue.submit([encoder.finish()]);
        shadow_draws(&gpu, post)
    };
    let drawn = draw(&mut post);
    assert_eq!(drawn, 2, "the first cached frame draws the shadow map");
    assert_eq!(
        draw(&mut post),
        drawn,
        "the same frame reuses the shadow map"
    );
    // 1x -> 4x changes the atlas sampler: the map was drawn with the old one.
    post.set_texture_filtering(&gpu.device, 2, 4);
    let redrawn = draw(&mut post);
    assert_eq!(
        redrawn,
        drawn + 1,
        "a sampler change draws the shadow map again"
    );
    assert_eq!(draw(&mut post), redrawn, "the redrawn map is cached again");
    post.set_texture_filtering(&gpu.device, 2, 4);
    assert_eq!(
        draw(&mut post),
        redrawn,
        "a repeated setting keeps the shadow cache"
    );
    // 4x -> RGSS changes the sampler; RGSS -> None does not (both nearest).
    post.set_texture_filtering(&gpu.device, 1, 1);
    let left_anisotropic = draw(&mut post);
    assert_eq!(
        left_anisotropic,
        redrawn + 1,
        "leaving anisotropic draws the shadow map again"
    );
    post.set_texture_filtering(&gpu.device, 0, 1);
    assert_eq!(
        draw(&mut post),
        left_anisotropic,
        "None and RGSS share the nearest sampler, so the cache stays"
    );
}
