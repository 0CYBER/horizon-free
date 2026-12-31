use super::*;

/// Vanilla's gamma colour `c` in linear light (the API's decode; negatives and NaN made 0).
pub(super) fn decoded(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| if v > 0.0 { v.powf(2.2) } else { 0.0 })
}

/// `wetness` after `dt` seconds of `rain`: halfway there in 30 seconds while it rains
/// harder, in 10 while it dries (the half-lives of the `shaders/` format's `wetness`).
pub(super) fn wetness(wetness: f32, rain: f32, dt: f32) -> f32 {
    let half_life = if rain > wetness { 30.0 } else { 10.0 };
    rain + (wetness - rain) * 0.5f32.powf(dt / half_life)
}

/// The frame as packs read it (docs/api/shaders-reference-0.2.md), from the renderer's `Frame`,
/// for a world of `size` drawn through `lens` (`FrameStart::projection`). The lens is the
/// renderer's own, not one made again from `size`: the world's size is the window's scaled
/// and rounded, so its aspect can differ from the window's, which the world is drawn with.
/// `tilt` is the pack's `[sky] sun_path_rotation` in degrees, `moon_period` its `[sky]
/// moon_period` in days.
pub fn frame_inputs(
    frame: &Frame,
    size: [u32; 2],
    lens: Mat4,
    seconds: f32,
    index: u32,
    shadow: Option<&horizon_shaders::Shadow>,
    (tilt, moon_period): (f32, Option<f32>),
) -> FrameInputs {
    let moon = moon_angle(frame, moon_period);
    let block = frame.camera.floor();
    let view = crate::camera::view_matrix(frame.yaw, frame.pitch);
    let projection = lens * frame.bob * frame.spin;
    // A celestial body's direction at `angle` degrees (SkyRenderer: Y -90°, then X by the
    // angle, of straight up): overhead at 0, rising in the east (+x); then the path's tilt.
    let turn = crate::gfx::pack_uniforms::tilt_matrix(tilt);
    let body = |angle: f32| {
        let a = angle.to_radians();
        turn.transform_vector3(Vec3::new(-a.sin(), a.cos(), 0.0))
    };
    let fog_color = match &frame.fog {
        Some(f) => [f.color[0], f.color[1], f.color[2]],
        None => frame.sky.fog_color,
    };
    // The two terms terrain.wgsl's `apply_fog` takes the larger of, as the renderer has them.
    let (_, fog) = crate::gfx::fog_uniform(frame);
    let pack = &frame.pack;
    let level = |l: i32| l as f32 / 15.0;
    let m = |m: Mat4| m.to_cols_array_2d();
    FrameInputs {
        view: m(view),
        projection: m(projection),
        view_inverse: m(view.inverse()),
        projection_inverse: m(projection.inverse()),
        camera_position: frame.camera.as_vec3().to_array(),
        camera_minus_eye: (frame.camera - frame.eye).as_vec3().to_array(),
        cloud_height: crate::gfx::pack_uniforms::cloud_height(&frame.sky),
        time: seconds,
        sun_direction: body(frame.sky.sun_angle).to_array(),
        day_time: pack.day_time.rem_euclid(24000) as f32 / 24000.0,
        moon_direction: body(moon).to_array(),
        game_time: frame.shader_game_time,
        sky_color: frame.sky.sky_color,
        rain: pack.rain,
        fog_color,
        thunder: pack.thunder,
        resolution: [size[0] as f32, size[1] as f32],
        eye_light: [level(pack.eye_light[0]), level(pack.eye_light[1])],
        fog_gap: [0.0; 2],
        render_distance: frame.distance,
        far: frame.depth_far,
        night_vision: frame.night_vision,
        blindness: pack.blindness,
        darkness: frame.darkness.1.clamp(0.0, 1.0),
        brightness: pack.brightness,
        eye_in: pack.eye_in as u32,
        // Where the camera is, not which sky or lighting draws: a mod's dimension is 2, and the
        // End is 1 with Horizon's sky off.
        dimension: pack.dimension,
        frame_index: index,
        hide_gui: u32::from(pack.hide_gui),
        precipitation: pack.biome_precipitation.clamp(0, 2) as u32,
        temperature: pack.temperature,
        downfall: pack.rainfall,
        wetness: pack.rain,
        // Filled by `NativeFrame::write`, which remembers the frames before.
        previous_view_projection: m(Mat4::IDENTITY),
        camera_motion: [0.0; 3],
        delta_time: 0.0,
        eye_light_smooth: [level(pack.eye_light[0]), level(pack.eye_light[1])],
        in_water: f32::from(u8::from(pack.eye_in as u32 == 1)),
        in_lava: f32::from(u8::from(pack.eye_in as u32 == 2)),
        water_plane: frame.water_plane.unwrap_or(0.0),
        has_reflection: u32::from(frame.water_plane.is_some()),
        reflection_resolution: reflection_size(size, false, MIRROR_MAX).map(|s| s as f32),
        mods: pack.mod_params,
        light_direction: match shadow {
            Some(s) => crate::gfx::pack_uniforms::moon_light(frame, s, moon),
            None => body(crate::gfx::pack_uniforms::light_angle(frame, moon)),
        }
        .to_array(),
        has_shadow: u32::from(shadow.is_some()),
        shadow_view_proj: m(shadow.map_or(Mat4::IDENTITY, |s| {
            let light = crate::gfx::pack_uniforms::moon_light(frame, s, moon);
            crate::gfx::pack_uniforms::shadow_culling_at(light, frame.camera, s)
        })),
        shadow_distance: shadow.map_or(0.0, |s| s.distance),
        shadow_distortion: shadow.map_or(0.0, |s| {
            crate::gfx::native_shadow::distortion(s.distance, s.resolution)
        }),
        shadow_resolution: shadow.map_or(0.0, |s| s.resolution as f32),
        shadow_center_texel: shadow.map_or(0.0, |s| {
            let k = crate::gfx::native_shadow::distortion(s.distance, s.resolution);
            2.0 * s.distance / s.resolution.max(1) as f32 * (1.0 - k)
        }),
        // The display: SDR's values, which `NativeFrame::write` replaces on an HDR display.
        hdr: 0,
        headroom: 1.0,
        paper_white: 80.0,
        peak: 80.0,
        black_level: 0.0,
        // No pack is served another space yet (`[frame] primaries`).
        primaries: Primaries::Bt709 as u32,
        // `NativeFrame::write` sets them while the pack traces the scene.
        has_ray_tracing: 0,
        ray_distance: 0.0,
        luminance: Primaries::Bt709.luminance(),
        // Kept resources' epochs: no pack with `[[resource]]` runs yet.
        view_epoch: 0,
        world_epoch: 0,
        reset_reasons: 0,
        fog_environment: [fog[0], fog[1]],
        fog_render: [fog[2], fog[3]],
        moon_phase: frame.sky.moon_phase,
        day_count: day_count(pack.day_time),
        // `NativeFrame::write` sets it from the renderer's lightmap.
        full_lightmap: [0.0; 3],
        darkness_factor: frame.darkness.0.clamp(0.0, 1.0),
        // `NativeFrame::next_inputs` sets them from the world's jitter.
        jitter: [0.0; 2],
        previous_jitter: [0.0; 2],
        camera_block: block.as_ivec3().to_array(),
        has_skylight: u32::from(pack.has_skylight),
        camera_fraction: (frame.camera - block).as_vec3().to_array(),
        has_ceiling: u32::from(pack.has_ceiling),
        min_y: pack.min_y,
        world_height: pack.height,
        logical_height: pack.logical_height,
        world_padding: [0; 1],
        end_flash_direction: if pack.end_flash > 0.0 {
            pack.end_flash_direction.normalize_or_zero().to_array()
        } else {
            [0.0; 3]
        },
        end_flash: pack.end_flash,
        lightning: frame
            .lightning
            .bolts
            .iter()
            .map(|bolt| glam::DVec3::from_array(bolt.at) - frame.camera)
            .map(|offset| (offset.length_squared(), offset))
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map_or([0.0; 4], |(_, offset)| {
                offset.as_vec3().extend(1.0).to_array()
            }),
        dynamic_lights: {
            let mut lights = [[0.0; 4]; crate::dynamic_light::MAX];
            for (to, from) in lights.iter_mut().zip(frame.dynamic_lights) {
                *to = *from;
            }
            lights
        },
        dynamic_light_count: frame.dynamic_lights.len().min(crate::dynamic_light::MAX) as u32,
        dynamic_lights_padding: [0; 3],
        boss_battle: boss_battle(pack.boss_battle),
        boss_battle_padding: [0; 3],
        health: if pack.status.survival {
            if pack.status.max_health > 0.0 {
                (pack.status.health / pack.status.max_health).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            -1.0
        },
        max_health: if pack.status.survival {
            pack.status.max_health
        } else {
            -1.0
        },
        food: if pack.status.survival {
            (pack.status.food / crate::gfx::pack_uniforms::MAX_HUNGER).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        air: if pack.status.survival {
            (pack.status.air / crate::gfx::pack_uniforms::MAX_AIR).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        armor: if pack.status.survival {
            (pack.status.armor / crate::gfx::pack_uniforms::MAX_ARMOR).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        mood: pack.mood,
        is_hurt: u32::from(pack.status.hurt),
        is_burning: u32::from(pack.status.burning),
        is_sneaking: u32::from(pack.status.sneaking),
        is_sprinting: u32::from(pack.status.sprinting),
        is_swimming: u32::from(pack.status.swimming),
        is_gliding: u32::from(pack.elytra_flying),
        is_spectator: u32::from(pack.status.spectator),
        // Spectators count as invisible.
        is_invisible: u32::from(pack.status.invisible || pack.status.spectator),
        is_riding: u32::from(pack.status.riding),
        is_on_ground: u32::from(pack.on_ground),
        right_handed: u32::from(pack.right_handed),
        first_person: u32::from(frame.first_person),
        player_padding: [0; 2],
        held_item: pack.held_item,
        held_item_padding: [0; 2],
        selected_block: pack.selected_block.map_or([0.0; 4], |(position, _)| {
            (glam::IVec3::from_array(position).as_dvec3() - frame.camera)
                .as_vec3()
                .extend(1.0)
                .to_array()
        }),
        selected_block_material: 0,
        selected_block_padding: [0; 3],
        biome_key: pack.biome_key,
        has_float_atomics: 0,
        held_light: pack.native_held_light,
    }
}

/// Maps Iris's `bossBattle` code (`0` none, `1` custom, `2` dragon, `3` wither, `4` raid)
/// to Shader API 0.2's `frame.boss_battle` (`0` none, `1` dragon, `2` wither, `3` raid, `4` other).
pub(super) fn boss_battle(iris_kind: i32) -> u32 {
    match iris_kind {
        0 => 0,
        2 => 1,
        3 => 2,
        4 => 3,
        _ => 4,
    }
}

/// Whole days since the world began, for `frame.day_count`: 0 before day time 0, and held at
/// `u32::MAX` past it, since the uniform is a `u32` and a world's day time is an `i64`.
pub(super) fn day_count(day_time: i64) -> u32 {
    day_time.div_euclid(24000).clamp(0, i64::from(u32::MAX)) as u32
}

/// The moon's sky angle in degrees: Minecraft's, opposite the sun, or with a `[sky]
/// moon_period` of `days` one that falls a whole turn behind the sun every `days` days, full at
/// noon of day 0 and new (on the sun) at noon of day `days / 2`.
pub(super) fn moon_angle(frame: &Frame, moon_period: Option<f32>) -> f32 {
    moon_period.map_or(frame.sky.moon_angle, |days| {
        let turns = (frame.pack.day_time - 6000) as f64 / 24000.0 / f64::from(days);
        frame.sky.sun_angle + 180.0 - 360.0 * turns.rem_euclid(1.0) as f32
    })
}

/// `frame.full_lightmap` from `lightmap`, the renderer's lightmap as it uploads it
/// (`Renderer::lightmap_pixels`: RGBA rows of sky level by block level, in vanilla's gamma):
/// its texel at block and sky light 15, which terrain.wgsl's `sample_lightmap(15.0, 15.0)` reads,
/// decoded as the stages' `lightmap` is.
pub(in crate::gfx) fn full_lightmap(lightmap: &[u8; 16 * 16 * 4]) -> [f32; 3] {
    let at = (15 * 16 + 15) * 4;
    decoded([0, 1, 2].map(|i| f32::from(lightmap[at + i]) / 255.0))
}

/// The pack's `[[textures]]`, with samplers as the manifest says: a PNG (`check::Image`)
/// uploaded, one with `depth` slices as a 3D texture, its PNG's rows being slice after slice, as
/// a 3D texture's data runs; an entry with `sprites` copied from the block sprite arrays
/// (`sprite_texture`).
pub fn pack_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    report: &horizon_shader_api::Report,
    terrain: &crate::gfx::native_material::TerrainShape<'_>,
) -> Vec<PackTextureGpu> {
    use horizon_shader_api::TextureSource;
    let mut sprites = terrain.sprite_textures.iter();
    report
        .textures
        .iter()
        .map(|(t, image)| {
            let (texture, view) = match (&t.source, image) {
                (TextureSource::File { depth, .. }, Some(image)) => {
                    let (dimension, view) = if *depth > 1 {
                        (wgpu::TextureDimension::D3, wgpu::TextureViewDimension::D3)
                    } else {
                        (wgpu::TextureDimension::D2, wgpu::TextureViewDimension::D2)
                    };
                    let texture = wgpu::util::DeviceExt::create_texture_with_data(
                        device,
                        queue,
                        &wgpu::TextureDescriptor {
                            label: Some(&t.id),
                            size: wgpu::Extent3d {
                                width: image.width,
                                height: image.height / depth,
                                depth_or_array_layers: *depth,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        &image.rgba,
                    );
                    (texture, view)
                }
                (TextureSource::Sprites(names), None) => {
                    let layers = sprites.next().map_or(&[][..], Vec::as_slice);
                    let texture = sprite_texture(
                        device,
                        queue,
                        terrain,
                        (&report.manifest.id, t),
                        (names, layers),
                    );
                    (texture, wgpu::TextureViewDimension::D2Array)
                }
                _ => unreachable!("`check` decodes the PNG of a `file` entry and of it alone"),
            };
            let (filter, mipmap_filter) = if t.linear {
                (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear)
            } else {
                (wgpu::FilterMode::Nearest, wgpu::MipmapFilterMode::Nearest)
            };
            let address = if t.repeat {
                wgpu::AddressMode::Repeat
            } else {
                wgpu::AddressMode::ClampToEdge
            };
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(&t.id),
                address_mode_u: address,
                address_mode_v: address,
                address_mode_w: address,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter,
                ..Default::default()
            });
            let view_descriptor = wgpu::TextureViewDescriptor {
                dimension: Some(view),
                ..Default::default()
            };
            (texture.create_view(&view_descriptor), sampler, view)
        })
        .collect()
}

/// The texture of a `[[textures]] sprites` entry `(pack, entry)`: layer i is a copy of the block
/// sprite at layer `layers[i]` of the game's sprite arrays (`TerrainShape::sprite_views`: array
/// `layer / split`, layer `layer % split` in it), every mip level the sprite texture holds
/// whatever the Mipmap Levels option samples, at the size it stores them. A name with no layer
/// (`None`, one `names` has more of than `layers`, or one in an array the renderer doesn't hold)
/// stays transparent black, as a new texture is, with a warning. An animated sprite is the frame
/// its layer shows when the copy runs.
fn sprite_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    terrain: &crate::gfx::native_material::TerrainShape<'_>,
    (pack, entry): (&str, &horizon_shader_api::PackTexture),
    (names, layers): (&[String], &[Option<u32>]),
) -> wgpu::Texture {
    let views = terrain.sprite_views;
    // Every array has one edge and one number of levels; the unused ones are a 1x1 stand-in.
    let (edge, levels) = views.first().map_or((1, 1), |v| {
        (v.texture().width(), v.texture().mip_level_count())
    });
    let split = terrain.sprites[1] as u32;
    let gl = device.adapter_info().backend == wgpu::Backend::Gl;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&entry.id),
        size: wgpu::Extent3d {
            width: edge,
            height: edge,
            depth_or_array_layers: crate::gfx::array_layers(names.len() as u32, gl),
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
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Native shader pack sprite texture"),
    });
    for (i, name) in names.iter().enumerate() {
        let source = layers
            .get(i)
            .copied()
            .flatten()
            .and_then(|layer| {
                Some((
                    views.get((layer / split.max(1)) as usize)?,
                    layer % split.max(1),
                ))
            })
            .map(|(view, z)| (view.texture(), z))
            .filter(|(array, z)| {
                array.width() == edge
                    && array.mip_level_count() == levels
                    && *z < array.depth_or_array_layers()
            });
        let Some((array, z)) = source else {
            log::warn!(
                "shader pack {pack}: [[textures]] {:?}: no block sprite {name:?}; its layer {i} \
                 is transparent black",
                entry.id
            );
            continue;
        };
        for level in 0..levels {
            let side = (edge >> level).max(1);
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: array,
                    mip_level: level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: i as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    queue.submit([encoder.finish()]);
    texture
}

/// Layout entries of the pack's textures and their samplers.
pub(in crate::gfx) fn pack_texture_entries(
    textures: &[PackTextureGpu],
) -> Vec<wgpu::BindGroupLayoutEntry> {
    use horizon_shader_api::stages::{TEXTURE_BINDING, TEXTURE_SAMPLER_BINDING};
    (textures.iter().zip(0u32..))
        .flat_map(|(&(_, _, view_dimension), i)| {
            [
                wgpu::BindGroupLayoutEntry {
                    binding: TEXTURE_BINDING + i,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: TEXTURE_SAMPLER_BINDING + i,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ]
        })
        .collect()
}

/// Group entries of the pack's textures, as `pack_texture_entries` lays them out.
pub(in crate::gfx) fn pack_texture_group_entries(
    textures: &[PackTextureGpu],
) -> Vec<wgpu::BindGroupEntry<'_>> {
    use horizon_shader_api::stages::{TEXTURE_BINDING, TEXTURE_SAMPLER_BINDING};
    textures
        .iter()
        .enumerate()
        .flat_map(|(i, (view, sampler, _))| {
            [
                wgpu::BindGroupEntry {
                    binding: TEXTURE_BINDING + i as u32,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: TEXTURE_SAMPLER_BINDING + i as u32,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ]
        })
        .collect()
}
