use super::*;

/// A depth texture of `size` the world's depth is copied into.
fn depth_copy(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    copy_target(
        device,
        "Native shader pack opaque depth",
        size,
        wgpu::TextureFormat::Depth32Float,
    )
}

/// A colour texture of `size` and `format` the world's colour is copied into.
fn color_copy(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    copy_target(
        device,
        "Native shader pack opaque colour",
        size,
        INTERMEDIATE,
    )
}

fn copy_target(
    device: &wgpu::Device,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0].max(1),
            height: size[1].max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // RENDER_ATTACHMENT: `opaque_color` is drawn decoded rather than copied.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Seconds between frames past which the last one is forgotten (`NativeFrame::write`), on a
/// renderer drawing at least 8 frames a second.
pub(super) const MAX_FRAME_GAP: f32 = 0.5;

/// A slower renderer forgets the last frame only after this many of its recent frame times:
/// on a software renderer at 1 fps every frame comes over half a second after the last.
const PAUSE_FRAMES: f32 = 4.0;

/// How far one frame moves the recent frame time toward its own gap.
const FRAME_GAP_EASE: f32 = 0.5;

/// Seconds after which a frame no longer follows the last one, for a recent frame time of
/// `recent` seconds: at least half a second and at least four recent frame times.
pub(super) fn pause_gap(recent: f32) -> f32 {
    MAX_FRAME_GAP.max(PAUSE_FRAMES * recent)
}

/// The recent frame time `recent` eased toward a frame's `gap`. A gap counts as at most twice
/// the pause gap: a pause hides the next one only for a few frames, and a renderer that turned
/// slow is followed after its first slow frame.
pub(super) fn eased_frame_gap(recent: f32, gap: f32) -> f32 {
    let sample = gap.min(2.0 * pause_gap(recent));
    recent + (sample - recent) * FRAME_GAP_EASE
}

/// `value` moved toward `target` over `dt` seconds by a half-life in seconds; a NaN `value`
/// (the first frame) starts at `target`.
pub(super) fn eased(value: f32, target: f32, half_life: f32, dt: f32) -> f32 {
    if value.is_nan() {
        target
    } else {
        target + (value - target) * 0.5f32.powf(dt / half_life)
    }
}

impl NativeFrame {
    /// The frame of a pack with the `[shadow]` settings `shadow`, if any, and the block light
    /// colours `lights`, onto a world's frame that holds linear light when `linear`.
    pub fn new(
        device: &wgpu::Device,
        shadow: Option<&horizon_shader_api::manifest::Shadow>,
        textures: Vec<PackTextureGpu>,
        lights: crate::gfx::block_light::LightTable,
        pbr: Option<&[wgpu::Texture; 2]>,
        linear: bool,
    ) -> Result<Self, String> {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Native shader pack frame"),
            size: size_of::<FrameInputs>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut entries = vec![
            frame_entry(wgpu::ShaderStages::VERTEX_FRAGMENT),
            texture_entry(1, wgpu::TextureSampleType::Float { filterable: true }),
            sampler_entry(2),
            texture_entry(3, wgpu::TextureSampleType::Depth),
            comparison_entry(4),
            texture_entry(6, wgpu::TextureSampleType::Depth),
            texture_entry(7, wgpu::TextureSampleType::Depth),
            texture_entry(8, wgpu::TextureSampleType::Float { filterable: true }),
            texture_entry(11, wgpu::TextureSampleType::Float { filterable: false }),
            pbr_entry(12),
            pbr_entry(13),
        ];
        let block_light_entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ];
        entries.extend(block_light_entries);
        entries.extend(pack_texture_entries(&textures));
        let layout = crate::gfx::native_pack::checked(device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Native shader pack frame"),
                entries: &entries,
            })
        })?;
        let surface = surface_target(device, [1, 1]);
        let surface_view = surface.create_view(&Default::default());
        let albedo = albedo_target(device, [1, 1]);
        let albedo_view = albedo.create_view(&Default::default());
        let translucent_surface = surface_target(device, [1, 1]);
        let translucent_surface_view = translucent_surface.create_view(&Default::default());
        let hand_mask = hand_mask_target(device, [1, 1]);
        let hand_mask_view = hand_mask.create_view(&Default::default());
        let hand_depth = hand_depth_target(device, [1, 1]);
        let hand_depth_view = hand_depth.create_view(&Default::default());
        let opaque_depth = depth_copy(device, [1, 1]);
        let opaque_color = color_copy(device, [1, 1]);
        let blank = copy_target(
            device,
            "Native shader pack reflection blank",
            [1, 1],
            wgpu::TextureFormat::Rgba8Unorm,
        )
        .create_view(&Default::default());
        let reflection_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Native shader pack reflection sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shadow_map = crate::gfx::native_shadow::ShadowMap::new(device, shadow);
        let block_light = crate::gfx::block_light::BlockLight::new(device, lights);
        let array_view = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let pbr = match pbr {
            Some(maps) => maps.each_ref().map(array_view),
            None => {
                // Two layers: one would make a 2D texture on the OpenGL backend.
                let blank = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Native shader pack LabPBR (none)"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 2,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                [array_view(&blank), array_view(&blank)]
            }
        };
        let group = Self::group(
            device,
            &layout,
            &buffer,
            (&blank, &reflection_sampler),
            &shadow_map,
            (&opaque_depth, &opaque_color),
            &textures,
            &block_light,
            &pbr,
            None,
            &[],
        );
        Ok(Self {
            textures,
            block_light,
            ray_lights: None,
            block_grid: None,
            pbr,
            entity_maps: None,
            buffer,
            layout,
            entries,
            group,
            surface,
            surface_view,
            albedo,
            albedo_view,
            translucent_surface,
            translucent_surface_view,
            hand_mask,
            hand_mask_view,
            hand_depth,
            hand_depth_view,
            opaque_depth,
            opaque_color,
            reflection: blank.clone(),
            blank,
            reflection_sampler,
            shadow_map,
            shadow_camera: shadow.map(crate::gfx::native_shadow::camera),
            sun_path_rotation: 0.0,
            shadow_view_proj: [[0.0; 4]; 4],
            shadow_keepable: false,
            moon_period: None,
            reflects: false,
            reflection_full: false,
            max_texture_dimension_2d: device.limits().max_texture_dimension_2d,
            float_atomics: kept::float_atomics(device),
            reads_opaque: false,
            linear,
            decoder: Decoder::new(device, linear),
            mirror_decoder: None,
            mirror: None,
            last: None,
            frame_gap: 0.0,
            eye: [f32::NAN; 4],
            ray_distance: None,
            full_lightmap: [0.0; 3],
            sprite_materials: Default::default(),
            jitter: [0.0; 2],
            lens: Mat4::IDENTITY,
            epochs: None,
            start: std::time::Instant::now(),
            frames: 0,
            wetness: (0.0, None),
        })
    }

    /// Tilts the sun's and moon's path by `degrees` (`[sky] sun_path_rotation`): the shadow
    /// camera and light, and `sun_direction` and `moon_direction`, as `shaders/` packs'
    /// `sunPathRotation` turns them.
    pub fn set_sun_path_rotation(&mut self, degrees: f32) {
        self.sun_path_rotation = degrees;
        if let Some(camera) = &mut self.shadow_camera {
            camera.sun_path_rotation = degrees;
        }
    }

    /// Moves the moon onto its own orbit of `days` (`[sky] moon_period`; none: Minecraft's
    /// moon): `moon_direction`, and the shadow camera and light by night.
    pub fn set_moon_period(&mut self, days: Option<f32>) {
        self.moon_period = days;
    }

    /// The pack's moon's sky angle this frame, on its own orbit while it has one.
    pub fn moon_angle(&self, frame: &Frame) -> f32 {
        moon_angle(frame, self.moon_period)
    }

    /// What the shadow camera sees this frame, for the renderer's shadow lists.
    pub fn shadow_view(&self, frame: &Frame) -> Option<crate::gfx::external::ShadowView> {
        let camera = self.shadow_camera.as_ref()?;
        let moon = moon_angle(frame, self.moon_period);
        let light =
            crate::gfx::pack_uniforms::native_light(frame, camera, moon, self.shadow_keepable);
        Some(crate::gfx::external::ShadowView {
            cull: crate::gfx::pack_uniforms::shadow_culling_at(light, frame.camera, camera),
            light,
            // The light's box culls: on the ground it reaches further than `distance` along
            // the sun's azimuth while the sun is low.
            distance: None,
            unculled: None,
            every_face: false,
            view_casters: false,
            depth_planes: true,
        })
    }

    pub(super) fn group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
        (reflection, sampler): (&wgpu::TextureView, &wgpu::Sampler),
        shadow: &crate::gfx::native_shadow::ShadowMap,
        (opaque_depth, opaque_color): (&wgpu::Texture, &wgpu::Texture),
        textures: &[PackTextureGpu],
        block_light: &crate::gfx::block_light::BlockLight,
        pbr: &[wgpu::TextureView; 2],
        entity_maps: Option<&[wgpu::TextureView; 2]>,
        scene: &[wgpu::BindGroupEntry<'_>],
    ) -> wgpu::BindGroup {
        let opaque_depth = opaque_depth.create_view(&Default::default());
        let opaque_color = opaque_color.create_view(&Default::default());
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(reflection),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&shadow.view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&shadow.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&shadow.translucent_view),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(&shadow.color_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&opaque_depth),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: wgpu::BindingResource::TextureView(&opaque_color),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: wgpu::BindingResource::TextureView(&pbr[0]),
            },
            wgpu::BindGroupEntry {
                binding: 13,
                resource: wgpu::BindingResource::TextureView(&pbr[1]),
            },
        ];
        entries.extend([
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(&block_light.view),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: block_light.grid.as_entire_binding(),
            },
        ]);
        entries.extend(pack_texture_group_entries(textures));
        if let Some(maps) = entity_maps {
            entries.extend(
                ENTITY_MAP_BINDINGS
                    .into_iter()
                    .zip(maps)
                    .map(|(binding, view)| wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    }),
            );
        }
        entries.extend_from_slice(scene);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Native shader pack frame"),
            layout,
            entries: &entries,
        })
    }

    /// Keeps the opaque copies the size of the world's depth `depth` and, where the world's
    /// colour `color` can be copied (the scaled target, not the window's own), its size and
    /// format; returns whether the textures and their bindings changed. Nothing for a pack
    /// that doesn't read them.
    pub fn fit_opaque(
        &mut self,
        device: &wgpu::Device,
        depth: &wgpu::Texture,
        color: Option<&wgpu::Texture>,
    ) -> bool {
        if !self.reads_opaque {
            return false;
        }
        let size = [depth.width(), depth.height()];
        let color_size = color.map_or([1, 1], |c| [c.width(), c.height()]);
        let color_fits = [self.opaque_color.width(), self.opaque_color.height()] == color_size;
        let depth_fits = [self.opaque_depth.width(), self.opaque_depth.height()] == size;
        if depth_fits && color_fits {
            return false;
        }
        // Each under `made`: without room the old copy stays, the frame that can't copy into it
        // is given up, and the next tries again. A texture that failed, kept at the right
        // size, would never be made again and would fail every bind group after.
        use crate::gfx::frame_targets::{Kind, made};
        let mut changed = false;
        if !color_fits
            && let Some(copy) = made(device, Kind::Pack, || color_copy(device, color_size))
        {
            self.opaque_color = copy;
            changed = true;
        }
        if !depth_fits && let Some(copy) = made(device, Kind::Pack, || depth_copy(device, size)) {
            self.opaque_depth = copy;
            changed = true;
        }
        if changed {
            self.regroup(device);
        }
        changed
    }

    pub(super) fn opaque_views(&self) -> (wgpu::TextureView, wgpu::TextureView) {
        (
            self.opaque_depth.create_view(&Default::default()),
            self.opaque_color.create_view(&Default::default()),
        )
    }

    /// Capture the world's reversed depth and decode its color to linear light.
    pub(in crate::gfx) fn copy_world_opaque(&self, copy: OpaqueCopy<'_>) {
        let OpaqueCopy {
            device,
            encoder,
            depth,
            color,
        } = copy;
        encoder.copy_texture_to_texture(
            depth.as_image_copy(),
            self.opaque_depth.as_image_copy(),
            depth.size(),
        );
        if let Some(color) = color {
            let to = self.opaque_color.create_view(&Default::default());
            self.decoder.run(device, encoder, color, &to);
        }
    }

    /// The water mirror already has the right alpha, including 0 for sky. Only a
    /// gamma frame needs a decoded copy.
    pub fn linear_mirror(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        view: wgpu::TextureView,
    ) -> wgpu::TextureView {
        if self.linear {
            return view;
        }
        let size = [view.texture().width(), view.texture().height()];
        let fits = |m: &wgpu::TextureView| [m.texture().width(), m.texture().height()] == size;
        if !self.mirror.as_ref().is_some_and(fits) {
            // Under `made`, as `fit_opaque`'s: without room the water has no reflection this frame.
            let made = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Mirror,
                || intermediate(device, "Water mirror, linear", size),
            );
            let Some(mirror) = made else {
                self.mirror = None;
                // `write` already gave this frame `has_reflection` 1: zeroed after it, so the
                // material takes its path without a mirror rather than reading the blank.
                let at = std::mem::offset_of!(FrameInputs, has_reflection) as u64;
                encoder.clear_buffer(&self.buffer, at, Some(4));
                return self.blank.clone();
            };
            self.mirror = Some(mirror);
        }
        let mirror = self.mirror.clone().unwrap();
        let decoder =
            (self.mirror_decoder).get_or_insert_with(|| Decoder::with_alpha(device, false, true));
        decoder.run(device, encoder, &view, &mirror);
        mirror
    }

    /// Sizes the surface target: the world's while a material stage writes it, else a blank.
    pub fn fit_surface(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        // Under `made`, as `fit_opaque`'s: without room the old target stays and the frame that
        // can't draw into it is given up.
        if [self.surface.width(), self.surface.height()] != size
            && let Some(surface) = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Pack,
                || surface_target(device, size),
            )
        {
            self.surface_view = surface.create_view(&Default::default());
            self.surface = surface;
        }
    }

    /// Sizes the translucent surface target: the world's while the material stage writes it, else
    /// a blank.
    pub fn fit_translucent_surface(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if [
            self.translucent_surface.width(),
            self.translucent_surface.height(),
        ] != size
            && let Some(surface) = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Pack,
                || surface_target(device, size),
            )
        {
            self.translucent_surface_view = surface.create_view(&Default::default());
            self.translucent_surface = surface;
        }
    }

    /// Sizes the albedo target to the world's size.
    pub fn fit_albedo(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if [self.albedo.width(), self.albedo.height()] != size
            && let Some(albedo) = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Pack,
                || albedo_target(device, size),
            )
        {
            self.albedo_view = albedo.create_view(&Default::default());
            self.albedo = albedo;
        }
    }

    /// Sizes the scene hand's mask and dedicated depth buffer; returns whether `hand_mask_view` changed.
    pub fn fit_hand_targets(&mut self, device: &wgpu::Device, size: [u32; 2]) -> bool {
        let mut changed = false;
        if [self.hand_mask.width(), self.hand_mask.height()] != size
            && let Some(mask) = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Pack,
                || hand_mask_target(device, size),
            )
        {
            self.hand_mask_view = mask.create_view(&Default::default());
            self.hand_mask = mask;
            changed = true;
        }
        if [self.hand_depth.width(), self.hand_depth.height()] != size
            && let Some(depth) = crate::gfx::frame_targets::made(
                device,
                crate::gfx::frame_targets::Kind::Pack,
                || hand_depth_target(device, size),
            )
        {
            self.hand_depth_view = depth.create_view(&Default::default());
            self.hand_depth = depth;
        }
        changed
    }

    /// Binds `view` as this frame's `reflection` (`None`: the blank). The mirror is drawn
    /// before the stages read it.
    pub fn set_reflection(&mut self, device: &wgpu::Device, view: Option<&wgpu::TextureView>) {
        let view = view.unwrap_or(&self.blank);
        if *view != self.reflection {
            self.reflection = view.clone();
            self.regroup(device);
        }
    }

    /// The entity LabPBR maps the frame's group binds (`set_entity_maps`), if any.
    pub(in crate::gfx) fn entity_maps(&self) -> Option<&[wgpu::TextureView; 2]> {
        self.entity_maps.as_ref()
    }

    /// Group 3's layout entries (`layout`), which a material stage's own layouts start with.
    pub(in crate::gfx) fn entries(&self) -> &[wgpu::BindGroupLayoutEntry] {
        &self.entries
    }

    /// Binds the shared atlas's LabPBR paged maps `maps` (normals, specular) at bindings 82 and
    /// 83, for a pack that sets `[entity] entity_maps`, before any stage is built against the
    /// frame's layout. A missing map reads as a 1x1 texture of
    /// its default (`paged_maps.rs`: a map narrower than a page is its default).
    pub fn set_entity_maps(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        maps: [Option<&wgpu::Texture>; 2],
    ) {
        use wgpu::util::DeviceExt;
        let defaults = [crate::sprites::FLAT_NORMAL, crate::sprites::NO_SPECULAR];
        let views = [0, 1].map(|kind| match maps[kind] {
            Some(map) => map.create_view(&Default::default()),
            None => device
                .create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("Native shader pack entity LabPBR (none)"),
                        size: wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    &defaults[kind],
                )
                .create_view(&Default::default()),
        });
        let unfiltered = wgpu::TextureSampleType::Float { filterable: false };
        self.entries
            .extend(ENTITY_MAP_BINDINGS.map(|b| texture_entry(b, unfiltered)));
        self.layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Native shader pack frame"),
            entries: &self.entries,
        });
        self.entity_maps = Some(views);
        self.regroup(device);
    }

    fn regroup(&mut self, device: &wgpu::Device) {
        self.group = Self::group(
            device,
            &self.layout,
            &self.buffer,
            (&self.reflection, &self.reflection_sampler),
            &self.shadow_map,
            (&self.opaque_depth, &self.opaque_color),
            &self.textures,
            &self.block_light,
            &self.pbr,
            self.entity_maps.as_ref(),
            &[],
        );
    }

    /// Writes this frame's inputs, for a world of `size` drawn for `display`
    /// (`EffectiveOutput::display`).
    pub(crate) fn write(
        &mut self,
        queue: &wgpu::Queue,
        frame: &Frame,
        size: [u32; 2],
        display: crate::gfx::output::DisplayValues,
    ) {
        let inputs = self.next_inputs(frame, size, display);
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&inputs));
    }

    /// This frame's inputs, moving the eased values and the frame count on.
    pub(in crate::gfx) fn next_inputs(
        &mut self,
        frame: &Frame,
        size: [u32; 2],
        display: crate::gfx::output::DisplayValues,
    ) -> FrameInputs {
        // Under `HORIZON_STILL` the world's ticks are the clock (`PackInputs::still_ticks`), and
        // eased values sit at their targets.
        // A scripted clock (`PackInputs::frame_timing`) comes first, and eased values
        // move by its delta.
        let now = std::time::Instant::now();
        let timing = frame.pack.frame_timing;
        // Seconds, frame index, and the seconds eased values move by when not the
        // measured ones.
        let (seconds, index, step) = match (timing, frame.pack.still_ticks) {
            (Some(t), _) => (t.elapsed, t.counter, Some(t.delta)),
            (None, Some(ticks)) => (
                (ticks as f32 / 20.0) % 3600.0,
                ticks as u32,
                Some(f32::INFINITY),
            ),
            (None, None) => (
                self.start.elapsed().as_secs_f32() % 3600.0,
                self.frames,
                None,
            ),
        };
        let since = step.unwrap_or_else(|| self.wetness.1.map_or(0.0, |t| (now - t).as_secs_f32()));
        self.wetness = (wetness(self.wetness.0, frame.pack.rain, since), Some(now));
        let shadow = self.shadow_camera.as_ref();
        let sky = (self.sun_path_rotation, self.moon_period);
        let mut inputs = frame_inputs(frame, size, self.lens, seconds, index, shadow, sky);
        if let Some(s) = shadow.filter(|_| self.shadow_keepable && frame.shadow_cache) {
            let moon = moon_angle(frame, self.moon_period);
            let light = crate::gfx::pack_uniforms::native_light(frame, s, moon, true);
            inputs.light_direction = light.to_array();
            inputs.shadow_view_proj =
                crate::gfx::pack_uniforms::shadow_culling_at(light, frame.camera, s)
                    .to_cols_array_2d();
        }
        inputs.wetness = self.wetness.0;
        self.shadow_view_proj = inputs.shadow_view_proj;
        inputs.full_lightmap = self.full_lightmap;
        inputs.selected_block_material = frame
            .pack
            .selected_block
            .and_then(|(_, layer)| layer)
            .and_then(|layer| self.sprite_materials.get(&layer).copied())
            .unwrap_or(0);
        inputs.jitter = self.jitter;
        inputs.has_float_atomics = u32::from(self.float_atomics);
        if let Some(distance) = self.ray_distance {
            (inputs.has_ray_tracing, inputs.ray_distance) = (1, distance);
        }
        inputs.sky_color = decoded(inputs.sky_color);
        inputs.fog_color = decoded(inputs.fog_color);
        if display.hdr {
            inputs.hdr = 1;
            inputs.headroom = display.headroom;
            inputs.paper_white = display.paper_white;
            inputs.peak = display.peak;
            inputs.black_level = display.black_level;
        }
        if !self.reflects {
            inputs.has_reflection = 0;
        }
        inputs.reflection_resolution =
            reflection_size(size, self.reflection_full, self.max_texture_dimension_2d)
                .map(|s| s as f32);
        let view_proj = (Mat4::from_cols_array_2d(&inputs.projection)
            * Mat4::from_cols_array_2d(&inputs.view))
        .to_cols_array_2d();
        inputs.previous_view_projection = view_proj;
        let (last, mut paused) = (self.last, false);
        // `write` skips title frames, so a gap means a pause or another world: the frame
        // before says nothing about this one, and the eased values start over. A gap is
        // measured against the recent frame time, so a slow renderer's frames still follow
        // each other. A scripted clock's frames follow each other however long one takes to
        // draw.
        let gap_limit = pause_gap(self.frame_gap);
        if let (Some((_, _, time, _)), None) = (last, timing) {
            self.frame_gap = eased_frame_gap(self.frame_gap, (now - time).as_secs_f32());
        }
        match carried(self.last, now, timing.is_some(), gap_limit) {
            Some((previous, camera, time, jitter)) => {
                inputs.previous_view_projection = previous;
                inputs.previous_jitter = jitter;
                inputs.camera_motion = (frame.camera - camera).as_vec3().to_array();
                inputs.delta_time = (now - time).as_secs_f32();
            }
            _ => {
                paused = last.is_some();
                self.eye = [f32::NAN; 4];
            }
        }
        self.last = Some((view_proj, frame.camera, now, inputs.jitter));
        if let Some(epochs) = &mut self.epochs {
            let moved = last.map_or(0.0, |l| frame.camera.distance(l.1));
            [inputs.view_epoch, inputs.world_epoch, inputs.reset_reasons] =
                epochs.advance(size, inputs.hdr == 1, paused, moved);
        }
        // The eye's light and medium eased by half-lives in seconds, from where they are at
        // first.
        let targets = [
            (inputs.eye_light[0], 2.0),
            (inputs.eye_light[1], 2.0),
            (f32::from(u8::from(inputs.eye_in == 1)), 0.25),
            (f32::from(u8::from(inputs.eye_in == 2)), 0.25),
        ];
        let dt = step.unwrap_or(inputs.delta_time);
        inputs.delta_time = match (timing, step) {
            (Some(t), _) => t.delta,
            (None, Some(_)) => 0.05,
            (None, None) => inputs.delta_time,
        };
        for (value, (target, half_life)) in self.eye.iter_mut().zip(targets) {
            *value = eased(*value, target, half_life, dt);
        }
        let [block, sky, water, lava] = self.eye;
        inputs.eye_light_smooth = [block, sky];
        inputs.in_water = water;
        inputs.in_lava = lava;
        self.frames = self.frames.wrapping_add(1);
        inputs
    }

    /// Forgets the frames before, as a freshly loaded pack: eased values start at their
    /// targets, wetness dry, the frame count at 0.
    pub(in crate::gfx) fn reset_history(&mut self) {
        if let Some(epochs) = &mut self.epochs {
            epochs.note(horizon_shader_api::kept::REASON_RESET);
        }
        self.last = None;
        self.frame_gap = 0.0;
        self.frames = 0;
        self.wetness = (0.0, None);
        self.start = std::time::Instant::now();
    }
}

/// `last` where it carries over into a frame drawn at `now`: always under a scripted clock,
/// else when it was drawn less than `gap_limit` seconds before (`pause_gap`). Without it the
/// frame's `previous_view_projection` is its own and `previous_jitter` zero, as after a reset.
pub(super) fn carried(
    last: Option<LastFrame>,
    now: std::time::Instant,
    scripted: bool,
    gap_limit: f32,
) -> Option<LastFrame> {
    last.filter(|&(_, _, time, _)| scripted || (now - time).as_secs_f32() < gap_limit)
}

/// A surface target of `size`, drawn and read: the solid terrain's, and the translucent's.
fn surface_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack surface"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::gfx::native_material::SURFACE_FORMAT,
        // Tests read the target back.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | if cfg!(test) {
                wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::empty()
            },
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// The scene hand's pixel mask (`[entity] hand = "scene"`).
fn hand_mask_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack hand mask"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HAND_MASK_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

/// The scene hand's dedicated reversed-Z depth buffer (`[entity] hand = "scene"`).
fn hand_depth_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack hand depth"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

/// The solid terrain's albedo target of `size`, drawn and read (`[material] surface_albedo`).
fn albedo_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack albedo"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::gfx::native_material::ALBEDO_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}
