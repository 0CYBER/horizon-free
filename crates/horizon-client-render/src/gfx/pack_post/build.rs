use super::*;

/// Color target formats and the clear values representable in those formats.
pub(super) struct ColorLayout {
    pub(super) formats: [wgpu::TextureFormat; BUFFERS],
    pub(super) rgb: u16,
    pub(super) packed: [Option<[u8; 4]>; BUFFERS],
    pub(super) clears: [Option<[f32; 4]>; BUFFERS],
    pub(super) sky_clear: Option<[f32; 4]>,
}

impl ColorLayout {
    pub(super) fn new(
        config: &horizon_shaders::Config,
        features: wgpu::Features,
        adapter: &wgpu::Adapter,
    ) -> Self {
        let formats: [wgpu::TextureFormat; BUFFERS] = std::array::from_fn(|i| {
            let f = config.buffers[i].format;
            snorm_format(f, features, adapter)
                .unwrap_or_else(|| target_format(f, features, adapter))
        });
        let sky_clear = Some(&config.buffers[0])
            .filter(|b| b.clear)
            .and_then(|b| b.clear_color);
        // A three-channel buffer reads alpha 1 whatever is written or cleared, as in Iris: its
        // passes leave alpha alone, and its clears and first contents set it to 1.
        let rgb = (0..BUFFERS)
            .filter(|&i| config.buffers[i].format.channels == 3)
            .fold(0u16, |m, i| m | 1 << i);
        // A small packed format's buffer reads back fewer bits, as in Iris: its clears and
        // what its passes write keep only those.
        let packed: [Option<[u8; 4]>; BUFFERS] =
            std::array::from_fn(|i| packed::bits(config.buffers[i].format));
        let clears = std::array::from_fn(|i| {
            let b = &config.buffers[i];
            b.clear.then(|| {
                let mut c = (b.clear_color).unwrap_or(if i == 1 { [1.0; 4] } else { [0.0; 4] });
                if rgb & 1 << i != 0 {
                    c[3] = 1.0;
                }
                packed[i].map_or(c, |bits| packed::quantise(c, bits))
            })
        });
        Self {
            formats,
            rgb,
            packed,
            clears,
            sky_clear,
        }
    }

    pub(super) fn unblendable(
        &self,
        shadow: &ShadowLayout,
        gpu: Gpu,
        adapter: &wgpu::Adapter,
    ) -> Vec<wgpu::TextureFormat> {
        (self.formats.iter().chain(shadow.formats.iter().flatten()))
            .copied()
            .filter(|&f| {
                gpu.adapter_formats
                    && !(adapter.get_texture_format_features(f).flags)
                        .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
            })
            .collect()
    }
}

/// The shadow camera sees its own colors at the start of the ordinary buffer range.
pub(super) struct ShadowLayout {
    pub(super) config: horizon_shaders::Shadow,
    pub(super) colors: u16,
    pub(super) formats: Option<[wgpu::TextureFormat; SHADOW_COLORS]>,
    pub(super) space: [wgpu::TextureFormat; BUFFERS],
}

impl ShadowLayout {
    pub(super) fn new(
        config: horizon_shaders::Shadow,
        colors: u16,
        shadow_pass: bool,
        formats: &[wgpu::TextureFormat; BUFFERS],
        features: wgpu::Features,
        adapter: &wgpu::Adapter,
    ) -> Self {
        // The shadow buffers' formats when the shadow pass runs; their programs see them as
        // buffers 0 to 7.
        let shadow_formats: Option<[wgpu::TextureFormat; SHADOW_COLORS]> = shadow_pass.then(|| {
            std::array::from_fn(|n| target_format(config.colors[n].format, features, adapter))
        });
        let shadow_space: [wgpu::TextureFormat; BUFFERS] = std::array::from_fn(|i| {
            shadow_formats
                .filter(|_| i < SHADOW_COLORS)
                .map_or(formats[i], |f| f[i])
        });
        Self {
            config,
            colors,
            formats: shadow_formats,
            space: shadow_space,
        }
    }
}

/// Keep unsupported declarations too, so binding a program can report which image it lacks.
pub(super) fn prepare_images(
    device: &wgpu::Device,
    adapter: &wgpu::Adapter,
    features: wgpu::Features,
    gpu: Gpu,
    mut image_defs: Vec<horizon_shaders::CustomImage>,
    notes: &mut Vec<String>,
) -> (
    Vec<pack_images::PackImage>,
    Vec<horizon_shaders::CustomImage>,
) {
    let mut left_out = Vec::new();
    let packed_float = gpu.storable(adapter, wgpu::TextureFormat::Rg11b10Ufloat, features);
    image_defs.retain(|def| {
        let made = pack_images::makeable(device, def, packed_float).and_then(|()| {
            if gpu.storable(
                adapter,
                pack_images::format(def.format, packed_float),
                features,
            ) {
                Ok(())
            } else {
                Err("this GPU can't store into its format".into())
            }
        });
        if let Err(e) = &made {
            notes.push(format!("image `{}`: {e}", def.name));
            left_out.push(def.clone());
        }
        made.is_ok()
    });
    // A mask of a pass's images holds this many.
    let kept = image_defs.len().min(pack_images::IMAGES);
    for def in image_defs.drain(kept..) {
        notes.push(format!(
            "image `{}`: past the {} images a pack may have",
            def.name,
            pack_images::IMAGES
        ));
        left_out.push(def);
    }
    let images = pack_images::images(image_defs, packed_float);
    (images, left_out)
}

pub(super) fn geometry_indices_layout(
    device: &wgpu::Device,
    gpu: Gpu,
) -> Option<wgpu::BindGroupLayout> {
    gpu.vertex_storage.then(|| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shader pack geometry indices"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        })
    })
}

pub(super) fn prepare_custom(
    custom: &mut horizon_shaders::Custom,
    notes: &mut Vec<String>,
) -> Vec<(String, String)> {
    let custom_names: Vec<(String, String)> = (custom.uniforms())
        .map(|(name, ty)| (name.to_owned(), ty.to_owned()))
        .collect();
    // A first run finds the names neither the frame nor the pack defines.
    custom.eval(0.0, &pack_uniforms::zero);
    // Its zeros are no start for `smooth`: the first frame's values are, as in Iris.
    custom.restart_smoothing();
    if !custom.notes.is_empty() {
        notes.push(format!("custom uniforms: {}", custom.notes.join("; ")));
        custom.notes.clear();
    }
    custom_names
}

pub(super) fn pre_flips(flips: &[(u32, bool)]) -> u16 {
    flips.iter().filter(|f| f.1).fold(0u16, |m, f| m | 1 << f.0)
}

pub(super) fn terrain_bindings(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    world: &World<'_>,
    notes: &[String],
) -> Result<Option<(wgpu::BindGroupLayout, wgpu::Buffer, wgpu::Buffer)>, Refused> {
    // Both pulling paths use the same set 3. Only flat draws use the origin table.
    world
        .terrain
        .as_ref()
        .filter(|_| !world.sprite_rects.is_empty())
        .map(|_| {
            block_ids(device, queue, world.block_ids, world.sprite_rects).ok_or_else(|| Refused {
                reason: "terrain source tables could not be allocated".into(),
                notes: notes.to_vec(),
            })
        })
        .transpose()
}

pub(super) fn texture_stand_in(
    device: &wgpu::Device,
    label: &str,
    dimension: wgpu::TextureDimension,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

/// Auxiliary depth IDs come first from samplers and then from mod depth targets.
#[derive(Default)]
pub(super) struct ModDepths(pub(super) Vec<String>);

impl ModDepths {
    pub(super) fn index(&mut self, id: &str) -> usize {
        if let Some(pos) = self.0.iter().position(|existing| existing == id) {
            pos
        } else {
            let idx = self.0.len();
            self.0.push(id.to_owned());
            idx
        }
    }
}

/// The shader-visible resources owned until layout succeeds and `PackPost` takes them.
pub(super) struct StorageLayout {
    pub(super) indices: Option<wgpu::BindGroupLayout>,
    pub(super) buffers: pack_images::Buffers,
    pub(super) images: Vec<pack_images::PackImage>,
    pub(super) left_out: Vec<horizon_shaders::CustomImage>,
    pub(super) gpu: Gpu,
    pub(super) storable: u16,
}

impl StorageLayout {
    pub(super) fn new(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        features: wgpu::Features,
        colors: &ColorLayout,
        post: &mut Post,
        minimums: std::collections::BTreeMap<u32, u64>,
        notes: &mut Vec<String>,
    ) -> Self {
        let gpu = Gpu::of(adapter, features);
        if !gpu.compute {
            notes.push("this GPU has no compute shaders: compute programs are skipped".into());
        }
        let (images, left_out) = prepare_images(
            device,
            adapter,
            features,
            gpu,
            std::mem::take(&mut post.images),
            notes,
        );
        let mut objects = std::mem::take(&mut post.buffer_objects);
        if gpu.storage_stages().is_empty() {
            objects.clear();
        }
        let buffers = pack_images::Buffers::new(device, objects, minimums, gpu.storage_stages());
        let storable = (0..BUFFERS)
            .filter(|&i| gpu.storable(adapter, colors.formats[i], features))
            .fold(0u16, |m, i| m | 1 << i);
        let indices = geometry_indices_layout(device, gpu);
        Self {
            indices,
            buffers,
            images,
            left_out,
            gpu,
            storable,
        }
    }
}

pub(super) struct ModLayout {
    pub(super) uniforms: mod_bindings::ModUniformStore,
    pub(super) samplers: Vec<(String, usize)>,
}

impl ModLayout {
    pub(super) fn new(post: &Post, depths: &mut ModDepths) -> Self {
        let mod_depth_samplers: Vec<(String, usize)> = post
            .mod_depth_samplers
            .iter()
            .map(|(sampler, id)| (sampler.clone(), depths.index(id)))
            .collect();
        let mod_uniform_store = mod_bindings::ModUniformStore::new(
            &post.mod_uniform_previous,
            crate::mod_pipelines::registered()
                .iter()
                .filter_map(|p| p.pack_binding.as_ref())
                .flat_map(|b| b.frame_uniforms.iter().map(|u| u.name.clone())),
        );
        Self {
            uniforms: mod_uniform_store,
            samplers: mod_depth_samplers,
        }
    }
}

impl PackPost {
    /// Builds the pipelines of `post` for a screen of `screen` format. An error when the pack
    /// can't show anything on the screen: the game turns it off, as a pack that fails to load.
    ///
    /// The pack is laid out first and its pipelines are made after, all at once (`compile`).
    /// When wgpu or the driver refuses one, the pack is built again a program at a time, so that
    /// the program is skipped with its note as it always was.
    ///
    /// `cancel` set (the pack isn't wanted any more) stops the build between programs: a refusal
    /// whose `is_cancelled` is true.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        post: Post,
        screen: wgpu::TextureFormat,
        world: World<'_>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, Refused> {
        Self::with_progress(
            device,
            queue,
            adapter,
            post,
            screen,
            world,
            (cancel, &CompileProgress::default()),
        )
    }

    pub(in crate::gfx) fn with_progress(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        post: Post,
        screen: wgpu::TextureFormat,
        world: World<'_>,
        (cancel, progress): (&std::sync::atomic::AtomicBool, &CompileProgress),
    ) -> Result<Self, Refused> {
        use std::sync::atomic::Ordering;
        blend_capability::check(
            post.per_buffer_blending_required,
            adapter.get_downlevel_capabilities().flags,
        )?;
        let spare = (post.clone(), world.clone());
        let (built, jobs) = Self::build(device, queue, adapter, post, screen, world, true, cancel)?;
        let refused = compile(device, &jobs, cancel, progress);
        // Some pipelines may be left unmade: the pack can't draw.
        if cancel.load(Ordering::Relaxed) {
            return Err(Refused::cancelled(built.notes));
        }
        let Some((program, refused)) = refused else {
            return Ok(built);
        };
        log::warn!(
            "shader pack: {program} was refused ({refused}): building it again a program at a time"
        );
        drop((built, jobs));
        let (post, world) = spare;
        Self::build(device, queue, adapter, post, screen, world, false, cancel)
            .map(|(built, _)| built)
    }

    /// `new`'s work: with `defer`, the pipelines are left to make (the jobs returned).
    pub(super) fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        mut post: Post,
        screen: wgpu::TextureFormat,
        world: World<'_>,
        defer: bool,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(Self, Vec<Job>), Refused> {
        // What the pack's shaders need of its storage buffers, before its parts move out.
        let minimums = post.buffer_minimums();
        let features = device.features();
        let colors = ColorLayout::new(&post.config, features, adapter);
        let formats = &colors.formats;
        let mut notes = std::mem::take(&mut post.notes);
        notes.extend(std::mem::take(&mut post.config.notes));
        let mut sizes = post.sizes;
        // The blit writes colortex0 beside the depth buffer, at the render size.
        if sizes[0].take().is_some() {
            notes.push("size.buffer.colortex0: colortex0 keeps the render size".into());
        }
        let textures = pack_textures::upload(
            device,
            queue,
            std::mem::take(&mut post.textures),
            &mut notes,
        );
        let shadow_config = post.config.shadow.clone();
        let noise_size = post.config.noise_resolution.unwrap_or(256);
        let half_lives = post.config.half_lives;
        for (name, ticks) in horizon_shaders::HALF_LIVES.iter().zip(half_lives) {
            if let Some(t) = ticks {
                notes.push(format!("`{name}` is {t} ticks"));
            }
        }
        // shadowcolor2 to 7 only for a pack that names `HIGHER_SHADOWCOLOR`.
        let shadow_colors = (1u16 << post.shadow_colors) - 1;
        let custom_names = prepare_custom(&mut post.custom, &mut notes);
        let deferred_pre = pre_flips(&post.deferred_pre);
        let composite_pre = pre_flips(&post.composite_pre);
        let usage = programs::BufferUsage::new(deferred_pre | composite_pre);
        let draws = DrawUniforms::new(device);
        let shadow = ShadowLayout::new(
            shadow_config,
            shadow_colors,
            post.shadow_pass,
            formats,
            features,
            adapter,
        );
        let storage = StorageLayout::new(
            device, adapter, features, &colors, &mut post, minimums, &mut notes,
        );
        let gpu = storage.gpu;
        let mut depths = ModDepths::default();
        let mods = ModLayout::new(&post, &mut depths);
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &textures,
            images: &storage.images,
            left_out: &storage.left_out,
            buffers: &storage.buffers,
            indices: storage.indices.as_ref(),
            gpu,
            storable: storage.storable,
            shadow_storable: shadow.formats.map_or(0, |formats| {
                (0..SHADOW_COLORS)
                    .filter(|&i| gpu.storable(adapter, formats[i], features))
                    .fold(0, |mask, i| mask | 1 << i)
            }),
            shadow_colors,
            unblendable: colors.unblendable(&shadow, gpu, adapter),
            rgb: colors.rgb,
            packed: colors.packed,
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: (0..2)
                .filter(|&n| !shadow.config.nearest[n])
                .fold(0, |m, n| m | 1 << n),
            jobs: defer.then(Default::default),
            mod_depth_samplers: &mods.samplers,
            mod_uniforms: &mods.uniforms,
        };
        let block_ids = terrain_bindings(device, queue, &world, &notes)?;
        let mut builder = programs::ProgramBuilder {
            device,
            screen,
            pack: &pack,
            colors: &colors,
            shadow: &shadow,
            sizes: &sizes,
            custom_names: &custom_names,
            draws: &draws.layout,
            cancel,
            notes: &mut notes,
            buffers: &usage,
            images: programs::ImageUsage::default(),
            extra: ExtraPipeline::None,
        };
        let terrain_geometry = world.terrain.as_ref().map(|g| Geometry {
            ids: block_ids.as_ref().map(|i| &i.0),
            ..g.clone()
        });
        let split = plan::TerrainSplit {
            camera: post.terrain.is_some() && post.terrain_cutout.is_some(),
            shadow: post.shadow.is_some() && post.shadow_cutout.is_some(),
        };
        builder.extra = if features.contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST) {
            ExtraPipeline::TerrainDepthPrepass
        } else {
            ExtraPipeline::None
        };
        let terrain = builder.geometry(post.terrain.take(), terrain_geometry.as_ref());
        let terrain_cutout =
            builder.geometry(post.terrain_cutout.take(), terrain_geometry.as_ref());
        builder.extra = ExtraPipeline::None;
        let water = builder.geometry(post.water.take(), terrain_geometry.as_ref());
        // The shadow pass draws terrain faces from both sides, as Iris 1.11.7 does (#9033): a
        // cave ceiling faces away from the sun, and is often all that shadows the cave.
        let shadow_geometry = terrain_geometry.as_ref().map(|g| Geometry {
            cull: false,
            ..g.clone()
        });
        let mut shadow_plain = post.shadow_plain.take();
        // A GPU whose output limit refuses combined `shadow` with the per-part `hz_cutout`
        // varying falls back to `Post::shadow_plain` rather than losing terrain shadows.
        let shadow_terrain = builder.shadow_variant(
            post.shadow.take(),
            &mut shadow_plain,
            shadow_geometry.as_ref(),
            "shadow terrain with uniform cutout alpha test, as the GPU refused \
             the per-part varying",
        );
        let shadow_terrain_cutout =
            builder.geometry(post.shadow_cutout.take(), shadow_geometry.as_ref());
        // A GPU that refuses translucent terrain's program with the boats' water patches gets it
        // without them (`Post::shadow_water_plain`), rather than no translucent shadows at all.
        let mut plain = post.shadow_water_plain.take();
        let shadow_water = builder.shadow_variant(
            post.shadow_water.take(),
            &mut plain,
            shadow_geometry.as_ref(),
            "translucent terrain without the boats' water patches, as the GPU refused it with them",
        );
        let (hides_sky, hides_celestial) = (post.sky.is_some(), post.sky_textured.is_some());
        let sky = builder.sky(post.sky.take(), post.sky_textured.take(), &world);
        let entity_programs = programs::EntitySlots::take(&mut post);
        let entity_vertices = entity_programs.vertices(&builder);
        let entity_buffers = crate::gfx::pack_entities::buffers();
        let entity_geometry = entity_vertices
            .as_ref()
            .map(|e| Geometry::entity(&entity_buffers, &e.table, &world));
        let entities = builder
            .entities(entity_programs, entity_geometry.as_ref())
            .with_vertices(entity_vertices);
        let cloud_geometry = world.clouds.map(|layout| Geometry {
            // `RenderPipelines.clouds` culls them, and the mesh has faces turned away.
            cull: true,
            ..Geometry::entity(&entity_buffers, layout, &world)
        });
        let hides_clouds = post.clouds_off || post.clouds.is_some() && cloud_geometry.is_some();
        // Rain and snow test depth but never write it: Iris 1.11.7 left none of either in
        // `depthtex0`, whatever `rain.depth` said (probe packs of ours, #10492).
        let weather_geometry = world.weather.then(|| Geometry {
            buffers: &entity_buffers,
            table: None,
            depth_write: false,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: false,
        });
        let (hand, hand_water) = builder.hands(post.hand, post.hand_water, &world, &entity_buffers);
        let weather = builder
            .geometry(post.weather, weather_geometry.as_ref())
            .map(|rain| {
                let mut snow = rain.clone();
                snow.name = format!("{} (snow)", rain.name);
                // Each kind binds its own uniform block, so the two passes no longer share a
                // buffer whose contents the other kind can overwrite.
                snow.ubo = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Shader pack weather (snow)"),
                    size: rain.ubo.size(),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                snow.portal_ubo = None;
                snow.uploaded_block = UploadCache::new();
                [rain, snow]
            });
        let clouds = builder.geometry(post.clouds, cloud_geometry.as_ref());
        let lines = builder.lines(post.lines);
        let programs::Chains {
            mut passes,
            shadow_comp,
            mod_passes,
            bound_mod_slots,
            image_usage,
        } = builder.chains(
            post.programs,
            post.mod_programs,
            &mut post.shadow_comp,
            &world,
            &mut depths,
        )?;
        let stand_ins = pack_images::stand_ins(device, stand_ins.take());
        let mut geometry = plan::WorldPasses {
            terrain,
            terrain_cutout,
            water,
            shadow_terrain,
            shadow_terrain_cutout,
            shadow_water,
            sky,
            entities,
            clouds,
            lines,
            weather,
            hand,
            hand_water,
            mod_passes,
        };
        geometry.finish(split, &mut notes);
        let depth = geometry.depth_copies(&passes, &shadow_comp, depths.0.len());
        let shadow_targets = geometry.shadow_targets(
            device,
            &shadow,
            usage.shadow_doubled.get(),
            &passes,
            &shadow_comp,
            &mut notes,
        );
        log::info!(
            "shader pack: colortex buffers {:#b}, with two textures {:#b}",
            usage.used.get(),
            usage.doubled.get() & usage.used.get()
        );
        let blit = geometry.blit(device, &colors, &sizes, &passes);
        let copy = plan::screen_copy(device, "vs_uv", screen);
        let upscale = plan::screen_copy(device, "vs_screen", screen);
        let enlarge = plan::screen_enlarge(device, screen);
        let mips = geometry.mipmaps(
            device,
            formats,
            &mut passes,
            &sizes,
            deferred_pre | composite_pre,
            &mut notes,
        );
        let white = [255u8; 4];
        let black = [0u8; 4];
        let flat_normal = [128u8, 128, 255, 255];
        let jobs = (pack.jobs.as_ref())
            .map(std::cell::RefCell::take)
            .unwrap_or_default();
        let shadow_cache_eligible = geometry.shadow_cache_eligible(&shadow_comp);
        let shared_terrain_label =
            plan::shared_label(geometry.terrain.as_ref(), geometry.terrain_cutout.as_ref());
        let shared_shadow_terrain_label = plan::shared_label(
            geometry.shadow_terrain.as_ref(),
            geometry.shadow_terrain_cutout.as_ref(),
        );
        plan::preserve_rgb_alpha(&mut passes, &colors, image_usage.storage);
        let doubled = usage.doubled.get() & usage.used.get();
        let history = (1..BUFFERS)
            .filter(|&b| colors.clears[b].is_none())
            .fold(0u16, |m, b| m | 1 << b)
            & doubled;
        let history_copies = history_copies(
            &passes,
            &sizes,
            history,
            image_usage.geometry_or_compute
                | image_usage.storage
                | image_usage.copied
                | mips.unwritten_flips,
        );
        let built = Self {
            notes,
            setup_pending: true,
            passes,
            terrain: geometry.terrain,
            terrain_cutout: geometry.terrain_cutout,
            shared_terrain_label,
            prepass_tune: (!crate::gfx::tiled_solid_gpu(&adapter.get_info()))
                .then(|| crate::gfx::tune::Tune::new(&crate::gfx::tune::PACK_PREPASS)),
            water: geometry.water,
            sky: geometry.sky,
            entities: geometry.entities,
            clouds: geometry.clouds,
            cloud_draw: None,
            lines: geometry.lines,
            line_draw: None,
            hides_clouds,
            hides_sky,
            hides_celestial,
            sky_visibility: post.sky_visibility,
            sky_clear: colors.sky_clear,
            weather: geometry.weather,
            weather_draw: None,
            weather_generation: 0,
            hand: geometry.hand,
            hand_water: geometry.hand_water,
            mod_passes: geometry.mod_passes,
            colortex0_blendable: holds_floats(formats[0])
                && formats[0]
                    .guaranteed_format_features(features)
                    .flags
                    .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                && !pack.unblendable.contains(&formats[0]),
            bound_mod_slots,
            aux_depth_sampled: depth.aux_depth_sampled,
            mod_uniform_store: mods.uniforms,
            mod_draw_scratch: Vec::new(),
            export_depth: blit.export_depth,
            export_depth_group: None,
            depth1: depth.depth1,
            depth2: depth.depth2,
            water_mask: depth.water_mask,
            water_mask_dirty: true,
            shadow_targets,
            shadow_terrain: geometry.shadow_terrain,
            shadow_terrain_cutout: geometry.shadow_terrain_cutout,
            shared_shadow_terrain_label,
            portal_rect: [0.0; 4],
            portal_texture: None,
            shadow_water: geometry.shadow_water,
            shadow_comp,
            mipped: mips.mipped,
            mips_valid: 0,
            down: mips.down,
            draws,
            attribute_ids: None,
            block_ids,
            page_groups: HashMap::new(),
            gui_size: world.gui_size,
            timing: None,
            #[cfg(test)]
            recorded_solid_terrain_passes: Vec::new(),
            #[cfg(test)]
            recorded_shadow_terrain_passes: Vec::new(),
            #[cfg(test)]
            recorded_history_copies: 0,
            #[cfg(test)]
            recorded_post_loads: Vec::new(),
            #[cfg(test)]
            recorded_mipmaps: Vec::new(),
            center_depth: None,
            export_depth_since: None,
            custom: post.custom,
            atlas: world.atlas.as_ref().map(|a| a.0.clone()),
            material_maps: world.material_maps,
            paged_maps: [None, None],
            lightmap: world.lightmap,
            deferred_pre,
            composite_pre,
            formats: colors.formats,
            clears: colors.clears,
            rgb: colors.rgb,
            rgb_unset: true,
            used: usage.used.get(),
            doubled,
            history_copies,
            storage: image_usage.storage,
            copied: image_usage.copied,
            sizes,
            blit_depth: blit.blit_depth,
            blit_clears: blit.cleared,
            other_clears: blit.other_clears,
            blit_group: None,
            main: 0,
            targets: None,
            noise: pack_textures::noise(&textures)
                .cloned()
                .unwrap_or_else(|| noise(device, queue, noise_size)),
            dummy: texture(device, queue, "Shader pack stand-in", 1, &white),
            dummy_black: texture(device, queue, "Shader pack black stand-in", 1, &black),
            dummy_normal: texture(
                device,
                queue,
                "Shader pack normal stand-in",
                1,
                &flat_normal,
            ),
            images: {
                let mut images = storage.images;
                for (k, image) in images.iter_mut().enumerate() {
                    image.copied = image_usage.image_copied & 1 << k != 0;
                    image.snapshotted = image_usage.snapshotted & 1 << k != 0;
                }
                images
            },
            buffers: storage.buffers,
            indices: storage.indices,
            geometry_indices: GeometryIndicesCache::default(),
            shadow_culling: post.shadow_culling,
            gpu,
            zeros: None,
            stand_ins,
            dump: pack_images::Dump::new(),
            dummy_3d: texture_stand_in(
                device,
                "Shader pack 3D stand-in",
                wgpu::TextureDimension::D3,
            ),
            dummy_1d: texture_stand_in(
                device,
                "Shader pack 1D stand-in",
                wgpu::TextureDimension::D1,
            ),
            textures,
            shadow: (
                crate::gfx::pack_shadow::stand_in(device),
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Shader pack shadow"),
                    compare: Some(wgpu::CompareFunction::LessEqual),
                    ..Default::default()
                }),
            ),
            shadow_cleared: false,
            linear: sampler(
                device,
                wgpu::FilterMode::Linear,
                wgpu::AddressMode::ClampToEdge,
            ),
            nearest: sampler(
                device,
                wgpu::FilterMode::Nearest,
                wgpu::AddressMode::ClampToEdge,
            ),
            repeat: sampler(device, wgpu::FilterMode::Linear, wgpu::AddressMode::Repeat),
            nearest_repeat: sampler(device, wgpu::FilterMode::Nearest, wgpu::AddressMode::Repeat),
            atlas_sampler: device.create_sampler(&atlas_sampler_descriptor()),
            buffer_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Shader pack buffers"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
            blit: blit.blit,
            copy,
            upscale,
            enlarge,
            sharpness: 0.0,
            sharpness_buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Shader pack upscaling sharpness"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            final_target: None,
            given_up: 0,
            unchecked: (0, false),
            screen,
            uniforms: {
                let mut u = FrameUniforms::default();
                u.atlas = world.atlas.map_or([0; 2], |a| a.1);
                u.shadow = shadow.config;
                u.half_lives = half_lives;
                u
            },
            shadow_cache: Default::default(),
            shadow_cache_eligible,
            shadow_lods_hash: 0,
        };
        Ok((built, jobs))
    }

    /// `Renderer::finish_sequence_frame`: the centre depth the finished frame copied.
    pub fn take_center_depth(&mut self, device: &wgpu::Device) -> Result<(), String> {
        self.center_depth
            .as_mut()
            .ok_or("the shader pack copied no centre depth")?
            .take_completed(device)
            .map(|_| ())
    }

    /// Forgets what the pack kept from earlier frames, so the next frame draws as a freshly
    /// loaded pack's first: buffers, images, storage buffers and shadow maps start over (made
    /// again at their sizes when next drawn), the frame uniforms' history, the custom uniforms
    /// and the centre depth too. Compiled programs and the pack's textures stay.
    pub fn reset_history(&mut self, device: &wgpu::Device) {
        self.uniforms.reset_history();
        self.mod_uniform_store.reset_history();
        // A parsed pack's custom uniforms start at tick 0's seed, before any frame of the world.
        self.custom.restart_at(0);
        self.custom.forget_world();
        self.center_depth = None;
        self.export_depth_since = None;
        self.targets = None;
        self.main = 0;
        #[cfg(test)]
        self.recorded_post_loads.clear();
        #[cfg(test)]
        self.recorded_mipmaps.clear();
        self.mips_valid = 0;
        self.rgb_unset = true;
        self.final_target = None;
        self.blit_group = None;
        self.export_depth_group = None;
        self.page_groups.clear();
        for image in &mut self.images {
            image.reset_history();
        }
        self.buffers.reset_history();
        pack_images::reset_stand_ins(device, &mut self.stand_ins);
        if let Some(shadow) = &mut self.shadow_targets {
            shadow.reset_history(device, &self.uniforms.shadow);
        }
        self.shadow.0 = crate::gfx::pack_shadow::stand_in(device);
        self.shadow_cleared = false;
        self.shadow_cache = Default::default();
        self.setup_pending = true;
        self.portal_texture = None;
        self.portal_rect = [0.0; 4];
        let sky = self
            .sky
            .iter_mut()
            .flat_map(|s| s.basic.iter_mut().chain(&mut s.textured));
        let entities = self
            .entities
            .iter_mut()
            .flat_map(|e| e.passes.iter_mut().chain(&mut e.shadow).flatten());
        for pass in self
            .passes
            .iter_mut()
            .chain(&mut self.terrain)
            .chain(&mut self.terrain_cutout)
            .chain(&mut self.water)
            .chain(sky)
            .chain(entities)
            .chain(&mut self.clouds)
            .chain(&mut self.lines)
            .chain(self.weather.iter_mut().flatten())
            .chain(self.hand.iter_mut().map(|h| &mut h.0))
            .chain(&mut self.shadow_terrain)
            .chain(&mut self.shadow_terrain_cutout)
            .chain(&mut self.shadow_water)
            .chain(&mut self.shadow_comp)
            .chain(self.mod_passes.iter_mut().map(|m| &mut m.pass))
        {
            pass.reset_history();
        }
    }
}
