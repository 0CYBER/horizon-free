use super::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct HudUniform {
    size: [f32; 4],
    /// `EndPortalFill`: the two sprites, then the game time in x.
    end_portal: [[f32; 4]; 3],
}
impl HudUniform {
    pub(super) fn new(size: [f32; 4], fill: EndPortalFill, glint_colour: u32) -> Self {
        let [r, g, b, _] = glint_colour.to_le_bytes().map(|c| f32::from(c) / 255.0);
        let tint = if glint_colour == 0 {
            [-1.0, 0.0, 0.0]
        } else {
            [r, g, b]
        };
        Self {
            size,
            end_portal: [
                fill.sprites[0],
                fill.sprites[1],
                [fill.game_time, tint[0], tint[1], tint[2]],
            ],
        }
    }
}
use crate::gfx::hud_coverage;
use crate::gfx::reuse::{side_by_side, together};

pub(super) fn item_normal(normal: [f32; 3]) -> f32 {
    normal.into_iter().enumerate().fold(0u32, |bits, (i, n)| {
        bits | (((n.clamp(-1.0, 1.0) * 127.0).round() as i32 + 127) as u32) << (i * 8)
    }) as f32
}

/// `BlendFunction.INVERT`: ONE_MINUS_DST_COLOR, ONE_MINUS_SRC_COLOR, ONE, ZERO.
pub(super) const GUI_INVERT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::OneMinusDst,
        dst_factor: wgpu::BlendFactor::OneMinusSrc,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent::REPLACE,
};
/// `RenderPipelines.VIGNETTE`: `ZERO, ONE_MINUS_SRC_COLOR, ZERO, ONE`.
const GUI_VIGNETTE: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::OneMinusSrc,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};
pub(super) const GUI_ADD: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};
/// `BlendFunction.ADDITIVE`: ONE, ONE.
pub(super) const GUI_ADDITIVE: wgpu::BlendState = wgpu::BlendState {
    color: GUI_ADD,
    alpha: GUI_ADD,
};

impl HudRenderer {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        view: &wgpu::TextureView,
        glint_view: &wgpu::TextureView,
        glint_armor_view: &wgpu::TextureView,
        glint_sampler: &wgpu::Sampler,
        coverage: bool,
    ) -> Result<Self> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon HUD"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../hud.wgsl").into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD"),
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("HUD size"),
            contents: bytemuck::bytes_of(&HudUniform::new([1.0; 4], EndPortalFill::default(), 0)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("HUD bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HUD resources"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(glint_armor_view),
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("HUD layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4,3=>Float32,4=>Float32x2,5=>Uint32];
        // `depth`: which comparison to use, and whether the run writes depth.
        let create = |label, blend, fragment_entry, depth: Option<_>| {
            let desc = wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<HudVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: Default::default(),
                depth_stencil: depth.map(|(compare, write)| wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            };
            let source = wgpu::ShaderSource::Wgsl(include_str!("../hud.wgsl").into());
            Pipeline::new(device, &desc, source, coverage).expect("the HUD's coverage")
        };
        let add = GUI_ADD;
        let channel_delta = |label, operation| {
            create(
                label,
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
                "fs_channel_delta",
                None,
            )
        };
        together! { side_by_side(device);
        let pipeline = create("HUD", wgpu::BlendState::ALPHA_BLENDING, "fs_main", None);
        let picture_pipeline = create(
            "HUD picture",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            None,
        );
        let depth_pipeline = create(
            "HUD model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_picture_pipeline = create(
            "HUD standalone model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_overlay_pipeline = create(
            "HUD scene overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        let through_walls_overlay_pipeline = create(
            "HUD scene through-walls overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::Always, false)),
        );
        let invert_pipeline = create("HUD crosshair", GUI_INVERT, "fs_crosshair", None);
        let additive_pipeline = create("HUD text highlight", GUI_ADDITIVE, "fs_main", None);
        let alpha_add_pipeline = channel_delta("HUD add channels", wgpu::BlendOperation::Add);
        let alpha_subtract_pipeline = channel_delta(
            "HUD subtract channels",
            wgpu::BlendOperation::ReverseSubtract,
        );
        // RenderPipelines.GLINT tests depth EQUAL and writes none; the faces are
        // the model's own, so LEQUAL passes the same pixels.
        let depth_glint_pipeline = create(
            "HUD model glint",
            wgpu::BlendState {
                color: add,
                alpha: add,
            },
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        let vignette_pipeline = create("HUD vignette", GUI_VIGNETTE, "fs_vignette", None);
        let sprite_vignette_pipeline =
            create("HUD sprite vignette", GUI_VIGNETTE, "fs_crosshair", None);
        // RenderPipelines.END_PORTAL: opaque.
        let end_portal_pipeline = create(
            "HUD end portal",
            wgpu::BlendState::REPLACE,
            "fs_end_portal",
            None,
        );
        }
        // Enough for the in-game HUD; `reserve_vertices` grows it for a busier screen.
        let capacity = 1 << 13;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("HUD vertices"),
            size: capacity * std::mem::size_of::<HudVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            pictures: HashMap::new(),
            pack_sprite_animation: None,
            pack_sprite_upload_failed: false,
            dynamic_groups: HashMap::new(),
            dynamic_missing_group: None,
            atlas_texture: None,
            sprite_animations: Vec::new(),
            changed_sprites: Vec::new(),
            gpu_animator: None,
            animate_scratch: animate::AnimateScratch::default(),
            pipeline,
            picture_pipeline,
            invert_pipeline,
            additive_pipeline,
            alpha_add_pipeline,
            alpha_subtract_pipeline,
            depth_pipeline,
            depth_picture_pipeline,
            depth_overlay_pipeline,
            through_walls_overlay_pipeline,
            depth_glint_pipeline,
            vignette_pipeline,
            sprite_vignette_pipeline,
            end_portal_pipeline,
            layout,
            group,
            cit_glint: None,
            uniform,
            buffer,
            format,
            coverage,
            atlas_view: view.clone(),
            pack_text: None,
            pack_text_grayscale: None,
            font_pages: None,
            font_page_sampler: None,
            font_page_generation: 0,
            font_page_groups: Vec::new(),
            pack_gui: None,
            pack_blit: None,
            pack_blit_groups: HashMap::new(),
            pack_item: None,
            item_pictures: Default::default(),
            zoom: 1.0,
        })
    }

    pub(crate) fn pack_model_coverage(&self) -> bool {
        self.coverage
    }
    /// Draw the CIT glint layers of `textures` (the pack's enchantment rules); `None` or no
    /// textures draws none.
    pub fn set_cit_glints(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: Option<&cit_glint::GlintTextures>,
    ) {
        self.cit_glint = textures.and_then(|t| {
            cit_glint::CitGlintPass::new(device, queue, self.format, &self.layout, t, self.coverage)
        });
    }
    /// Install a generation's GUI text programs and its shared font textures.
    pub fn set_text_shaders(
        &mut self,
        device: &wgpu::Device,
        shaders: &crate::gfx::core_text::TextShaders,
    ) {
        let build = |shader: Option<&crate::core_shader::CoreProgram>| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader?,
                self.coverage,
                pack_text::Kind::Text,
                Some(&shaders.modifiers),
            )
        };
        self.pack_text = build(shaders.gui.as_deref());
        self.pack_text_grayscale = build(shaders.gui_grayscale.as_deref());
        self.font_pages.clone_from(&shaders.pages);
        self.font_page_sampler = self
            .font_pages
            .as_ref()
            .map(|_| crate::font::nearest_repeat(device));
        self.font_page_groups.clear();
    }

    pub(crate) fn font_pages(&self) -> Option<&crate::font::FontPages> {
        self.font_pages.as_ref()
    }

    pub(super) fn prepare_font_groups(&mut self, device: &wgpu::Device) {
        if let (Some(pages), Some(sampler)) = (&self.font_pages, &self.font_page_sampler) {
            let generation = pages.generation();
            if self.font_page_generation != generation {
                self.font_page_groups.clear();
                self.font_page_generation = generation;
            }
            let groups = &mut self.font_page_groups;
            let (color, grayscale) = (&self.pack_text, &self.pack_text_grayscale);
            pages.for_each_view(groups.len(), |kind, view| {
                let pack = match kind {
                    crate::font::PageKind::Color => color,
                    crate::font::PageKind::Grayscale => grayscale,
                };
                groups.push((
                    kind,
                    pack.as_ref()
                        .map(|p| p.texture_group(device, view, sampler)),
                ));
            });
        }
    }
    /// Draw `GuiGraphicsExtractor.fill` and its blend variants with the pack's `core/gui`.
    pub fn set_gui_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        self.pack_gui = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Fill,
                None,
            )
        });
    }

    /// Draw original GUI textures `HudBatch::pack_blit` records with `shader`, or natively.
    pub fn set_blit_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        // The pictures are made again with the new shader's bind groups.
        self.pictures.clear();
        self.pack_blit_groups.clear();
        self.pack_sprite_animation = None;
        self.pack_sprite_upload_failed = false;
        self.item_pictures.clear();
        self.pack_blit = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Blit,
                None,
            )
        });
    }
    /// The pictures are made and uploaded again on the next `prepare`: a frame given up
    /// (#13624) dropped their uploads.
    pub fn forget_pictures(&mut self) {
        self.pictures.clear();
        // The discarded encoder also contained any sprite animation updates.
        for (_, _, previous) in &mut self.sprite_animations {
            *previous = (usize::MAX, 0, 0);
        }
        if let Some(animation) = &mut self.pack_sprite_animation {
            for sprite in &mut animation.sprites {
                sprite.previous = None;
            }
        }
    }
    /// Gives back the oversized items' textures: the next `prepare` makes them again.
    pub(crate) fn release_item_pictures(&mut self) {
        self.item_pictures.clear();
    }
    /// Back to the window's scale after a scaled screenshot's frame, drawn or refused. Its
    /// pictures' textures go with it: the next attempt and the window's next frame make
    /// their targets before the HUD is prepared, and need that memory.
    pub(crate) fn end_capture(&mut self) {
        self.zoom = 1.0;
        self.release_item_pictures();
    }
    /// Stage `patches` into the shared atlas texture.
    pub fn upload_patches(
        &self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        patches: &[crate::font::Patch],
    ) {
        if let Some(texture) = &self.atlas_texture {
            for p in patches {
                if p.x.saturating_add(p.width) <= texture.width()
                    && p.y.saturating_add(p.height) <= texture.height()
                {
                    uploads.texture(
                        encoder,
                        wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: p.x,
                                y: p.y,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        p.width,
                        p.height,
                        &p.rgba,
                    );
                }
            }
        }
    }
    /// Before taking a swapchain image or staging uploads, ensure the batch fits. The
    /// buffer itself records capacity, so a failed growth leaves the old size intact.
    #[must_use]
    pub(crate) fn reserve_vertices(&mut self, device: &wgpu::Device, count: usize) -> bool {
        use crate::gfx::frame_targets::{Kind, checked};

        let stride = std::mem::size_of::<HudVertex>() as u64;
        let count = count as u64;
        if count * stride <= self.buffer.size() {
            return true;
        }
        let Some(buffer) = checked(device, Kind::Buffers, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("HUD vertices"),
                size: count.next_power_of_two() * stride,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        }) else {
            return false;
        };
        self.buffer = buffer;
        true
    }

    /// Stage the batch's atlas patches, vertices and uniform before the first pass.
    /// The window reserves space ahead of time so it can skip a frame on allocation failure.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.prepare_pictures(device, uploads, encoder, batch);
        self.prepare_pack_sprite_animation(uploads, encoder);
        self.prepare_dynamic_textures(device, uploads, encoder, batch);
        self.upload_patches(uploads, encoder, &batch.patches);
        if batch.vertices.is_empty() || size.contains(&0) {
            return;
        }
        self.prepare_font_groups(device);
        assert!(
            self.reserve_vertices(device, batch.vertices.len()),
            "not enough memory for HUD vertices"
        );
        uploads.buffer(
            encoder,
            &self.buffer,
            0,
            bytemuck::cast_slice(&batch.vertices),
        );
        uploads.buffer(
            encoder,
            &self.uniform,
            0,
            bytemuck::bytes_of(&HudUniform::new(
                [
                    size[0] as f32,
                    size[1] as f32,
                    batch.scale * self.zoom,
                    batch.glint_alpha,
                ],
                batch.end_portal,
                batch.glint_colour,
            )),
        );
        for pack in [
            &self.pack_text,
            &self.pack_text_grayscale,
            &self.pack_gui,
            &self.pack_blit,
        ]
        .into_iter()
        .flatten()
        {
            pack.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        }
        if let Some(item) = &self.pack_item {
            self.item_pictures.prepare(
                device,
                uploads,
                encoder,
                batch,
                self.zoom,
                item,
                self.pack_blit.as_ref(),
            );
            item.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        } else {
            self.item_pictures.clear();
        }
    }
    /// Draw the batch `prepare` staged.
    pub fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.draw_range(
            encoder,
            target,
            None,
            depth,
            batch,
            size,
            0..batch.vertices.len() as u32,
            None,
        );
    }
    /// The prepared vertices and the zoom they are drawn at, for the renderer's region blur.
    pub(crate) fn prepared_vertices(&self) -> (&wgpu::Buffer, f32) {
        (&self.buffer, self.zoom)
    }
    /// Draw part of the prepared batch, preserving its blend/depth runs.
    pub fn draw_range(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        coverage: Option<&wgpu::TextureView>,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
        vertices: std::ops::Range<u32>,
        mut timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        if vertices.is_empty() || size.contains(&0) {
            return;
        }
        let mut attachments = [None, None];
        attachments[0] = Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        });
        let attachment_count;
        if let Some(view) = coverage {
            attachments[1] = Some(hud_coverage::attachment(view));
            attachment_count = 2;
        } else {
            attachment_count = 1;
        }
        let runs = batch.runs_in(vertices);
        let mut at = 0;
        while at < runs.len() {
            let (clip, pass_runs) = hud_pass_runs(&runs[at..]);
            let end = at + pass_runs;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("HUD"),
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes("HUD")),
                color_attachments: &attachments[..attachment_count],
                depth_stencil_attachment: clip.map(|_| wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.group, &[]);
            pass.set_vertex_buffer(0, self.buffer.slice(..));
            let mut scissor = None;
            if let Some(clip) = clip {
                let [x, y, w, h] = clip.map(|v| (v as f32 * self.zoom) as u32);
                let (x, y) = (x.min(size[0]), y.min(size[1]));
                let (w, h) = (w.min(size[0] - x), h.min(size[1] - y));
                if w == 0 || h == 0 {
                    at = end;
                    continue;
                }
                pass.set_scissor_rect(x, y, w, h);
            }
            for (range, blend) in &runs[at..end] {
                if let Some(bounds) = blend.core_scissor() {
                    let scale = batch.scale * self.zoom;
                    let [x0, y0, x1, y1] = bounds.map(|b| (f32::from_bits(b) * scale) as u32);
                    let (x, y) = (x0.min(size[0]), y0.min(size[1]));
                    let w = x1.min(size[0]).saturating_sub(x);
                    let h = y1.min(size[1]).saturating_sub(y);
                    if w == 0 || h == 0 {
                        continue;
                    }
                    if scissor != Some([x, y, w, h]) {
                        pass.set_scissor_rect(x, y, w, h);
                        scissor = Some([x, y, w, h]);
                    }
                } else if scissor.take().is_some() {
                    pass.set_scissor_rect(0, 0, size[0], size[1]);
                }
                let pipeline = match blend {
                    Blend::Region(_) => continue,
                    Blend::Picture(id) => {
                        self.draw_picture(&mut pass, *id, range.clone(), coverage.is_some());
                        continue;
                    }
                    Blend::DynamicTexture(handle) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::DepthDynamicTexture(_, handle, _) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.depth_picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::Alpha => &self.pipeline,
                    Blend::Invert => &self.invert_pipeline,
                    Blend::Additive => &self.additive_pipeline,
                    Blend::AlphaAdd => &self.alpha_add_pipeline,
                    Blend::AlphaSubtract => &self.alpha_subtract_pipeline,
                    Blend::Depth(_) | Blend::DepthScene { overlay: None, .. } => {
                        &self.depth_pipeline
                    }
                    Blend::DepthGlint(_) => &self.depth_glint_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::Tested),
                        ..
                    } => &self.depth_overlay_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::ThroughWalls),
                        ..
                    } => &self.through_walls_overlay_pipeline,
                    Blend::Vignette => &self.vignette_pipeline,
                    Blend::SpriteVignette => &self.sprite_vignette_pipeline,
                    Blend::EndPortal => &self.end_portal_pipeline,
                    Blend::ItemPictureNative(id, _, _)
                        if self.item_pictures.group(*id).is_some() =>
                    {
                        continue;
                    }
                    Blend::ItemModel(material) | Blend::ItemPictureNative(_, material, _) => {
                        if let Some(item) = &self.pack_item {
                            item.draw(&mut pass, range.clone(), *material, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        &self.pipeline
                    }
                    Blend::CitGlint(blend) => {
                        if let Some(cit) = &self.cit_glint {
                            cit.draw(&mut pass, *blend, range.clone(), coverage.is_some());
                        }
                        continue;
                    }
                    Blend::GuiFill(mode, _) => {
                        if let Some(pack) = &self.pack_gui {
                            pack.draw_fill(&mut pass, *mode, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        match mode {
                            GuiFill::Alpha => &self.pipeline,
                            GuiFill::Invert => &self.invert_pipeline,
                            GuiFill::Additive => &self.additive_pipeline,
                        }
                    }
                    Blend::PackBlit(id) | Blend::PackBlitClipped(id, _) => {
                        if let (Some(pack), Some(group)) =
                            (&self.pack_blit, self.pack_blit_groups.get(id))
                        {
                            pack.draw_with(&mut pass, group, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        continue;
                    }
                    Blend::PackBlitNative(id)
                        if self.pack_blit.is_some() && self.pack_blit_groups.contains_key(id) =>
                    {
                        continue;
                    }
                    Blend::PackBlitNative(_) => &self.pipeline,
                    Blend::ItemPicture(id, _) => {
                        if let (Some(pack), Some(group)) =
                            (&self.pack_blit, self.item_pictures.group(*id))
                        {
                            pack.draw_item_picture(
                                &mut pass,
                                group,
                                range.clone(),
                                coverage.is_some(),
                            );
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        continue;
                    }
                };
                let pipeline = pipeline.get(coverage.is_some());
                if *blend == Blend::Alpha
                    && (self.pack_text.is_some() || self.pack_text_grayscale.is_some())
                {
                    for (part, page) in pack_text::text_runs(&batch.vertices, range.clone()) {
                        let group = page
                            .checked_sub(NATIVE_HUD_TEXT + 1)
                            .and_then(|id| self.font_page_groups.get(id as usize));
                        let text = group.and_then(|(kind, group)| {
                            let pack = match kind {
                                crate::font::PageKind::Color => &self.pack_text,
                                crate::font::PageKind::Grayscale => &self.pack_text_grayscale,
                            };
                            Some((pack.as_ref()?, group.as_ref()?))
                        });
                        if let Some((pack, group)) = text {
                            pack.draw_with(&mut pass, group, part, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        } else {
                            pass.set_pipeline(pipeline);
                            pass.draw(part, 0..1);
                        }
                    }
                } else {
                    pass.set_pipeline(pipeline);
                    pass.draw(range.clone(), 0..1);
                }
            }
            at = end;
        }
    }
}

/// The scissor and length of the next pass in an ordered, non-empty run list.
pub(super) fn hud_pass_runs(runs: &[(std::ops::Range<u32>, Blend)]) -> (Option<[u32; 4]>, usize) {
    let first = runs[0].1;
    let clip = first.depth_clip();
    let count = if clip.is_some() {
        1 + runs[1..]
            .iter()
            .take_while(|(_, next)| first.shares_depth_pass(*next))
            .count()
    } else {
        runs.iter()
            .position(|(_, blend)| blend.depth_clip().is_some())
            .unwrap_or(runs.len())
    };
    (clip, count)
}
