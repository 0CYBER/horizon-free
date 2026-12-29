//! The block atlas of shader packs (spec 5.1, `atlasSize` in 5.2): packs sample one 2D atlas
//! with atlas coordinates, Horizon keeps block sprites in texture arrays. With a pack, every
//! layer is copied into the atlas, and an animated layer again whenever its frame changes.
//!
//! Flat draws, which read a table per sprite layer, get the game's own layout
//! ([`PackAtlas::stitched`]): every sprite at its own size, placed by vanilla's `Stitcher` with its
//! padding; this gives the `atlasSize` and spans our probes read in Iris 1.11.7. Other draws get
//! a grid of array-sized cells ([`PackAtlas::new`]).

#[path = "pack_atlas/atlases.rs"]
mod atlases;
#[path = "pack_atlas/section.rs"]
mod section;
pub(super) use section::{Face, TerrainInput};
#[path = "pack_atlas/stitch.rs"]
pub(crate) mod stitch;

pub(super) use atlases::{Atlases, Sprites};

pub(super) struct PackAtlas {
    texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Sprites per row.
    pub columns: u32,
    /// A sprite's edge in pixels, at the first level.
    pub sprite: u32,
    /// Layers per sprite array.
    split: u32,
    /// OptiFine/Iris separate ambient occlusion: pass vertex alpha to hz_Color.a.
    pub separate_ao: bool,
    /// The stitched layout, when the atlas has one.
    stitched: Option<Stitched>,
}

/// A stitched atlas: where each layer's sprite is, and the pipeline that draws them in.
struct Stitched {
    /// Each layer's sprite at the first level: its top left corner and its side.
    rects: Vec<[u32; 3]>,
    padding: u32,
    material: bool,
    pipeline: wgpu::RenderPipeline,
    /// One per sprite array.
    groups: Vec<wgpu::BindGroup>,
}

/// One sprite drawn into one level of a stitched atlas (`BLIT`'s instance).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlitSprite {
    /// The sprite's top left corner, side and padding at that level.
    rect: [i32; 4],
    /// Its layer in its array, the array's level it comes from, the atlas level's size.
    source: [u32; 4],
}

/// Draws sprites into a stitched atlas level, padding included: a pixel of the padding repeats
/// the sprite's nearest edge pixel, as vanilla's `animate_sprite` shaders do with a clamped sampler.
const BLIT: &str = r#"
struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) rect: vec4<i32>,
    @location(1) @interpolate(flat) source: vec2<u32>,
}
@group(0) @binding(0) var sprites: texture_2d_array<f32>;
@vertex
fn vs(@builtin(vertex_index) v: u32, @location(0) rect: vec4<i32>, @location(1) source: vec4<u32>) -> Out {
    var corners = array<vec2<f32>, 6>(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0));
    let pixel = vec2<f32>(rect.xy - rect.w) + corners[v] * f32(rect.z + 2 * rect.w);
    let size = vec2<f32>(source.zw);
    var out: Out;
    out.position = vec4(pixel.x / size.x * 2.0 - 1.0, 1.0 - pixel.y / size.y * 2.0, 0.0, 1.0);
    out.rect = rect;
    out.source = source.xy;
    return out;
}
fn sprite_texel(in: Out) -> vec2<i32> {
    return clamp(vec2<i32>(floor(in.position.xy)) - in.rect.xy, vec2(0), vec2(in.rect.z - 1));
}
@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return textureLoad(sprites, sprite_texel(in), i32(in.source.x), i32(in.source.y));
}
@fragment
fn fs_material(in: Out) -> @location(0) vec4<f32> {
    let texel = sprite_texel(in);
    let edge = i32(textureDimensions(sprites, 0).x);
    let sampled = min((texel * 2 + 1) * edge / (2 * in.rect.z), vec2(edge - 1));
    return textureLoad(sprites, sampled, i32(in.source.x), i32(in.source.y));
}
"#;

/// The side a layer of `sprite`-wide arrays has in a stitched atlas: its own, when the arrays
/// hold it scaled up by a power of two (else the array's).
fn atlas_side(native: u32, sprite: u32) -> u32 {
    if native == 0
        || native > sprite
        || !sprite.is_multiple_of(native)
        || !(sprite / native).is_power_of_two()
    {
        sprite
    } else {
        native
    }
}

/// `SpriteLoader.stitch`'s mip level: the option, lowered to fit the smallest sprite.
fn stitch_mip_level(sides: &[u32], option: u32) -> u32 {
    let mut lowest = 1u32 << option.min(16);
    let mut smallest = u32::MAX;
    for &side in sides {
        smallest = smallest.min(side);
        lowest = lowest.min(side & side.wrapping_neg());
    }
    let level = smallest.min(lowest).max(1).ilog2();
    level.min(option)
}

impl PackAtlas {
    /// Copies `layers` layers of `arrays` (`split` per array, `sprite` pixels wide, `levels`
    /// mip levels); `None` when the grid is larger than the device allows.
    pub fn new(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        split: u32,
        layers: u32,
        sprite: u32,
    ) -> Option<Self> {
        Self::with_levels(
            device,
            encoder,
            arrays,
            split,
            layers,
            sprite,
            arrays[0].mip_level_count(),
        )
    }

    /// Encoded material channels must select an existing texel, including at distance.
    pub fn material(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        split: u32,
        layers: u32,
    ) -> Option<Self> {
        Self::with_levels(device, encoder, arrays, split, layers, arrays[0].width(), 1)
    }

    fn with_levels(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        split: u32,
        layers: u32,
        sprite: u32,
        levels: u32,
    ) -> Option<Self> {
        let layers = layers.max(1);
        let columns = (f64::from(layers).sqrt().ceil() as u32).max(1);
        let rows = layers.div_ceil(columns);
        let max = device.limits().max_texture_dimension_2d;
        if columns * sprite > max || rows * sprite > max {
            return None;
        }
        // Levels past a sprite's single pixel would mix neighbours: stop there.
        let levels = levels.min(sprite.ilog2() + 1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Shader pack block atlas"),
            size: wgpu::Extent3d {
                width: columns * sprite,
                height: rows * sprite,
                depth_or_array_layers: 1,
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
        let view = texture.create_view(&Default::default());
        let atlas = Self {
            texture,
            view,
            columns,
            sprite,
            split,
            separate_ao: false,
            stitched: None,
        };
        atlas.copy(device, encoder, arrays, 0..layers);
        Some(atlas)
    }

    /// Every layer of `arrays` at its own size (`native`, its side before the arrays scaled it up
    /// to `sprite`), placed as vanilla's `Stitcher` places them with the padding of the Mipmap
    /// Levels option and the anisotropy bit; `None` when they don't fit the device.
    pub fn stitched(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        split: u32,
        sprite: u32,
        native: &[u32],
        mip_option: u32,
        anisotropy_bit: u32,
    ) -> Option<Self> {
        let sides: Vec<u32> = if native.is_empty() {
            vec![sprite]
        } else {
            native.iter().map(|&n| atlas_side(n, sprite)).collect()
        };
        // A level of the atlas comes from the arrays' level as many halvings further down.
        let array_levels = arrays[0].mip_level_count();
        let deepest = sides
            .iter()
            .map(|&s| (sprite / s).ilog2())
            .max()
            .unwrap_or(0);
        let mip =
            stitch_mip_level(&sides, mip_option).min(array_levels.saturating_sub(deepest + 1));
        let max = device.limits().max_texture_dimension_2d;
        let layout = stitch::stitch(&sides, mip, anisotropy_bit, max)?;
        let rects = layout
            .holders
            .iter()
            .zip(&sides)
            .map(|(&[x, y], &side)| [x + layout.padding, y + layout.padding, side])
            .collect();
        Some(Self::with_rects(
            device,
            encoder,
            arrays,
            split,
            sprite,
            [layout.width.max(1), layout.height.max(1)],
            rects,
            layout.padding,
            mip + 1,
            false,
        ))
    }

    /// Companion maps use the colour atlas's coordinates, not a second packing.
    pub fn material_for(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        layers: u32,
    ) -> Option<Self> {
        let Some(stitched) = &self.stitched else {
            return Self::material(device, encoder, arrays, self.split, layers);
        };
        Some(Self::with_rects(
            device,
            encoder,
            arrays,
            self.split,
            arrays[0].width(),
            self.size(),
            stitched.rects.clone(),
            stitched.padding,
            1,
            true,
        ))
    }

    fn with_rects(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        split: u32,
        sprite: u32,
        size: [u32; 2],
        rects: Vec<[u32; 3]>,
        padding: u32,
        levels: u32,
        material: bool,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Shader pack block atlas"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader pack atlas sprites"),
            source: wgpu::ShaderSource::Wgsl(BLIT.into()),
        });
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shader pack atlas sprites"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shader pack atlas sprites"),
            bind_group_layouts: &[Some(&group_layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Shader pack atlas sprites"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BlitSprite>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Sint32x4, 1 => Uint32x4],
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if material { "fs_material" } else { "fs" }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let groups = arrays
            .iter()
            .map(|array| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Shader pack atlas sprites"),
                    layout: &group_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&array.create_view(
                            &wgpu::TextureViewDescriptor {
                                dimension: Some(wgpu::TextureViewDimension::D2Array),
                                ..Default::default()
                            },
                        )),
                    }],
                })
            })
            .collect();
        let layers = rects.len() as u32;
        let atlas = Self {
            texture,
            view,
            columns: 1,
            sprite,
            split,
            separate_ao: false,
            stitched: Some(Stitched {
                rects,
                padding,
                material,
                pipeline,
                groups,
            }),
        };
        atlas.copy(device, encoder, arrays, 0..layers);
        atlas
    }

    /// Whether the sprites keep their own sizes ([`PackAtlas::stitched`]).
    pub fn is_stitched(&self) -> bool {
        self.stitched.is_some()
    }

    /// The table flat terrain reads (`hz_sprite_rects`): per layer, its sprite's top left corner
    /// (x | y << 16) and side, in atlas pixels.
    pub fn rects_table(&self) -> Vec<u32> {
        if let Some(stitched) = &self.stitched {
            return stitched
                .rects
                .iter()
                .flat_map(|&[x, y, side]| [x | (y << 16), side])
                .collect();
        }
        (0..self.columns * self.texture.height() / self.sprite)
            .flat_map(|layer| {
                let (x, y) = (layer % self.columns, layer / self.columns);
                [(x * self.sprite) | ((y * self.sprite) << 16), self.sprite]
            })
            .collect()
    }

    /// The atlas's size in pixels (`atlasSize`).
    pub fn size(&self) -> [u32; 2] {
        [self.texture.width(), self.texture.height()]
    }

    /// Copies `layers` from the sprite arrays again, every level.
    pub fn copy(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arrays: &[wgpu::Texture],
        layers: impl IntoIterator<Item = u32>,
    ) {
        if let Some(stitched) = &self.stitched {
            return self.draw_sprites(stitched, device, encoder, layers);
        }
        for layer in layers {
            let Some(array) = arrays.get((layer / self.split) as usize) else {
                continue;
            };
            let (column, row) = (layer % self.columns, layer / self.columns);
            for level in 0..self.texture.mip_level_count() {
                let edge = self.sprite >> level;
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: array,
                        mip_level: level,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer % self.split,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.texture,
                        mip_level: level,
                        origin: wgpu::Origin3d {
                            x: column * edge,
                            y: row * edge,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: edge,
                        height: edge,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }

    /// Draws `layers` into every level of a stitched atlas, from the arrays' level where each
    /// sprite has its own size.
    fn draw_sprites(
        &self,
        stitched: &Stitched,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        layers: impl IntoIterator<Item = u32>,
    ) {
        let mut layers: Vec<u32> = layers
            .into_iter()
            .filter(|&l| (l as usize) < stitched.rects.len())
            .collect();
        if layers.is_empty() {
            return;
        }
        layers.sort_unstable_by_key(|&l| (l / self.split, l));
        let levels = self.texture.mip_level_count();
        let mut sprites = Vec::with_capacity(layers.len() * levels as usize);
        for level in 0..levels {
            let size = [
                self.texture.width() >> level,
                self.texture.height() >> level,
            ];
            for &layer in &layers {
                let [x, y, side] = stitched.rects[layer as usize];
                sprites.push(BlitSprite {
                    rect: [x, y, side, stitched.padding].map(|v| (v >> level) as i32),
                    source: [
                        layer % self.split,
                        if stitched.material {
                            0
                        } else {
                            (self.sprite / side).ilog2() + level
                        },
                        size[0],
                        size[1],
                    ],
                });
            }
        }
        let buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("Shader pack atlas sprites"),
                contents: bytemuck::cast_slice(&sprites),
                usage: wgpu::BufferUsages::VERTEX,
            },
        );
        let per_level = layers.len() as u32;
        for level in 0..levels {
            let view = self.texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack atlas sprites"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&stitched.pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            let first = level * per_level;
            let mut start = 0;
            while start < layers.len() {
                let array = layers[start] / self.split;
                let end = start
                    + layers[start..]
                        .iter()
                        .take_while(|&&l| l / self.split == array)
                        .count();
                if let Some(group) = stitched.groups.get(array as usize) {
                    pass.set_bind_group(0, group, &[]);
                    pass.draw(0..6, first + start as u32..first + end as u32);
                }
                start = end;
            }
        }
    }
}

/// GLSL: terrain.wgsl's `section_corner` over the arena page (`hz_vertices`), by quad: a
/// vertex's words as `TerrainVertex` holds them (position, then UV, layer with light, colour),
/// from vertices below `PACKED_BASE` or a compact record past it. Records
/// give back their quad's vertices bit for bit, so packs read either layout alike.
/// `hz_arena_corner`: a vertex's position and UV words; `hz_record_corner`: corner `k`'s of the
/// record `lo`, `hi`; `hz_record_rest`: its layer-with-light and colour words.
const CORNER_FN: &str = "void hz_arena_corner(uint hz_av, out uvec3 hz_p, out uint hz_uv) {\n    \
    uint hz_w = hz_av * 6u;\n    \
    hz_p = uvec3(hz_vertices[hz_w], hz_vertices[hz_w + 1u], hz_vertices[hz_w + 2u]);\n    \
    hz_uv = hz_vertices[hz_w + 3u];\n\
}\n\
void hz_fluid_corner(uint hz_w, vec3 hz_block, out uvec3 hz_p, out uint hz_uv) {\n    \
    uvec3 hz_delta = uvec3(hz_vertices[hz_w], hz_vertices[hz_w + 1u], hz_vertices[hz_w + 2u]);\n    \
    hz_p = floatBitsToUint(hz_block + uintBitsToFloat(hz_delta));\n    \
    hz_uv = hz_vertices[hz_w + 3u];\n\
}\n\
uint hz_corner_offset(uint hz_rel, uint hz_side, uint hz_du, uint hz_dw) {\n    \
    return hz_rel == 0u ? hz_side : (hz_rel == 1u ? hz_du : hz_dw);\n\
}\n\
void hz_record_corner(uvec3 hz_lo, uvec3 hz_hi, uint hz_k, out uvec3 hz_p, out uint hz_uv) {\n    \
    bool hz_rect = (hz_hi.z & 0x40000000u) != 0u;\n    \
    uint hz_o = (hz_hi.z >> 12u) & 0x3ffffu;\n    \
    uvec3 hz_block = uvec3(hz_o & 15u, (hz_o >> 4u) & 15u, (hz_o >> 8u) & 15u);\n    \
    uint hz_axis = (hz_rect ? hz_hi.z >> 20u : hz_o >> 12u) & 3u;\n    \
    uint hz_side = (hz_o >> 14u) & 1u;\n    \
    uint hz_start = (hz_rect ? hz_hi.z >> 22u : hz_o >> 15u) & 3u;\n    \
    uint hz_dir = (hz_rect ? hz_hi.z >> 24u : hz_o >> 17u) & 1u;\n    \
    uint hz_step = (hz_start + (hz_dir == 1u ? 4u - hz_k : hz_k)) & 3u;\n    \
    uint hz_du = (hz_step == 1u || hz_step == 2u) ? 1u : 0u;\n    \
    uint hz_dw = hz_step >= 2u ? 1u : 0u;\n    \
    float hz_scale = 1.0;\n    \
    if (hz_rect) {\n        \
        hz_block = uvec3(0u);\n        \
        hz_side = hz_lo.y & 511u;\n        \
        hz_du = ((hz_lo.y >> 9u) & 511u) + hz_du * (((hz_lo.y >> 27u) & 15u) + 1u);\n        \
        hz_dw = ((hz_lo.y >> 18u) & 511u) + hz_dw * (((hz_hi.z >> 16u) & 15u) + 1u);\n        \
        hz_scale = 0.0625;\n    \
    }\n    \
    uvec3 hz_pos = hz_block + uvec3(hz_corner_offset((3u - hz_axis) % 3u, hz_side, hz_du, hz_dw),\n        \
        hz_corner_offset((4u - hz_axis) % 3u, hz_side, hz_du, hz_dw),\n        \
        hz_corner_offset((5u - hz_axis) % 3u, hz_side, hz_du, hz_dw));\n    \
    uint hz_sel = hz_lo.z >> 24u;\n    \
    uint hz_u = (hz_lo.z >> (6u * ((hz_sel >> (2u * hz_k)) & 1u))) & 63u;\n    \
    uint hz_v = (hz_lo.z >> (12u + 6u * ((hz_sel >> (2u * hz_k + 1u)) & 1u))) & 63u;\n    \
    hz_p = floatBitsToUint(vec3(hz_pos) * hz_scale);\n    \
    hz_uv = (hz_u << 10u) | (hz_v << 26u);\n\
}\n\
uvec2 hz_record_rest(uvec3 hz_lo, uvec3 hz_hi, uint hz_k) {\n    \
    bool hz_rect = (hz_hi.z & 0x40000000u) != 0u;\n    \
    uint hz_l = hz_k == 0u ? hz_hi.x >> 16u : (hz_k == 1u ? hz_hi.y\n        \
        : (hz_k == 2u ? hz_hi.y >> (hz_rect ? 16u : 12u) : hz_hi.z));\n    \
    if (hz_rect) {\n        \
        return uvec2((hz_hi.x & 0xffffu) | ((hz_l & 0xffffu) << 16u), hz_lo.x);\n    \
    }\n    \
    uint hz_pl = ((hz_l & 63u) << 2u) | (((hz_l >> 6u) & 63u) << 10u);\n    \
    uint hz_g = (hz_lo.y >> (8u * hz_k)) & 255u;\n    \
    uint hz_t = hz_lo.x;\n    \
    uint hz_code = hz_k == 1u ? (hz_hi.x >> 28u) & 7u : (hz_k == 2u ? (hz_hi.y >> 24u) & 7u\n        \
        : (hz_k == 3u ? (hz_hi.y >> 27u) & 7u : 0u));\n    \
    uint hz_alpha = hz_code == 0u ? hz_t & 0xff000000u : (hz_code * 51u) << 24u;\n    \
    uint hz_c = (hz_g * ((hz_t >> 16u) & 255u) / 255u) | ((hz_g * ((hz_t >> 8u) & 255u) / 255u) << 8u)\n        \
        | ((hz_g * (hz_t & 255u) / 255u) << 16u) | hz_alpha;\n    \
    return uvec2((hz_hi.x & 0xffffu) | (hz_pl << 16u), hz_c);\n\
}\n\
void hz_box_corner(uvec3 hz_lo, uvec3 hz_hi, uvec3 hz_lower, uvec3 hz_upper, uint hz_k,\n    \
    out uvec3 hz_p, out uint hz_uv) {\n    \
    uint hz_sides = hz_hi.z >> (16u + 3u * hz_k);\n    \
    hz_p = uvec3((hz_sides & 1u) != 0u ? hz_upper.x : hz_lower.x,\n        \
        (hz_sides & 2u) != 0u ? hz_upper.y : hz_lower.y,\n        \
        (hz_sides & 4u) != 0u ? hz_upper.z : hz_lower.z);\n    \
    uint hz_sel = hz_lo.z >> 24u;\n    \
    uint hz_u = (hz_lo.z >> (6u * ((hz_sel >> (2u * hz_k)) & 1u))) & 63u;\n    \
    uint hz_v = (hz_lo.z >> (12u + 6u * ((hz_sel >> (2u * hz_k + 1u)) & 1u))) & 63u;\n    \
    hz_uv = (hz_u << 10u) | (hz_v << 26u);\n\
}\n\
uvec2 hz_box_rest(uvec3 hz_lo, uvec3 hz_hi, uint hz_k) {\n    \
    uint hz_l = hz_k == 0u ? (hz_hi.x >> 16u) & 0xfffu : (hz_k == 1u ? hz_hi.y & 0xfffu\n        \
        : (hz_k == 2u ? (hz_hi.y >> 12u) & 0xfffu : ((hz_hi.x >> 28u) << 8u) | (hz_hi.y >> 24u)));\n    \
    uint hz_pl = ((hz_l & 63u) << 2u) | (((hz_l >> 6u) & 63u) << 10u);\n    \
    uint hz_c = hz_lo.x;\n    \
    if ((hz_hi.z & 0x20000000u) != 0u) {\n        \
        uint hz_g = (hz_lo.y >> (8u * hz_k)) & 255u;\n        \
        uint hz_t = hz_lo.x;\n        \
        hz_c = (hz_g * ((hz_t >> 16u) & 255u) / 255u) | ((hz_g * ((hz_t >> 8u) & 255u) / 255u) << 8u)\n            \
            | ((hz_g * (hz_t & 255u) / 255u) << 16u) | (hz_t & 0xff000000u);\n    \
    }\n    \
    return uvec2((hz_hi.x & 0xffffu) | (hz_pl << 16u), hz_c);\n\
}\n\
void hz_far_corner(uvec3 hz_lo, uvec3 hz_hi, uint hz_k, out uvec3 hz_p, out uint hz_uv) {\n    \
    uint hz_axis = hz_hi.z & 3u;\n    \
    uint hz_rev = (hz_hi.z >> 2u) & 1u;\n    \
    float hz_plane = float(int(hz_lo.z));\n    \
    float hz_u0 = float(int(hz_hi.x));\n    \
    float hz_v0 = float(int(hz_hi.y));\n    \
    float hz_u1 = hz_u0 + float((hz_hi.z >> 3u) & 0x7ffu);\n    \
    float hz_v1 = hz_v0 + float((hz_hi.z >> 14u) & 0x7ffu);\n    \
    uint hz_c = hz_rev == 1u ? (3u - hz_k) : hz_k;\n    \
    float hz_fv = hz_c <= 1u ? hz_v1 : hz_v0;\n    \
    bool hz_first = hz_c == 0u || hz_c == 3u;\n    \
    float hz_fu = hz_axis == 2u ? (hz_first ? hz_u1 : hz_u0) : (hz_first ? hz_u0 : hz_u1);\n    \
    vec3 hz_pos = vec3(hz_fu, hz_plane, hz_fv);\n    \
    if (hz_axis == 1u) {\n        \
        hz_pos = vec3(hz_fu, hz_fv, hz_plane);\n    \
    } else if (hz_axis == 2u) {\n        \
        hz_pos = vec3(hz_plane, hz_fv, hz_fu);\n    \
    }\n    \
    bool hz_mirror = (hz_hi.z & 0x02000000u) != 0u;\n    \
    float hz_tex_u = hz_mirror && hz_axis != 0u ? hz_u1 - hz_fu : hz_fu - hz_u0;\n    \
    float hz_tex_v = hz_mirror && hz_axis == 0u ? hz_fv - hz_v0 : hz_v1 - hz_fv;\n    \
    uvec2 hz_fuv = uvec2(vec2(hz_tex_u, hz_tex_v) * 32.0);\n    \
    hz_p = floatBitsToUint(hz_pos);\n    \
    hz_uv = hz_fuv.x | (hz_fuv.y << 16u);\n\
}\n\
void hz_far_narrow_expand(uvec3 hz_nw, out uvec3 hz_lo, out uvec3 hz_hi) {\n    \
    uint hz_tag = hz_nw.y >> 29u;\n    \
    uint hz_axis = hz_tag >> 1u;\n    \
    uint hz_rev = hz_tag & 1u;\n    \
    uint hz_shift = (hz_nw.y >> 24u) & 0xfu;\n    \
    uint hz_mirror = (hz_nw.y >> 3u) & 0x02000000u;\n    \
    uint hz_light = ((hz_nw.y >> 12u) & 0x00f0u) | ((hz_nw.y >> 8u) & 0xf000u);\n    \
    uint hz_loy = (hz_nw.y & 0xffffu) | (hz_light << 16u);\n    \
    uint hz_pl; uint hz_u0; uint hz_v0; uint hz_du; uint hz_dv;\n    \
    if (hz_axis == 0u) {\n        \
        hz_pl = uint(int(hz_nw.z >> 16u) - ((hz_nw.z & 0x80000000u) != 0u ? 65536 : 0));\n        \
        hz_u0 = (hz_nw.z & 0xfu) << hz_shift;\n        \
        hz_v0 = ((hz_nw.z >> 4u) & 0xfu) << hz_shift;\n        \
        hz_du = (((hz_nw.z >> 8u) & 0xfu) + 1u) << hz_shift;\n        \
        hz_dv = (((hz_nw.z >> 12u) & 0xfu) + 1u) << hz_shift;\n    \
    } else {\n        \
        hz_pl = (hz_nw.z & 0x1fu) << hz_shift;\n        \
        hz_u0 = ((hz_nw.z >> 5u) & 0xfu) << hz_shift;\n        \
        hz_v0 = uint(int((hz_nw.z >> 13u) & 0x3ffu) - 256);\n        \
        hz_du = (((hz_nw.z >> 9u) & 0xfu) + 1u) << hz_shift;\n        \
        hz_dv = ((hz_nw.z >> 23u) & 0x1ffu) + 1u;\n    \
    }\n    \
    hz_lo = uvec3(hz_nw.x, hz_loy, hz_pl);\n    \
    hz_hi = uvec3(hz_u0, hz_v0, hz_axis | (hz_rev << 2u) | (hz_du << 3u) | (hz_dv << 14u) | hz_mirror);\n\
}\n";

/// GLSL: a flat-drawn vertex's inputs, and its quad's four corners' positions (`hz_cp0`..) and
/// UV words (`hz_uv0`..), pulled from the arena page as terrain.wgsl's `vs_section_flat` pulls
/// them (`CORNER_FN`): a record is read once for all four, and only the vertex's own light and
/// colour are worked out. `hz_slot`: the slot its block is found by (`hz_block_slots`, 64 a
/// block). The colour as the vertex fetch converts a Unorm8x4 (terrain.wgsl's `unorm8x4`).
const PULL_FLAT: &str = "    uint hz_qv = uint(gl_VertexIndex);\n    \
    uint hz_own = hz_qv & 3u;\n    \
    uint hz_av = hz_qv & ~3u;\n    \
    uint hz_slot = hz_qv;\n    \
    bool hz_far = false;\n    \
    bool hz_rec = false;\n    \
    bool hz_box = false;\n    \
    uvec3 hz_lo = uvec3(0u);\n    \
    uvec3 hz_hi = uvec3(0u);\n    \
    bool hz_fluid = hz_av >= 0x60000000u;\n    \
    bool hz_sourced = hz_av >= 0x40000000u;\n    \
    uvec2 hz_inline = uvec2(0u);\n    \
    if (hz_fluid) {\n        \
        uint hz_r = (hz_av - 0x60000000u) >> 2u;\n        \
        hz_slot = hz_r / 3u;\n        \
        hz_lo = uvec3(hz_vertices[2u * hz_r], hz_vertices[2u * hz_r + 1u], 0u);\n        \
        hz_rec = (hz_lo.y & 0x80000000u) == 0u;\n        \
        if (!hz_rec) {\n            \
            uint hz_s = 2u * (hz_r + (hz_lo.y & 0x7fffffffu));\n            \
            hz_inline = uvec2(hz_vertices[hz_s], hz_vertices[hz_s + 1u]);\n            \
            hz_av = hz_slot + hz_lo.x;\n        \
        }\n    \
    } else if (hz_sourced) {\n        \
        uint hz_r = (hz_av - 0x40000000u) >> 2u;\n        \
        uint hz_nw = hz_r * 3u;\n        \
        uvec3 hz_n = uvec3(hz_vertices[hz_nw], hz_vertices[hz_nw + 1u], hz_vertices[hz_nw + 2u]);\n        \
        hz_slot = hz_r >> 1u;\n        \
        if ((hz_n.z & 0x80000000u) != 0u) {\n            \
            hz_inline = uvec2(hz_n.y, hz_n.z & 0x3ffffu);\n            \
            hz_slot += hz_n.x;\n            \
            uint hz_rw = hz_slot * 6u;\n            \
            hz_lo = uvec3(hz_vertices[hz_rw], hz_vertices[hz_rw + 1u], hz_vertices[hz_rw + 2u]);\n            \
            hz_hi = uvec3(hz_vertices[hz_rw + 3u], hz_vertices[hz_rw + 4u], hz_vertices[hz_rw + 5u]);\n            \
            hz_box = (hz_hi.z & 0xc0000000u) == 0xc0000000u;\n            \
            hz_rec = (hz_hi.z & 0x80000000u) == 0u || hz_box;\n            \
            hz_av = hz_slot + (hz_box ? hz_hi.z & 0xffffu : hz_lo.x);\n        \
        } else {\n            \
            uint hz_base = 6u * ((hz_slot & ~3u) + 4u * ((hz_n.z >> 21u) & 0x3ffu));\n            \
            uint hz_m = hz_base - 3u * ((hz_n.x >> 24u) + 1u);\n            \
            uint hz_g = hz_base + ((hz_n.y >> 24u) | (((hz_n.z >> 18u) & 7u) << 8u));\n            \
            uint hz_alpha = hz_vertices[hz_g + 1u];\n            \
            hz_lo = uvec3(hz_vertices[hz_m] | (hz_alpha << 24u), hz_vertices[hz_g], hz_vertices[hz_m + 1u]);\n            \
            hz_hi = uvec3(hz_vertices[hz_m + 2u] | ((hz_n.x & 0xfffu) << 16u) | (hz_alpha & 0xf0000000u),\n                \
                ((hz_n.x >> 12u) & 0xfffu) | ((hz_n.y & 0xfffu) << 12u) | ((hz_alpha & 0x0ff00000u) << 4u),\n                \
                ((hz_n.y >> 12u) & 0xfffu) | ((hz_n.z & 0x3ffffu) << 12u));\n            \
            hz_rec = true;\n            \
            hz_inline = uvec2(hz_vertices[hz_m - 3u], (hz_n.z & 0xfffu) | (hz_vertices[hz_m - 2u] << 12u));\n        \
        }\n    \
    } else if (hz_av >= 0x30000000u) {\n        \
        hz_far = true;\n        \
        uint hz_r = (hz_av - 0x30000000u) >> 2u;\n        \
        hz_slot = hz_r >> 1u;\n        \
        uint hz_nrw = hz_r * 3u;\n        \
        uvec3 hz_nw = uvec3(hz_vertices[hz_nrw], hz_vertices[hz_nrw + 1u], hz_vertices[hz_nrw + 2u]);\n        \
        if ((hz_nw.y >> 29u) == 7u) {\n            \
            hz_slot = hz_slot + hz_nw.x;\n            \
            uint hz_rw = hz_slot * 6u;\n            \
            hz_lo = uvec3(hz_vertices[hz_rw], hz_vertices[hz_rw + 1u], hz_vertices[hz_rw + 2u]);\n            \
            hz_hi = uvec3(hz_vertices[hz_rw + 3u], hz_vertices[hz_rw + 4u], hz_vertices[hz_rw + 5u]);\n            \
            hz_rec = (hz_hi.z & 0x80000000u) == 0u;\n            \
            hz_av = hz_slot + hz_lo.x;\n        \
        } else {\n            \
            hz_far_narrow_expand(hz_nw, hz_lo, hz_hi);\n            \
            hz_rec = true;\n            \
            hz_av = hz_slot;\n        }\n    \
    } else if (hz_av >= 0x20000000u && hz_av < 0x30000000u) {\n        \
        hz_far = true;\n        \
        hz_slot = (hz_av - 0x20000000u) >> 2u;\n        \
        uint hz_rw = hz_slot * 6u;\n        \
        hz_lo = uvec3(hz_vertices[hz_rw], hz_vertices[hz_rw + 1u], hz_vertices[hz_rw + 2u]);\n        \
        hz_hi = uvec3(hz_vertices[hz_rw + 3u], hz_vertices[hz_rw + 4u], hz_vertices[hz_rw + 5u]);\n        \
        hz_rec = (hz_hi.z & 0x80000000u) == 0u;\n        \
        hz_av = hz_slot + hz_lo.x;\n    \
    } else if (hz_av >= 0x10000000u) {\n        \
        hz_slot = (hz_av - 0x10000000u) >> 2u;\n        \
        uint hz_rw = hz_slot * 6u;\n        \
        hz_lo = uvec3(hz_vertices[hz_rw], hz_vertices[hz_rw + 1u], hz_vertices[hz_rw + 2u]);\n        \
        hz_hi = uvec3(hz_vertices[hz_rw + 3u], hz_vertices[hz_rw + 4u], hz_vertices[hz_rw + 5u]);\n        \
        hz_box = (hz_hi.z & 0xc0000000u) == 0xc0000000u;\n        \
        hz_rec = (hz_hi.z & 0x80000000u) == 0u || hz_box;\n        \
        hz_av = hz_slot + (hz_box ? hz_hi.z & 0xffffu : hz_lo.x);\n    \
    }\n    \
    uvec3 hz_cp0; uvec3 hz_cp1; uvec3 hz_cp2; uvec3 hz_cp3;\n    \
    uint hz_uv0; uint hz_uv1; uint hz_uv2; uint hz_uv3;\n    \
    uvec2 hz_rest;\n    \
    if (hz_rec && hz_fluid) {\n        \
        uint hz_base = 6u * ((hz_slot & ~3u) + 4u * ((hz_lo.y >> 12u) & 0xfffu));\n        \
        uint hz_m = 2u * (hz_lo.x >> 24u);\n        \
        uint hz_s = hz_base + hz_m;\n        \
        hz_inline = uvec2(hz_vertices[hz_s], hz_vertices[hz_s + 1u] | (hz_lo.x & 0xfffu));\n        \
        uint hz_w = hz_base + 16u * (hz_lo.y & 0xfffu);\n        \
        vec3 hz_block = vec3(uvec3(hz_lo.x & 15u, (hz_lo.x >> 4u) & 15u, (hz_lo.x >> 8u) & 15u));\n        \
        hz_fluid_corner(hz_w, hz_block, hz_cp0, hz_uv0);\n        \
        hz_fluid_corner(hz_w + 4u, hz_block, hz_cp1, hz_uv1);\n        \
        hz_fluid_corner(hz_w + 8u, hz_block, hz_cp2, hz_uv2);\n        \
        hz_fluid_corner(hz_w + 12u, hz_block, hz_cp3, hz_uv3);\n        \
        uint hz_l = hz_lo.x >> 12u;\n        \
        uint hz_pl = ((hz_l & 63u) << 2u) | (((hz_l >> 6u) & 63u) << 10u);\n        \
        hz_rest = uvec2(hz_vertices[hz_base - hz_m - 1u] | (hz_pl << 16u), hz_vertices[hz_base - hz_m - 2u]);\n    \
    } else if (hz_rec && hz_far) {\n        \
        hz_far_corner(hz_lo, hz_hi, 0u, hz_cp0, hz_uv0);\n        \
        hz_far_corner(hz_lo, hz_hi, 1u, hz_cp1, hz_uv1);\n        \
        hz_far_corner(hz_lo, hz_hi, 2u, hz_cp2, hz_uv2);\n        \
        hz_far_corner(hz_lo, hz_hi, 3u, hz_cp3, hz_uv3);\n        \
        hz_rest = uvec2(hz_lo.y, hz_lo.x);\n    \
    } else if (hz_box) {\n        \
        uint hz_ew = hz_av * 6u;\n        \
        uvec3 hz_el = uvec3(hz_vertices[hz_ew], hz_vertices[hz_ew + 1u], hz_vertices[hz_ew + 2u]);\n        \
        uvec3 hz_eh = uvec3(hz_vertices[hz_ew + 3u], hz_vertices[hz_ew + 4u], hz_vertices[hz_ew + 5u]);\n        \
        hz_box_corner(hz_lo, hz_hi, hz_el, hz_eh, 0u, hz_cp0, hz_uv0);\n        \
        hz_box_corner(hz_lo, hz_hi, hz_el, hz_eh, 1u, hz_cp1, hz_uv1);\n        \
        hz_box_corner(hz_lo, hz_hi, hz_el, hz_eh, 2u, hz_cp2, hz_uv2);\n        \
        hz_box_corner(hz_lo, hz_hi, hz_el, hz_eh, 3u, hz_cp3, hz_uv3);\n        \
        hz_rest = hz_box_rest(hz_lo, hz_hi, hz_own);\n    \
    } else if (hz_rec) {\n        \
        hz_record_corner(hz_lo, hz_hi, 0u, hz_cp0, hz_uv0);\n        \
        hz_record_corner(hz_lo, hz_hi, 1u, hz_cp1, hz_uv1);\n        \
        hz_record_corner(hz_lo, hz_hi, 2u, hz_cp2, hz_uv2);\n        \
        hz_record_corner(hz_lo, hz_hi, 3u, hz_cp3, hz_uv3);\n        \
        hz_rest = hz_record_rest(hz_lo, hz_hi, hz_own);\n    \
    } else {\n        \
        hz_arena_corner(hz_av, hz_cp0, hz_uv0);\n        \
        hz_arena_corner(hz_av + 1u, hz_cp1, hz_uv1);\n        \
        hz_arena_corner(hz_av + 2u, hz_cp2, hz_uv2);\n        \
        hz_arena_corner(hz_av + 3u, hz_cp3, hz_uv3);\n        \
        uint hz_ow = (hz_av + hz_own) * 6u;\n        \
        hz_rest = uvec2(hz_vertices[hz_ow + 4u], hz_vertices[hz_ow + 5u]);\n    \
    }\n    \
    uvec3 hz_vp = hz_own == 0u ? hz_cp0 : (hz_own == 1u ? hz_cp1 : (hz_own == 2u ? hz_cp2 : hz_cp3));\n    \
    uvec3 hz_vr = uvec3(hz_own == 0u ? hz_uv0 : (hz_own == 1u ? hz_uv1 : (hz_own == 2u ? hz_uv2 : hz_uv3)), hz_rest);\n    \
    hz_v_pos = uintBitsToFloat(hz_vp);\n    \
    hz_v_uv = uvec2(hz_vr.x & 65535u, hz_vr.x >> 16u);\n    \
    hz_v_layer = hz_vr.y & 65535u;\n    \
    hz_v_light = uvec2((hz_vr.y >> 16u) & 255u, hz_vr.y >> 24u);\n    \
    hz_v_color = vec4(float(hz_vr.z & 255u), float((hz_vr.z >> 8u) & 255u), float((hz_vr.z >> 16u) & 255u),\n        \
        float(hz_vr.z >> 24u)) * (1.0 / 255.0);\n";

/// GLSL: the face normal and tangent of a flat-drawn vertex, from its quad's first three corners
/// (`PULL_FLAT`'s corners: four consecutive vertex indices, in either layout).
const FACE: &str = "    vec3 hz_p0 = uintBitsToFloat(hz_cp0);\n    \
    vec3 hz_p1 = uintBitsToFloat(hz_cp1);\n    \
    vec3 hz_p2 = uintBitsToFloat(hz_cp2);\n    \
    uvec3 hz_w = uvec3(hz_uv0, hz_uv1, hz_uv2);\n    \
    vec2 hz_t0 = vec2(hz_w.x & 65535u, hz_w.x >> 16u);\n    \
    vec2 hz_d1 = vec2(hz_w.y & 65535u, hz_w.y >> 16u) - hz_t0;\n    \
    vec2 hz_d2 = vec2(hz_w.z & 65535u, hz_w.z >> 16u) - hz_t0;\n    \
    uint hz_w3 = hz_uv3;\n    \
    vec2 hz_t3 = vec2(hz_w3 & 65535u, hz_w3 >> 16u);\n    \
    hz_mid = (clamp(hz_t0 * hz_uv_scale, 0.0, 1.0) + clamp((hz_t0 + hz_d1) * hz_uv_scale, 0.0, 1.0)\n        \
        + clamp((hz_t0 + hz_d2) * hz_uv_scale, 0.0, 1.0) + clamp(hz_t3 * hz_uv_scale, 0.0, 1.0)) * 0.25;\n    \
    vec3 hz_e1 = hz_p1 - hz_p0;\n    \
    vec3 hz_e2 = hz_p2 - hz_p0;\n    \
    vec3 hz_n = cross(hz_e1, hz_e2);\n    \
    if (dot(hz_n, hz_n) > 1e-12) {\n        \
        hz_Normal = normalize(hz_n);\n        \
        float hz_r = hz_d1.x * hz_d2.y - hz_d2.x * hz_d1.y;\n        \
        vec3 hz_t = (hz_e1 * hz_d2.y - hz_e2 * hz_d1.y) * sign(hz_r);\n        \
        vec3 hz_b = (hz_e2 * hz_d1.x - hz_e1 * hz_d2.x) * sign(hz_r);\n        \
        if (dot(hz_t, hz_t) > 1e-12) {\n            \
            hz_t = normalize(hz_t - hz_Normal * dot(hz_Normal, hz_t));\n            \
            hz_tangent = vec4(hz_t, dot(cross(hz_t, hz_Normal), hz_b) < 0.0 ? -1.0 : 1.0);\n        \
        }\n    \
    }\n";

/// GLSL: whether a terrain vertex's quad is solid terrain rather than cutout. Solid: the quads
/// over opaque texels and opaque leaves (`mesher::OPAQUE_LAYER`), as vanilla picks
/// `ChunkSectionLayer.SOLID` per quad (`FaceBakery.computeMaterialTransparency`,
/// `SectionCompiler.compile`). Default shader-pack lava also carries this flag; an explicit
/// block-state layer override can replace it without affecting other users of the sprite.
///
/// The layer flag picks regular sections; distant tiles keep the lava sprite default. A
/// quad lands whole in one part. The colour's alpha can't decide it, as with `separateAo` it
/// holds each vertex's own ambient occlusion.
fn solid(lava: &[u16], state_layers: bool) -> String {
    let opaque = crate::mesher::OPAQUE_LAYER;
    // Regular sections encode the default before state overrides. Distant tiles do not carry
    // state metadata, so they keep the sprite fallback. The instance's UV step tells them
    // apart, whole or fading: a section's is 1/`UV_STEPS`, a tile's 1/`TILED_UV_STEPS`.
    // The sign of `hz_origin.w` cannot: a whole section and a whole tile are both positive.
    let condition = if state_layers {
        "hz_uv_scale > 0.0009765625"
    } else {
        "true"
    };
    let lava: String = lava
        .iter()
        .map(|layer| format!(" || (({condition}) && hz_v_layer == {layer}u)"))
        .collect();
    format!("(hz_v_layer & {opaque}u) != 0u{lava}")
}

/// The game's `terrain` inputs (`PackAtlas::terrain_inputs`) for a pack: whole; drawing only
/// solid terrain, then only cutout terrain (`solid`), each leaving the other part's quads outside
/// the clip volume; and drawing both in one pass, each quad with its part's alpha test.
/// `state_layers` uses the regular mesher's layer flags and the inputs' `hz_uv_scale` for
/// distant defaults; custom inputs without that contract keep the legacy sprite fallback.
pub fn game_terrain(
    terrain: Option<horizon_shaders::GbuffersInputs>,
    lava: &[u16],
    state_layers: bool,
) -> horizon_shaders::GameInputs {
    let solid = solid(lava, state_layers);
    let part = |terrain: &horizon_shaders::GbuffersInputs, part: bool| {
        let mut inputs = terrain.clone();
        inputs.part_clip = Some((solid.clone(), part));
        inputs
    };
    horizon_shaders::GameInputs {
        terrain_parts: terrain.as_ref().map(|t| [part(t, true), part(t, false)]),
        terrain_one_pass: terrain.as_ref().map(|t| horizon_shaders::GbuffersInputs {
            parts: Some(horizon_shaders::Parts {
                solid: solid.clone(),
                cutout_alpha_test: None,
            }),
            ..t.clone()
        }),
        terrain,
        ..Default::default()
    }
}

impl PackAtlas {
    /// Indexed section draws already include the arena base (`SectionLists::draw_paged`'s
    /// `base_vertex`) in `gl_VertexIndex`. Only the origin differs from flat draws.
    pub fn terrain_inputs(&self, input: TerrainInput) -> horizon_shaders::GbuffersInputs {
        let flat = input == TerrainInput::Flat;
        let pull = input != TerrainInput::Attributes;
        let mut declarations = if pull {
            String::from(
                "vec3 hz_v_pos; uvec2 hz_v_uv; uint hz_v_layer; vec4 hz_v_color; uvec2 hz_v_light;\n",
            )
        } else {
            String::from(
                "layout(location = 0) in vec3 hz_v_pos;\nlayout(location = 1) in uvec2 hz_v_uv;\n\
                 layout(location = 2) in uint hz_v_layer;\nlayout(location = 3) in vec4 hz_v_color;\n\
                 layout(location = 4) in uvec2 hz_v_light;\n\
                 layout(location = 6) in vec4 hz_frame;\n\
                 layout(location = 7) in vec2 hz_tangent_yz;\n\
                 layout(location = 8) in uvec2 hz_uv_sum;\n\
                 layout(location = 9) in uvec2 hz_owner;\n",
            )
        };
        let origin = if flat {
            declarations.push_str(
                "layout(set = 1, binding = 0) readonly buffer HzBlockSlots { uint hz_block_slots[]; };\n\
                 layout(set = 1, binding = 1) readonly buffer HzSlotOrigins { vec4 hz_slot_origins[]; };\n",
            );
            "hz_slot_origins[hz_block_slots[hz_slot >> 6u]]"
        } else {
            declarations.push_str("layout(location = 5) in vec4 hz_v_origin;\n");
            "hz_v_origin"
        };
        if pull {
            // Source metadata follows each quad in its arena page. The immutable table
            // holds sprite rectangles and the current pack's ids of source states.
            declarations.push_str(
                "layout(set = 3, binding = 0) readonly buffer HzQuadSources { uvec2 hz_sources[]; };\n\
                 layout(set = 3, binding = 1) readonly buffer HzVertices { uint hz_vertices[]; };\n\
                 layout(set = 3, binding = 2) readonly buffer HzTerrainTables { int hz_tables[]; };\n",
            );
            declarations.push_str(CORNER_FN);
        }
        let [width, height] = self.size();
        // A sprite's cell in its own sides, and the share of the atlas a side is: from the table
        // on both storage paths (`rects_table`), from the grid with vertex attributes.
        let columns = self.columns;
        let (cell, side, scale) = if pull {
            (
                "uvec2 hz_rect = uvec2(0u, 1u);\n    \
                 if (2u * hz_layer + 1u < uint(hz_tables[0])) hz_rect = uvec2(hz_tables[2u + 2u * hz_layer], hz_tables[3u + 2u * hz_layer]);\n    \
                 hz_cell = vec2(float(hz_rect.x & 65535u), float(hz_rect.x >> 16u)) / float(hz_rect.y);\n    "
                    .to_owned(),
                "float(hz_rect.y)",
                [1.0 / width as f32, 1.0 / height as f32],
            )
        } else {
            (
                format!(
                    "hz_cell = vec2(float(hz_layer % {columns}u), float(hz_layer / {columns}u));\n    "
                ),
                "1.0",
                [
                    self.sprite as f32 / width as f32,
                    self.sprite as f32 / height as f32,
                ],
            )
        };
        // UVs past a sprite (models up to 2, distant tiles) cannot repeat in an atlas: clamped.
        // The colour's alpha holds HDR's emission level (`mesher::EMISSION_BITS`): packs get 1 unless separate_ao.
        let color_a = if self.separate_ao {
            "hz_v_color.a"
        } else {
            "1.0"
        };
        // A vertex's place in its section goes down to the 32768th of a block below it: read back
        // with a probe pack of ours, Iris 1.11.7's terrain `gl_Vertex` has that for every position
        // we read (water tops at 8/9 - 0.001, plants' offsets), on all three axes (#8464). A fit,
        // not Iris's code. Whole and half blocks, and every 1/16, are on that grid already. A place
        // up to 1/32 of a 32768th (one float step below 16) under a grid line is on it: plants whose
        // random offset is 9/15 of a block read exactly on a half block in Iris, and a 32768th
        // under it in Horizon (our guess, not tested: Horizon's float sum lands just under the
        // line) (#8464). Also a fit.
        let body = format!(
            "    vec4 hz_origin = {origin};\n    \
             uint hz_layer = hz_v_layer & 32767u;\n    \
             {cell}\
             hz_scale = vec2({:?}, {:?}) * {side};\n    \
             hz_Vertex = vec4(floor(hz_v_pos * 32768.0 + 0.03125) / 32768.0 + hz_origin.xyz, 1.0);\n    \
             hz_uv_scale = hz_origin.w > 0.0 ? uintBitsToFloat(floatBitsToUint(hz_origin.w) & 0xff800000u) : fract(abs(hz_origin.w));\n    \
             hz_mid = vec2(0.5);\n    \
             hz_MultiTexCoord0 = vec4((hz_cell + clamp(vec2(hz_v_uv) * hz_uv_scale, 0.0, 1.0)) * hz_scale, 0.0, 1.0);\n    \
             hz_MultiTexCoord1 = vec4(float(hz_v_light.y), float(hz_v_light.x), 0.0, 1.0);\n    \
             hz_MultiTexCoord2 = hz_MultiTexCoord1;\n    \
             hz_Color = vec4(hz_v_color.rgb, {color_a});\n",
            scale[0], scale[1],
        );
        let mut body = body;
        if pull {
            body.insert_str(0, PULL_FLAT);
            // Degenerate triangles or UVs have no frame.
            body.push_str("    hz_Normal = vec3(0.0, 1.0, 0.0);\n    hz_tangent = vec4(1.0, 0.0, 0.0, 1.0);\n");
            body.push_str(FACE);
            body.push_str(
                "    uvec2 hz_source = hz_inline;\n    \
                 if (!hz_sourced && !hz_rec && (hz_av >> 2u) < uint(hz_sources.length())) hz_source = hz_sources[hz_av >> 2u];\n    \
                 bool hz_known_source = (hz_source.y & 8192u) != 0u;\n    \
                 int hz_material = -1;\n    \
                 if (hz_known_source && hz_source.x < uint(hz_tables[1])) hz_material = hz_tables[2u + uint(hz_tables[0]) + 2u * hz_source.x + ((hz_source.y >> 12u) & 1u)];\n",
            );
        } else {
            body.push_str(
                "    hz_Normal = normalize(hz_frame.xyz);\n    \
                 hz_tangent = vec4(normalize(vec3(hz_frame.w, hz_tangent_yz)), (hz_owner.y & 4194304u) != 0u ? -1.0 : 1.0);\n    \
                 hz_mid = vec2(hz_uv_sum | ((uvec2(hz_owner.y >> 18u, hz_owner.y >> 20u) & 3u) << 16u)) * (0.25 * hz_uv_scale);\n    \
                 uvec2 hz_source = hz_owner;\n    \
                 bool hz_known_source = (hz_source.y & 8192u) != 0u;\n    \
                 int hz_material = int(hz_source.x);\n",
            );
        }
        declarations.push_str(
            "vec2 hz_cell; vec2 hz_scale; vec2 hz_mid; float hz_uv_scale; vec4 hz_tangent;\n",
        );
        let entity = "vec4(float(hz_material), hz_known_source ? float((hz_source.y >> 12u) & 1u) : 0.0, 0.0, 0.0)";
        // The mesher's owning cell, even for inset, offset, multipart or extended faces;
        // w is the source's emitted light, independent of sprite and smooth light.
        let mid_block = "(hz_known_source ? vec4((vec3(float(hz_source.y & 15u), float((hz_source.y >> 4u) & 15u), float((hz_source.y >> 8u) & 15u)) + 0.5 - hz_v_pos) * 64.0, float((hz_source.y >> 14u) & 15u)) : vec4(0.0))";
        let attributes = vec![
            // section_instance stores 1 - visibility in a positive origin's mantissa.
            // Tile steps (>= 1/32) carry a level instead. Tiles and negative
            // origins stay fully visible, as in terrain.wgsl's instance_visibility.
            (
                "mc_chunkFade",
                "float",
                "(hz_origin.w > 0.0 && hz_origin.w < 0.001 ? 1.0 - float(floatBitsToUint(hz_origin.w) & 0x7fffffu) / 8388608.0 : 1.0)",
            ),
            ("mc_Entity", "vec4", entity),
            ("at_midBlock", "vec4", mid_block),
            // Horizon's own: the face's HDR tier (`mesher::emitting`'s code in the colour's low
            // alpha nibble): 0 for none, 1 to 4 for low to very bright, plus 4 when the whole
            // face shines (`mesher::WHOLE`).
            (
                "horizonTier",
                "float",
                "float(15u - (uint(round(hz_v_color.a * 255.0)) & 15u))",
            ),
            (
                "mc_midTexCoord",
                "vec4",
                "vec4((hz_cell + hz_mid) * hz_scale, 0.0, 1.0)",
            ),
            ("at_tangent", "vec4", "hz_tangent"),
            ("vaPosition", "vec3", "hz_Vertex.xyz"),
            ("vaUV0", "vec2", "hz_MultiTexCoord0.xy"),
            ("vaUV2", "ivec2", "hz_MultiTexCoord1.xy"),
            ("vaColor", "vec4", "hz_Color"),
            ("vaNormal", "vec3", "hz_Normal"),
        ];
        horizon_shaders::GbuffersInputs {
            declarations,
            body,
            attributes,
            after: String::new(),
            alpha_test: None,
            parts: None,
            item_id_declared: false,
            far_depth: false,
            paged_maps: false,
            water_mask: false,
            water_patches: false,
            part_clip: None,
            const_draw_stage: None,
        }
    }
}

#[cfg(test)]
#[path = "pack_atlas/fade_test.rs"]
mod fade_test;

#[cfg(test)]
#[path = "pack_atlas/midpoint_test.rs"]
mod midpoint_test;

#[cfg(test)]
#[path = "pack_atlas/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "pack_atlas/source_ownership_test.rs"]
mod source_ownership_test;
