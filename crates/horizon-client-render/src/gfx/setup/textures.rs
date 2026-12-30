//! Prepare the shared sprite arrays, lightmap and atlas, then create their binding groups.

use super::*;

impl Setup<'_> {
    pub(in crate::gfx) fn world_bindings(
        &self,
        terrain: &TerrainProgram<'_>,
        scene: &ScenePipelines,
        textures: SpriteInputs<'_>,
        bound_arrays: u32,
    ) -> Result<PreparedBindings> {
        let Setup {
            device,
            queue,
            split,
            ..
        } = *self;
        let SpriteInputs {
            sprite_pixels,
            sprite_size,
            layers,
            sprite_mips,
            forcefield,
            animations,
            prepared,
        } = textures;
        let make_globals = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<Globals>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let globals = make_globals("Horizon globals");
        let hand_globals = make_globals("First-person hand globals");
        let celestial_after_solid_globals = make_globals("Sky celestial globals");
        let crosshair_globals = make_globals("Debug crosshair globals");
        let mirror_globals = make_globals("Water mirror globals");
        let mut prepared = match prepared {
            Some(prepared) => prepared.resplit(layers, split),
            None => PreparedTextures::with_split(
                sprite_pixels,
                sprite_size,
                layers,
                sprite_mips,
                forcefield,
                split,
            ),
        };
        let gl = self.info.backend == wgpu::Backend::Gl;
        let SpriteTextures {
            sprites: sprite_textures,
            levels: mip_levels,
            pbr: pbr_maps,
        } = prepared.sprite_textures(device, queue, gl, sprite_size, layers);
        let mut sprite_has_opaque_alpha = prepared.sprite_has_opaque_alpha;
        for anim in animations {
            if let Some(slot) = sprite_has_opaque_alpha.get_mut(anim.layer as usize)
                && !*slot
                && anim.has_opaque_alpha()
            {
                *slot = true;
            }
        }
        let material_animations = material_animate::MaterialAnimations::new(animations);
        let animations = animate::SpriteAnimator::new(
            device,
            animations,
            sprite_size,
            sprite_mips,
            &sprite_textures,
            split,
            scene.compute,
        );
        // Animated layers upload their own mip chains (whose alpha can
        // exceed the raw frames' above); fold in what those chains hold.
        for (layer, slot) in sprite_has_opaque_alpha.iter_mut().enumerate() {
            if !*slot && animations.layer_has_opaque_alpha(layer as u32) {
                *slot = true;
            }
        }
        let active_layer_words = animations.active_layer_words();
        let sprite_unused = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Block sprites (unused)"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: array_layers(1, gl),
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        let sprite_views = sprite_views(&sprite_textures, &sprite_unused, None, bound_arrays);
        let sprite_sampler = device.create_sampler(&sprite_sampler_descriptor(1));
        let sprite_nearest = device.create_sampler(&SPRITE_NEAREST);
        let lightmap = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Lightmap"),
            size: wgpu::Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                // A pack's core/lightmap draws the texture in place (`Lightmap.render`).
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let lightmap_view = lightmap.create_view(&Default::default());
        let lightmap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Lightmap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind = |label, globals: &wgpu::Buffer, sampler: &wgpu::Sampler| {
            terrain_group(
                device,
                label,
                &terrain.bindings,
                globals,
                &sprite_views,
                sampler,
                &lightmap_view,
                &lightmap_sampler,
                &scene.emission_stats.view,
            )
        };
        let group = bind("Horizon terrain resources", &globals, &sprite_sampler);
        let fluid_sampler = device.create_sampler(&fluid::SAMPLER);
        let fluid_group = bind("Still fluid resources", &globals, &fluid_sampler);
        let terrain_model_sampler = device.create_sampler(&terrain_model::MOVING_BLOCK_SAMPLER);
        let terrain_model_group = bind(
            "Native terrain model resources",
            &globals,
            &terrain_model_sampler,
        );
        let crosshair_group = bind(
            "Debug crosshair resources",
            &crosshair_globals,
            &sprite_sampler,
        );
        let mirror_group = bind("Water mirror resources", &mirror_globals, &sprite_sampler);

        let index_quads = 1 << 16;
        let indices = Renderer::quad_indices(device, index_quads)
            .ok_or("the graphics device did not take the terrain's index buffer")?;
        let instance_capacity = 4096;
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Section origins"),
            size: instance_capacity * 16,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let prepared_instance_capacity = 64;
        let prepared_instance_buffer = self.vertex_buffer(
            "Prepared model instances",
            prepared_instance_capacity * std::mem::size_of::<PreparedModelInstance>() as u64,
        );
        let outline = self.vertex_buffer("Outline", 32 * 2 * MAX_OUTLINE_EDGES);
        let debug_line_buffer = self.vertex_buffer("Debug lines", 32 * 4096);
        let bindings = WorldBindings {
            globals,
            hand_globals,
            celestial_after_solid_globals,
            crosshair_globals,
            mirror_globals,
            sprite_textures,
            mip_levels,
            pbr_maps,
            sprite_unused,
            sprite_views,
            sprite_sampler,
            sprite_nearest,
            lightmap,
            lightmap_view,
            lightmap_sampler,
            group,
            fluid_sampler,
            fluid_group,
            terrain_model_sampler,
            terrain_model_group,
            crosshair_group,
            mirror_group,
            index_quads,
            indices,
            instance_capacity,
            instances,
            prepared_instance_buffer,
            prepared_instance_capacity,
            outline,
            debug_line_buffer,
            animations,
            material_animations,
            sprite_has_opaque_alpha,
            active_layer_words,
        };
        Ok(PreparedBindings {
            bindings,
            prepared_atlas: prepared.atlas,
            forcefield_mips: prepared.forcefield,
        })
    }

    pub(in crate::gfx) fn entity_atlas(
        &self,
        prepared_atlas: Option<wgpu::Texture>,
        hud_atlas: (&[u8], u32, u32),
        glint: (&[u8], u32, u32),
        glint_armor: (&[u8], u32, u32),
    ) -> Result<EntityAtlas> {
        let Setup {
            device,
            adapter,
            queue,
            ..
        } = *self;
        let (atlas_pixels, atlas_width, atlas_height) = hud_atlas;
        let limit = self.max_side;
        if atlas_width.max(atlas_height) > limit {
            return Err(format!(
                "the shared atlas is {atlas_width}x{atlas_height}; this GPU allows {limit}x{limit}"
            )
            .into());
        }
        let mut atlas_usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            // COPY_SRC: a shader pack's weather copies the rain and snow sprites out.
            | wgpu::TextureUsages::COPY_SRC;
        if animate::SpriteAnimator::compute(adapter, device) {
            // STORAGE_BINDING: animated HUD/item/entity sprites update on the GPU (hud/animate.wgsl).
            atlas_usage |= wgpu::TextureUsages::STORAGE_BINDING;
        }
        let atlas = prepared_atlas.unwrap_or_else(|| {
            upload::create_texture_with_data(
                device,
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("Shared atlas"),
                    size: wgpu::Extent3d {
                        width: atlas_width,
                        height: atlas_height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: atlas_usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                atlas_pixels,
            )
        });
        let atlas_view = atlas.create_view(&Default::default());
        // vanilla's `GlintSampler`: enchanted_glint_item as its own texture,
        // repeated per pixel (`clamp: false`), linear without mipmaps
        // (`blur: true`).
        let glint_texture = |label, glint: (&[u8], u32, u32)| {
            let (glint_pixels, glint_width, glint_height) =
                if texture_within_limit(label, glint.1, glint.2, limit) {
                    glint
                } else {
                    (FALLBACK_TEXEL, 1, 1)
                };
            let texture = device.create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: glint_width,
                        height: glint_height,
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
                glint_pixels,
            );
            texture.create_view(&Default::default())
        };
        let glint_view = glint_texture("Enchanted glint", glint);
        let glint_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Glint"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // ARMOR_ENTITY_GLINT_TEXTURING's sampler is vanilla's GlintSampler: the
        // same repeat and linear filtering as the item glint.
        let glint_armor_view = glint_texture("Enchanted armor glint", glint_armor);
        Ok(EntityAtlas {
            atlas,
            atlas_view,
            glint_view,
            glint_armor_view,
            glint_sampler,
        })
    }
}
