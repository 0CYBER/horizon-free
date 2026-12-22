//! `[[textures]] sprites`: an entry copies block sprites out of the renderer's sprite arrays,
//! every mip level of each, into one `texture_2d_array`, and every stage reads it.
use super::material_tests::{Sprites, built_with, device, frame};
use crate::gfx::native_material::TerrainShape;
use horizon_shader_api::{MANIFEST, Pack, check};

/// The sprite arrays the tests draw on: 4 sprites a, b, c and d at layers 0 to 3, `SPLIT` layers
/// an array, 8 texels wide with the 4 levels 8, 4, 2 and 1.
const EDGE: u32 = 8;
const LEVELS: u32 = 4;
const SPLIT: u32 = 2;
const GAME: [(&str, u32); 4] = [
    ("minecraft:block/a", 0),
    ("minecraft:block/b", 1),
    ("minecraft:block/c", 2),
    ("minecraft:block/d", 3),
];

/// Texel (`x`, `y`) of level `level` of sprite layer `layer`: each channel tells one of them
/// apart, and no two texels of the arrays are alike.
fn texel(layer: u32, level: u32, x: u32, y: u32) -> [u8; 4] {
    [10 + 40 * layer, 20 + 50 * level, 30 + 15 * x, 40 + 15 * y].map(|c| c as u8)
}

/// The sprites' arrays as the renderer makes them (`SPLIT` layers an array, the arrays past the
/// sprites a 1×1 stand-in, up to 8), their views as the Mipmap Levels option 0 gives them: the
/// base level alone.
fn sprite_views(device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<wgpu::TextureView> {
    let array = |size: u32, layers: u32, levels: u32| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Block sprites"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let view = |texture: &wgpu::Texture, levels| {
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            mip_level_count: Some(levels),
            ..Default::default()
        })
    };
    let mut views = Vec::new();
    for first in (0..4).step_by(SPLIT as usize) {
        let texture = array(EDGE, SPLIT, LEVELS);
        for layer in first..first + SPLIT {
            for level in 0..LEVELS {
                let side = EDGE >> level;
                let data: Vec<u8> = (0..side * side)
                    .flat_map(|i| texel(layer, level, i % side, i / side))
                    .collect();
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: level,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer - first,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(side * 4),
                        rows_per_image: Some(side),
                    },
                    wgpu::Extent3d {
                        width: side,
                        height: side,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        views.push(view(&texture, 1));
    }
    let unused = array(1, 1, 1);
    views.extend((views.len()..8).map(|_| view(&unused, 1)));
    views
}

/// A pack whose sky stage reads `texture`'s entry, checked.
fn report(texture: &str) -> horizon_shader_api::Report {
    let manifest = format!(
        "schema = 1\nid = \"glass\"\nname = \"G\"\nversion = \"1\"\napi = \"0.2\"\n\
         [sky]\nfile = \"sky.wgsl\"\n{texture}"
    );
    let sky = "fn sky(input: SkyInput) -> vec4<f32> {\n    \
               return textureSampleLevel(glass_sprites, glass_sprites_sampler, vec2(0.5), 0, 0.0);\n}\n";
    let files = [(MANIFEST, manifest.as_str()), ("sky.wgsl", sky)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()));
    check(&Pack::from_files(files.into()).unwrap()).unwrap()
}

/// The entry's names in an order of their own, one of them no sprite's, and the layers the game
/// gives them (`Manifest::sprite_textures`).
const GLASS: &str = "[[textures]]\nid = \"glass_sprites\"\nfilter = \"nearest\"\n\
                     sprites = [\"block/c\", \"block/a\", \"block/nope\", \"block/d\", \"block/b\"]\n";
const LAYERS: [Option<u32>; 5] = [Some(2), Some(0), None, Some(3), Some(1)];

/// Every texel of layer `layer` of `texture`, level `level`, as RGBA8 rows.
fn read(
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    texture: &wgpu::Texture,
    (layer, level): (u32, u32),
) -> Vec<u8> {
    let side = (texture.width() >> level).max(1);
    let padded = (side * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(padded * side),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(side),
            },
        },
        wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    (data.chunks(padded as usize))
        .flat_map(|row| row[..side as usize * 4].to_vec())
        .collect()
}

/// An entry with `sprites` is one array of the entry's names, in its order, each a copy of the
/// block sprite of that name, in every level of the sprite arrays whatever levels their views
/// show; a name no sprite has stays transparent black; and the entry is the one texture it
/// takes, bound as a 2D array.
#[test]
fn a_sprite_entry_copies_the_named_sprites_in_order_at_every_level() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let views = sprite_views(&device, &queue);
    let report = report(GLASS);
    let layers = report.manifest.sprite_textures(GAME);
    assert_eq!(layers, [LAYERS]);
    let (globals, empty) = crate::gfx::native_pack::tests::terrain_layouts(&device);
    let terrain = TerrainShape {
        sprites: [2.0, f64::from(SPLIT)],
        sprite_views: &views,
        sprite_textures: &layers,
        ..crate::gfx::native_pack::tests::terrain_shape(&globals, &empty)
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let textures = crate::gfx::native_post::pack_textures(&device, &queue, &report, &terrain);
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(textures.len(), 1);
    let (view, _, dimension) = &textures[0];
    assert_eq!(*dimension, wgpu::TextureViewDimension::D2Array);
    let texture = view.texture();
    assert_eq!(
        (texture.width(), texture.height(), texture.mip_level_count()),
        (EDGE, EDGE, LEVELS)
    );
    assert_eq!(texture.depth_or_array_layers(), 5);
    for (i, layer) in LAYERS.iter().enumerate() {
        for level in 0..LEVELS {
            let side = EDGE >> level;
            let want: Vec<u8> = match layer {
                Some(layer) => (0..side * side)
                    .flat_map(|t| texel(*layer, level, t % side, t / side))
                    .collect(),
                None => vec![0; (side * side * 4) as usize],
            };
            let got = read((&device, &queue), texture, (i as u32, level));
            assert_eq!(got, want, "name {i}, level {level}");
        }
    }
}

/// What the stages draw from the entry, in one frame: the material reads names[0] (sprite c)
/// itself, the name no sprite has, and what a `[[before_world]]` pass read of names[3] (sprite
/// d) and kept; the sky, entity, compute and post passes of the pack read it too, so the pack
/// builds only where each stage's group holds the entry.
#[test]
fn every_stage_binds_a_sprite_entry() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = device() else {
        return;
    };
    let views = sprite_views(&device, &queue);
    let layers = report(GLASS).manifest.sprite_textures(GAME);
    let read = "textureLoad(glass_sprites, vec2<i32>(1, 1), 3, 2)";
    let manifest = format!(
        "{GLASS}[sky]\nfile = \"sky.wgsl\"\n[entity]\nfile = \"entity.wgsl\"\n\
         [[resource]]\nname = \"seen\"\nformat = \"r32float\"\nsize = [1, 1]\nkeep = \"view\"\n\
         [[resource]]\nname = \"other\"\nformat = \"r32float\"\nsize = [1, 1]\nkeep = \"view\"\n\
         [[before_world]]\nfile = \"before.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"seen\"]\n\
         [[post]]\nfile = \"compute.wgsl\"\ncompute = true\ndispatch = [1, 1, 1]\n\
         workgroup = [1, 1, 1]\nwrites = [\"other\"]\n\
         [[post]]\nfile = \"post.wgsl\"\n\
         [material]\nfile = \"material.wgsl\"\nreads = [\"seen\"]\n"
    );
    let stage = |header: &str, body: &str| format!("{header} {{\n    {body}\n}}\n");
    let sample = "textureSampleLevel(glass_sprites, glass_sprites_sampler, vec2(0.5), 1, 0.0)";
    let sky = stage(
        "fn sky(input: SkyInput) -> vec4<f32>",
        &format!("return {sample};"),
    );
    let entity = stage(
        "fn entity(input: EntityInput) -> Surface",
        &format!("return Surface({sample});"),
    );
    let post = stage(
        "fn post(input: PostInput) -> vec4<f32>",
        &format!("return input.color + {sample};"),
    );
    let before = stage(
        "fn compute(input: ComputeInput)",
        &format!("textureStore(seen, vec2<i32>(0), vec4<f32>({read}.g));"),
    );
    let compute = stage(
        "fn compute(input: ComputeInput)",
        &format!("textureStore(other, vec2<i32>(0), {read});"),
    );
    // c's texel (3, 2) of level 1, then the unknown name's texels (any is 0), then the pass's
    // read of d's texel (1, 1) of level 2, and a's texel (5, 6) of level 0.
    let material = "fn shown() -> vec4<f32> {\n    \
        let c = textureLoad(glass_sprites, vec2<i32>(3, 2), 0, 1);\n    \
        let none = textureLoad(glass_sprites, vec2<i32>(2, 2), 2, 0);\n    \
        let a = textureLoad(glass_sprites, vec2<i32>(5, 6), 1, 0);\n    \
        return vec4<f32>(c.r, none.r + none.g + none.b + none.a, textureLoad(seen, vec2<i32>(0), 0).x, a.a);\n}\n\
        fn material(input: MaterialInput) -> Surface { return Surface(shown() * input.albedo); }\n";
    let files = [
        ("sky.wgsl", sky.as_str()),
        ("entity.wgsl", entity.as_str()),
        ("before.wgsl", before.as_str()),
        ("compute.wgsl", compute.as_str()),
        ("post.wgsl", post.as_str()),
        ("material.wgsl", material),
    ];
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let sprites: Sprites<'_> = (&views, f64::from(SPLIT), &layers);
    let (mut pack, sources) = built_with(&device, &queue, (None, Some(sprites)), &manifest, &files)
        .unwrap_or_else(|e| panic!("{e}"));
    let source = (sources.iter())
        .find(|(kind, ..)| *kind == horizon_shader_api::StageKind::Material)
        .map(|(_, source, _)| source.clone())
        .unwrap();
    let got = frame((&device, &queue), &mut pack, (&source, None), 1, None, None);
    let byte = |b: u8| f32::from(b) / 255.0;
    // The sprites c, d and a are the game's layers 2, 3 and 0.
    let want = [
        byte(texel(2, 1, 3, 2)[0]),
        0.0,
        byte(texel(3, 2, 1, 1)[1]),
        byte(texel(0, 0, 5, 6)[3]),
    ];
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-4, "{got:?} for {want:?}");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}
