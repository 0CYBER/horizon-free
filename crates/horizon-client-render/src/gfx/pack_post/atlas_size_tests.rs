//! `PackPost::bind` writes `atlasSize` from the texture a pass actually binds:
//! the block atlas when `pass.atlas` is `None`, the shared HUD atlas for hand and
//! entity passes, and the cropped sprite texture for weather and End portal draws.
use super::depth_test::{Gpu, SIZE, VERTEX, fixture_frame};
use super::*;
use crate::hud::HudBatch;
use wgpu::TextureFormat as T;

fn sized_texture(device: &wgpu::Device, size: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Atlas size fixture texture"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: T::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn read_atlas_size(pass: &Pass) -> [i32; 2] {
    let offset = pass
        .uniforms
        .iter()
        .find_map(|(index, _, offset)| {
            let i = (*index)?;
            (pack_uniforms::NAMES.get(i).copied() == Some("atlasSize")).then_some(*offset as usize)
        })
        .expect("pass declares atlasSize");
    [
        i32::from_ne_bytes(pass.block[offset..offset + 4].try_into().unwrap()),
        i32::from_ne_bytes(pass.block[offset + 4..offset + 8].try_into().unwrap()),
    ]
}

fn files() -> Vec<(String, String)> {
    let vertex = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    let read_atlas = "#version 130\nuniform ivec2 atlasSize;\n\
         void main() { gl_FragData[0] = vec4(vec2(atlasSize) / 255.0, 0.0, 1.0); }\n";
    vec![
        ("gbuffers_hand.vsh".into(), vertex.into()),
        ("gbuffers_hand.fsh".into(), read_atlas.into()),
        ("gbuffers_entities.vsh".into(), vertex.into()),
        ("gbuffers_entities.fsh".into(), read_atlas.into()),
        ("gbuffers_weather.vsh".into(), vertex.into()),
        ("gbuffers_weather.fsh".into(), read_atlas.into()),
        ("composite.vsh".into(), VERTEX.into()),
        ("composite.fsh".into(), read_atlas.into()),
        ("final.vsh".into(), VERTEX.into()),
        (
            "final.fsh".into(),
            "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }\n".into(),
        ),
    ]
}

#[test]
fn bind_writes_atlas_size_from_each_pass_bound_texture() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Gpu::new() else { return };
    let block_size = [256, 128];
    let hud_size = [64, 96];
    let weather_sprite_size = [16, 32];
    let block_atlas = sized_texture(&gpu.device, block_size);
    let hud_atlas = sized_texture(&gpu.device, hud_size);
    let weather_sprite = sized_texture(&gpu.device, weather_sprite_size);
    let lightmap = gpu.texture(T::Rgba8Unorm);

    let mut post = gpu.load(
        files(),
        World {
            atlas: Some((block_atlas, block_size)),
            material_maps: None,
            lightmap,
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: Some(hud_atlas),
            gui_size: hud_size,
            clouds: None,
            weather: true,
            hand: true,
        },
        horizon_shaders::GameInputs {
            entities: Some(super::super::pack_entities::inputs()),
            weather: Some(super::super::pack_weather::inputs()),
            hand: Some(super::super::pack_hand::inputs()),
            ..Default::default()
        },
    );
    post.resize(&gpu.device, &gpu.queue, SIZE);
    let hud = HudBatch::scratch(SIZE);
    let frame = fixture_frame(&hud);
    post.uniforms.update(&frame, &Default::default(), SIZE);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());

    // Pass without an override (`pass.atlas == None`) gets the block atlas's size.
    let mut composite = post
        .passes
        .iter()
        .find(|p| p.name == "composite")
        .expect("composite pass")
        .clone();
    assert!(composite.atlas.is_none());
    let _ = post.bind(&gpu.device, &gpu.queue, &mut encoder, &mut composite, SIZE);
    assert_eq!(read_atlas_size(&composite), [256, 128]);

    // Hand pass binds the shared HUD atlas and gets its size, not the block atlas's.
    let mut hand = post.hand.as_ref().expect("hand pass").0.clone();
    let _ = post.bind(&gpu.device, &gpu.queue, &mut encoder, &mut hand, SIZE);
    assert_eq!(read_atlas_size(&hand), [64, 96]);

    // Weather pass binds a cropped rain/snow sprite texture and gets that sprite's size, not `gui_size`.
    let mut rain = post.weather.as_ref().expect("weather pass")[0].clone();
    rain.atlas = Some(weather_sprite);
    let _ = post.bind(&gpu.device, &gpu.queue, &mut encoder, &mut rain, SIZE);
    assert_eq!(read_atlas_size(&rain), [16, 32]);

    // Entity pass gets the shared HUD atlas's size; its End portal bind group gets the cropped
    // portal texture's size in a separate UBO without clobbering the entity pass's own UBO/atlas.
    let mut entity = post.entities.as_ref().expect("entities").passes
        [super::super::pack_entities::ENTITY]
        .as_ref()
        .expect("entity pass")
        .clone();
    let _ = post.bind(&gpu.device, &gpu.queue, &mut encoder, &mut entity, SIZE);
    assert_eq!(read_atlas_size(&entity), [64, 96]);

    post.portal_rect = [0.0, 0.0, 0.25, 0.25];
    let portal = post.portal_group(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        &mut entity,
        SIZE,
        true,
    );
    assert!(portal.is_some());
    assert_eq!(read_atlas_size(&entity), [16, 24]);
    assert!(
        entity.portal_ubo.is_some(),
        "portal_group must keep its own UBO so entity draws keep the shared atlas's atlasSize"
    );
    // `portal_group` restores `pass.atlas` to the shared HUD atlas.
    let _ = post.bind(&gpu.device, &gpu.queue, &mut encoder, &mut entity, SIZE);
    assert_eq!(read_atlas_size(&entity), [64, 96]);
}
