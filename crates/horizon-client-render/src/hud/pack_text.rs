//! A resource pack's `core/text` shader on the GUI's text (`RenderPipelines.GUI_TEXT`, the shader
//! with `IS_GUI`): servers' HUDs that their pack's vertex shader moves to the screen's corners,
//! and text effects in its fragment shader. Without one the text draws natively.
//!
//! GUI fills and original-texture blits use the same shader runner with their own interfaces.

use crate::resource_source::ResourceSource;
use std::sync::Arc;

use crate::core_shader::{CoreProgram, Glue};
use crate::gfx::core_text::uniforms::{self as text_uniforms, Bindings, Modifiers};

use super::{HudBatch, HudVertex};
use crate::gfx::hud_coverage::Pipeline;

/// GUI text's `POSITION_TEX_COLOR` inputs. Glyphs are two triangles in HUD corner order;
/// this maps their indices back to vanilla's quad corners. The draw passes its first vertex
/// as its instance.
const GLUE: Glue = Glue {
    inputs: &[("Position", "vec3"), ("Color", "vec4"), ("UV0", "vec2")],
    prelude: "layout(location = 0) in vec2 hz_pos;\n\
              layout(location = 1) in vec2 hz_uv;\n\
              layout(location = 2) in vec4 hz_color;\n\
              layout(location = 3) in vec2 hz_page_uv;\n\
              const int hz_corner[6] = int[6](0, 3, 2, 0, 2, 1);\n\
              int hz_vertex_id() {\n\
                  int i = int(gl_VertexIndex) - int(gl_InstanceIndex);\n\
                  return i / 6 * 4 + hz_corner[i % 6];\n\
              }",
    setup: "Position = vec3(hz_pos, 0.0); Color = hz_color; UV0 = hz_uv;",
    // GL's clip depth runs from -w to w, wgpu's from 0 to w; GUI text has no depth test.
    finish: "gl_Position.z = 0.5 * gl_Position.w;",
    vertex_id: "hz_vertex_id()",
};

const TEXT_GLUE: Glue = Glue {
    setup: "Position = vec3(hz_pos, 0.0); Color = hz_color; UV0 = hz_page_uv;",
    ..GLUE
};

/// `BlitRenderState.buildVertices` and `ColoredRectangleRenderState.buildVertices`: the
/// producer writes vanilla's corner order before expanding each quad into two triangles.
const GUI_QUAD_PRELUDE: &str = "layout(location = 0) in vec2 hz_pos;\n\
    layout(location = 1) in vec2 hz_uv;\n\
    layout(location = 2) in vec4 hz_color;\n\
    const int hz_corner[6] = int[6](0, 1, 2, 0, 2, 3);\n\
    int hz_vertex_id() {\n\
        int i = int(gl_VertexIndex) - int(gl_InstanceIndex);\n\
        return i / 6 * 4 + hz_corner[i % 6];\n\
    }";

const GUI_TEXTURED: Glue = Glue {
    prelude: GUI_QUAD_PRELUDE,
    finish: "",
    ..GLUE
};

/// `RenderPipelines.GUI_SNIPPET` has `POSITION_COLOR`, not the blit's UV input.
const GUI: Glue = Glue {
    inputs: &[("Position", "vec3"), ("Color", "vec4")],
    prelude: GUI_QUAD_PRELUDE,
    setup: "Position = vec3(hz_pos, 0.0); Color = hz_color;",
    finish: "",
    vertex_id: GLUE.vertex_id,
};
fn load_text(
    root: &ResourceSource,
    defaults: &ResourceSource,
    defines: &[&str],
    glue: &Glue,
    modifiers: &mut Modifiers,
) -> Option<Arc<CoreProgram>> {
    let used = std::cell::RefCell::new(Vec::new());
    let mut program = load_core_with(root, defaults, "text", defines, glue, &|name| {
        if !modifiers.provides(name) {
            return false;
        }
        used.borrow_mut().push(name.to_owned());
        true
    })?;
    let core = Arc::get_mut(&mut program).unwrap();
    if let Err(error) = modifiers.register(core, &used.into_inner()) {
        log::warn!("the resource pack's text shader is not used: {error}");
        return None;
    }
    Some(program)
}

/// What `RenderPipelines.text` defines for text the world lights and fogs. The programs for the
/// GUI and for see-through text get `IS_GUI` and `IS_SEE_THROUGH` instead, 26.3's names for them:
/// 26.4 has none, and packs made for either version read what they expect.
const IN_WORLD: &str = "AFFECTED_BY_FOG_AND_LIGHT";

/// The improved transparency's three programs. Its targets are Horizon's own (`oit.wgsl`), so the
/// pack's ordinary shader runs in every stage and `core_text/oit.glsl` ends it: a pack needs no
/// transparency code, and vanilla's in its includes stays out behind `#ifdef OIT`.
/// A partial set cannot work: never mix a pack's fragment coverage with native accumulation.
fn load_oit(
    root: &ResourceSource,
    defaults: &ResourceSource,
    grayscale: bool,
    modifiers: &mut Modifiers,
) -> Option<[Arc<CoreProgram>; 3]> {
    let mut stage = |stage| {
        let mut defines = vec![IN_WORLD, stage];
        if grayscale {
            defines.push("IS_GRAYSCALE");
        }
        load_text(
            root,
            defaults,
            &defines,
            &crate::gfx::core_text::WORLD_GLUE,
            modifiers,
        )
    };
    let [bounds, transmittance, accumulate] = crate::gfx::core_text::STAGE_DEFINES;
    Some([stage(bounds)?, stage(transmittance)?, stage(accumulate)?])
}

/// The packs' core shader `name` (`shaders/core/<name>.vsh` and `.fsh`) over `defaults` (the
/// game's own resources, which have vanilla's and its includes), when a pack replaces either
/// stage.
pub(super) fn load_core(
    root: &ResourceSource,
    defaults: &ResourceSource,
    name: &str,
    defines: &[&str],
    glue: &Glue,
) -> Option<Arc<CoreProgram>> {
    load_core_with(root, defaults, name, defines, glue, &|_| false)
}

/// [`load_core`] for a pipeline whose shader names a block or sampler of its own beyond vanilla's,
/// which `provided` lets through at its [`crate::core_shader::other_binding`].
pub(super) fn load_core_with(
    root: &ResourceSource,
    defaults: &ResourceSource,
    name: &str,
    defines: &[&str],
    glue: &Glue,
    provided: &dyn Fn(&str) -> bool,
) -> Option<Arc<CoreProgram>> {
    // The game passes the packs' resolved source as both: a shader is the pack's own when it
    // differs from the layer the packs were resolved over.
    let defaults = if defaults.same_generation(root) {
        defaults.underlay().unwrap_or(defaults)
    } else {
        defaults
    };
    let read = |base: &ResourceSource, path: &str| base.read_to_string(path).ok();
    let own =
        |path: &str| read(root, path).filter(|text| read(defaults, path).as_ref() != Some(text));
    let vertex_path = format!("assets/minecraft/shaders/core/{name}.vsh");
    let fragment_path = format!("assets/minecraft/shaders/core/{name}.fsh");
    let (own_vertex, own_fragment) = (own(&vertex_path), own(&fragment_path));
    if own_vertex.is_none() && own_fragment.is_none() {
        return None;
    }
    let vertex = own_vertex.or_else(|| read(defaults, &vertex_path))?;
    let fragment = own_fragment.or_else(|| read(defaults, &fragment_path))?;
    let include = |id: &str| {
        let (namespace, path) = id.split_once(':')?;
        let path = format!("assets/{namespace}/{path}");
        read(root, &path)
            .or_else(|| read(defaults, &path))
            .or_else(|| {
                (name == "text" && id == "minecraft:shaders/include/polytone_globals.glsl")
                    .then(|| horizon_polytone::shaders::GLOBALS.to_owned())
            })
    };
    // Vanilla removes every selected pack for a shader it can't compile. Horizon keeps them and
    // draws the boxes natively. Other shaders for older versions still run, repaired: servers'
    // HUDs are drawn with them (#29971).
    if name == "gui"
        && let Some(reason) =
            crate::core_shader::vanilla_refusal(&vertex, &fragment, defines, &include)
    {
        log::warn!("the resource pack's gui shader is not used: {reason}");
        return None;
    }
    let world_color = name == "text" && !defines.contains(&"IS_GUI");
    match crate::core_shader::translate_core_mapped(
        &vertex,
        &fragment,
        defines,
        &include,
        glue,
        provided,
        world_color.then_some(&crate::gfx::core_text::WORLD_COLOR),
    ) {
        Ok(program) => {
            log::info!("the resource pack's {name} shader is used");
            Some(Arc::new(program))
        }
        Err(e) => {
            log::warn!("the resource pack's {name} shader is not used: {e}");
            None
        }
    }
}

/// The packs' core shaders the atlas carries (text, block outline, sky, stars, lightmap).
pub(super) fn load_shaders(
    atlas: &mut super::HudAtlas,
    root: &ResourceSource,
    defaults: &ResourceSource,
) {
    let mut modifiers = Modifiers::read(root);
    let mut text =
        |defines: &[&str], glue| load_text(root, defaults, defines, glue, &mut modifiers);
    atlas.text_shaders.gui = text(&["IS_GUI"], &TEXT_GLUE);
    atlas.gui_shader = load_core(root, defaults, "gui", &[], &GUI);
    atlas.blit_shader = load_core(root, defaults, "position_tex_color", &[], &GUI_TEXTURED);
    atlas.lines_shader = load_core(
        root,
        defaults,
        "rendertype_lines",
        &[],
        &crate::gfx::core_lines::GLUE,
    );
    let sky = |name| load_core(root, defaults, name, &[], &crate::gfx::core_sky::GLUE);
    atlas.sky_shader = sky("sky");
    atlas.stars_shader = sky("stars");
    atlas.sunrise_shader = load_core(
        root,
        defaults,
        "position_color",
        &[],
        &crate::gfx::core_sky::SUNRISE_GLUE,
    );
    // `RenderPipelines.BLOCK_SCREEN_EFFECT`: the underwater overlay, in GL's window space.
    atlas.water_shader = crate::gfx::core_models::load(
        root,
        defaults,
        "position_tex_color",
        &[],
        &crate::gfx::core_water::GLUE,
        Some(&crate::gfx::core_water::OUTPUT),
    )
    .map(Arc::new);
    atlas.text_shaders.world = text(&[IN_WORLD], &crate::gfx::core_text::WORLD_GLUE);
    atlas.text_shaders.see_through = text(
        &["IS_SEE_THROUGH"],
        &crate::gfx::core_text::SEE_THROUGH_GLUE,
    );
    atlas.text_shaders.gui_grayscale = text(&["IS_GUI", "IS_GRAYSCALE"], &TEXT_GLUE);
    atlas.text_shaders.world_grayscale = text(
        &[IN_WORLD, "IS_GRAYSCALE"],
        &crate::gfx::core_text::WORLD_GLUE,
    );
    atlas.text_shaders.see_through_grayscale = text(
        &["IS_SEE_THROUGH", "IS_GRAYSCALE"],
        &crate::gfx::core_text::SEE_THROUGH_GLUE,
    );
    atlas.text_shaders.oit =
        [false, true].map(|gray| load_oit(root, defaults, gray, &mut modifiers));
    atlas.text_shaders.modifiers = modifiers.finish();
    if atlas.text_shaders.any() {
        atlas.text_shaders.pages = Some(atlas.font.enable_pages(
            atlas.text_shaders.has_gui(),
            atlas.text_shaders.has_normal(),
        ));
    }
    // `LightmapInfo` is the lightmap pipeline's own uniform block, none of vanilla's shared ones.
    atlas.lightmap_shader = load_lightmap(root, defaults);
}

impl super::HudRenderer {
    /// Install an atlas's sprite animations and pack core GUI shaders (`core/text`,
    /// `core/gui`, `core/position_tex_color`). Shared by the startup loading renderer
    /// and the world renderer so startup menus render with the pack's shaders before
    /// the world handoff.
    pub fn install_atlas(&mut self, device: &wgpu::Device, atlas: &super::HudAtlas) {
        self.sprite_animations = atlas
            .sprite_animations
            .iter()
            .map(|(rect, animation)| (*rect, animation.clone(), (usize::MAX, 0, 0)))
            .collect();
        self.gpu_animator = self.atlas_texture.as_ref().and_then(|texture| {
            super::animate::HudGpuAnimator::new(device, texture, &self.sprite_animations)
        });
        self.set_text_shaders(device, &atlas.text_shaders);
        self.set_gui_shader(device, atlas.gui_shader.as_deref());
        self.set_blit_shader(device, atlas.blit_shader.as_deref());
        if self.pack_blit.is_some() {
            self.pack_sprite_animation = atlas.pack_sprite_atlas.as_ref().map(|a| a.animation());
        }
    }
}

/// The packs' `core/lightmap` shader, when a pack replaces either stage. The pipeline's vertex
/// stage is `core/screentriangle.vsh` (`RenderPipelines.LIGHTMAP`): there is no `lightmap.vsh` for
/// the defaults to fall back to, so a pack that ships only the fragment stage — how fullbright
/// packs work — still loads, over the game's own screentriangle vertex shader.
fn load_lightmap(root: &ResourceSource, defaults: &ResourceSource) -> Option<Arc<CoreProgram>> {
    // The game passes the packs' resolved source as both: a shader is the pack's own when it
    // differs from the layer the packs were resolved over.
    let defaults = if defaults.same_generation(root) {
        defaults.underlay().unwrap_or(defaults)
    } else {
        defaults
    };
    let read = |base: &ResourceSource, path: &str| base.read_to_string(path).ok();
    let own =
        |path: &str| read(root, path).filter(|text| read(defaults, path).as_ref() != Some(text));
    let vertex_path = "assets/minecraft/shaders/core/lightmap.vsh";
    let fragment_path = "assets/minecraft/shaders/core/lightmap.fsh";
    let (own_vertex, own_fragment) = (own(vertex_path), own(fragment_path));
    if own_vertex.is_none() && own_fragment.is_none() {
        return None;
    }
    let screen_triangle = "assets/minecraft/shaders/core/screentriangle.vsh";
    let vertex = own_vertex
        .or_else(|| read(defaults, vertex_path))
        .or_else(|| read(defaults, screen_triangle))
        .or_else(|| read(defaults, "assets/minecraft/shaders/core/screenquad.vsh"))?;
    let fragment = own_fragment.or_else(|| read(defaults, fragment_path))?;
    let include = |id: &str| {
        let (namespace, path) = id.split_once(':')?;
        let path = format!("assets/{namespace}/{path}");
        read(root, &path).or_else(|| read(defaults, &path))
    };
    match crate::core_shader::translate_core_with(
        &vertex,
        &fragment,
        &[],
        &include,
        &crate::gfx::core_lightmap::GLUE,
        &|name| name == "LightmapInfo",
    ) {
        Ok(program) => {
            log::info!("the resource pack's lightmap shader is used");
            Some(Arc::new(program))
        }
        Err(e) => {
            log::warn!("the resource pack's lightmap shader is not used: {e}");
            None
        }
    }
}

/// Each uniform block's offset in the one buffer (`core_shader::BLOCKS` order).
const BLOCK_OFFSETS: [u64; 4] = [0, 256, 512, 768];
const BLOCK_SIZES: [u64; 4] = [48, 64, 160, 48];

/// The pipeline and its resources.
pub(super) struct PackText {
    pipeline: Pipeline,
    premultiplied: Option<Pipeline>,
    /// Uniforms, and the default texture for GUI text.
    group: wgpu::BindGroup,
    fills: Option<[Pipeline; 2]>,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    modifiers: Option<Bindings>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Text,
    Blit,
    Fill,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Blit => "position_tex_color",
            Self::Fill => "gui",
        }
    }

    fn samplers(self) -> &'static [(&'static str, u32)] {
        let samplers = &crate::core_shader::SAMPLERS;
        match self {
            Self::Text => samplers,
            Self::Blit => &samplers[..1],
            Self::Fill => &[],
        }
    }
}

impl PackText {
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        atlas: &wgpu::TextureView,
        program: &CoreProgram,
        coverage: bool,
        kind: Kind,
        modifiers: Option<&Modifiers>,
    ) -> Option<Self> {
        let name = kind.name();
        let gui = kind == Kind::Fill;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = |label: &str, module: &naga::Module| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module.clone())),
            })
        };
        let label = format!("Resource pack {name}");
        let vertex = module(&format!("{label} (vertex)"), &program.vertex);
        // The GUI pass has no depth buffer. GL ignores a write to `gl_FragDepth` there; wgpu
        // refuses the pipeline.
        let stripped = crate::gfx::core_models::strip_frag_depth(&program.fragment, "main");
        let fragment_source = stripped.as_ref().unwrap_or(&program.fragment);
        let fragment = module(&format!("{label} (fragment)"), fragment_source);
        let visibility = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let mut entries: Vec<wgpu::BindGroupLayoutEntry> = (0..4)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(BLOCK_SIZES[binding as usize]),
                },
                count: None,
            })
            .collect();
        let samplers = kind.samplers();
        for &(_, binding) in samplers {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: binding + 1,
                visibility,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&label),
            entries: &entries,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{label} uniforms")),
            size: modifiers.map_or(1024, text_uniforms::buffer_size),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The text pipeline's default texture is nearest-filtered.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(&label),
            ..Default::default()
        });
        let group = bind_group(device, &layout, &uniform, atlas, &sampler, samplers);
        let modifiers = modifiers.and_then(|m| Bindings::new(device, program, m, &uniform));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&label),
            bind_group_layouts: &[Some(&layout), modifiers.as_ref().map(|m| &m.layout)],
            ..Default::default()
        });
        let [pos, uv, color] = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4];
        let attributes = [
            pos,
            uv,
            color,
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: std::mem::offset_of!(HudVertex, glint_uv) as u64,
                shader_location: 3,
            },
        ];
        let create = |blend| {
            let desc = wgpu::RenderPipelineDescriptor {
                label: Some(&label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &vertex,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<HudVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: (kind != Kind::Text).then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &fragment,
                    entry_point: Some("main"),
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
            let source = wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(fragment_source.clone()));
            Pipeline::new(device, &desc, source, coverage)
        };
        let pipeline = create(wgpu::BlendState::ALPHA_BLENDING);
        let premultiplied = (kind == Kind::Blit)
            .then(|| create(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING))
            .flatten();
        let fills = gui
            .then(|| Some([create(super::GUI_INVERT)?, create(super::GUI_ADDITIVE)?]))
            .flatten();
        if let Some(e) = pollster::block_on(scope.pop()) {
            log::warn!("the resource pack's {name} shader is not used: {e}");
            return None;
        }
        let Some(pipeline) = pipeline else {
            log::warn!("the resource pack's {name} shader is not used: it has no colour output");
            return None;
        };
        if gui && fills.is_none() {
            return None;
        }
        Some(Self {
            pipeline,
            premultiplied,
            group,
            fills,
            layout,
            uniform,
            modifiers,
            kind,
        })
    }

    /// Bind the original texture (`TextureSetup.singleTexture`) or a GUI text page.
    pub(super) fn texture_group(
        &self,
        device: &wgpu::Device,
        texture: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        bind_group(
            device,
            &self.layout,
            &self.uniform,
            texture,
            sampler,
            self.kind.samplers(),
        )
    }

    /// The frame's blocks, as `GuiRenderer` sets them for the GUI.
    pub(super) fn prepare(
        &self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
        size: [u32; 2],
        scale: f32,
    ) {
        let data = uniforms(batch, size, scale, self.kind);
        uploads.buffer(encoder, &self.uniform, 0, bytemuck::cast_slice(&data));
        if self.modifiers.is_some() {
            text_uniforms::upload(batch, &self.uniform, |offset, bytes| {
                uploads.buffer(encoder, &self.uniform, offset, bytes);
            });
        }
    }

    pub(super) fn draw_fill(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        mode: super::GuiFill,
        range: std::ops::Range<u32>,
        coverage: bool,
    ) {
        use super::GuiFill;
        let fills = self.fills.as_ref().expect("GUI fill pipelines");
        let pipeline = match mode {
            GuiFill::Alpha => &self.pipeline,
            GuiFill::Invert => &fills[0],
            GuiFill::Additive => &fills[1],
        };
        pass.set_pipeline(pipeline.get(coverage));
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(range.clone(), range.start..range.start + 1);
    }

    /// Draw `range` with its texture group's `Sampler0`.
    pub(super) fn draw_with(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        group: &wgpu::BindGroup,
        range: std::ops::Range<u32>,
        coverage: bool,
    ) {
        pass.set_pipeline(self.pipeline.get(coverage));
        pass.set_bind_group(0, group, &[]);
        if let Some(modifiers) = &self.modifiers {
            pass.set_bind_group(1, &modifiers.group, &[]);
        }
        pass.draw(range.clone(), range.start..range.start + 1);
    }

    pub(super) fn draw_item_picture(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        group: &wgpu::BindGroup,
        range: std::ops::Range<u32>,
        coverage: bool,
    ) {
        let pipeline = self
            .premultiplied
            .as_ref()
            .expect("GUI_TEXTURED picture pipeline");
        pass.set_pipeline(pipeline.get(coverage));
        pass.set_bind_group(0, group, &[]);
        pass.draw(range.clone(), range.start..range.start + 1);
    }
}

/// The blocks of `uniform`, and `texture` with `sampler` for every sampler.
fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    texture: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    samplers: &[(&str, u32)],
) -> wgpu::BindGroup {
    let mut resources: Vec<wgpu::BindGroupEntry> = (0..4)
        .map(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: uniform,
                offset: BLOCK_OFFSETS[i],
                size: wgpu::BufferSize::new(BLOCK_SIZES[i]),
            }),
        })
        .collect();
    for &(_, binding) in samplers {
        resources.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(texture),
        });
        resources.push(wgpu::BindGroupEntry {
            binding: binding + 1,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Resource pack core shader"),
        layout,
        entries: &resources,
    })
}

/// The std140 blocks: `Globals` (`GlobalSettingsUniform.update`: the camera at the origin,
/// `GlintAlpha`, `GameTime`, `ScreenSize`), `Projection` (`GuiRenderer`'s orthographic GUI
/// projection), `DynamicTransforms` (the GUI's model view
/// moving 11000 back, colour modulator white) and an empty `Fog`.
/// `scale`: target pixels per GUI pixel (`batch.scale`, times `HudRenderer::zoom`).
fn uniforms(batch: &HudBatch, size: [u32; 2], scale: f32, kind: Kind) -> [f32; 256] {
    let mut data = [0.0; 256];
    let globals = 0;
    data[globals + 3] = batch.glint_alpha;
    data[globals + 7] = batch.game_time;
    data[globals + 8] = size[0] as f32;
    data[globals + 9] = size[1] as f32;
    // Matrix4f.setOrtho(0, width, height, 0, near, far) with the GUI's scale, columns.
    let (w, h) = (size[0] as f32 / scale, size[1] as f32 / scale);
    let (near, far) = (1000.0f32, 11000.0f32);
    let projection = 64;
    data[projection] = 2.0 / w;
    data[projection + 5] = -2.0 / h;
    // `Projection.getMatrix`: reversed Z, with 0..1 clip depth on the 26.3 GPU backend.
    // Keep the original text bridge's depth convention independent of GUI fills and blits.
    let (z_scale, z_translation) = if kind != Kind::Text {
        (1.0 / (far - near), far / (far - near))
    } else {
        (2.0 / (near - far), (far + near) / (near - far))
    };
    data[projection + 10] = z_scale;
    data[projection + 12] = -1.0;
    data[projection + 13] = 1.0;
    data[projection + 14] = z_translation;
    data[projection + 15] = 1.0;
    let transforms = 128;
    for (matrix, z) in [(transforms, -11000.0), (transforms + 16, 0.0)] {
        data[matrix] = 1.0;
        data[matrix + 5] = 1.0;
        data[matrix + 10] = 1.0;
        data[matrix + 14] = z;
        data[matrix + 15] = 1.0;
    }
    data[transforms + 32..transforms + 36].fill(1.0);
    data
}

/// `range` split into runs bound to the same font page (or to the ordinary atlas).
pub(super) fn text_runs(
    vertices: &[HudVertex],
    mut range: std::ops::Range<u32>,
) -> impl Iterator<Item = (std::ops::Range<u32>, u32)> + '_ {
    std::iter::from_fn(move || {
        let start = range.next()?;
        let page = vertices[start as usize].text;
        while range.start < range.end && vertices[range.start as usize].text == page {
            range.start += 1;
        }
        Some((start..range.start, page))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VSH: &str = "#version 330\nin vec3 Position;\nin vec4 Color;\nin vec2 UV0;\n\
        out vec4 vertexColor;\nout vec2 texCoord0;\n\
        void main() {\n    gl_Position = vec4(Position, 1.0);\n    vertexColor = Color;\n    texCoord0 = UV0;\n}\n";
    const FSH: &str = "#version 330\nuniform sampler2D Sampler0;\nin vec4 vertexColor;\nin vec2 texCoord0;\n\
        out vec4 fragColor;\n\
        void main() {\n    fragColor = texture(Sampler0, texCoord0) * vertexColor;\n}\n";

    /// A server pack reaches the atlas as one resolved source passed as root and defaults.
    #[test]
    fn a_packs_text_shader_is_used_from_the_resolved_source() {
        use crate::resource_source::Resource;
        let dir = tempfile::tempdir().unwrap();
        let (vanilla, pack) = (dir.path().join("vanilla"), dir.path().join("pack"));
        let vsh = "assets/minecraft/shaders/core/text.vsh";
        let fsh = "assets/minecraft/shaders/core/text.fsh";
        for (root, vertex) in [
            (&vanilla, VSH.to_owned()),
            (&pack, VSH.replace("1.0)", "2.0)")),
        ] {
            std::fs::create_dir_all(root.join("assets/minecraft/shaders/core")).unwrap();
            std::fs::write(root.join(vsh), vertex).unwrap();
            std::fs::write(root.join(fsh), FSH).unwrap();
        }
        let base = ResourceSource::directory(vanilla.clone());
        let resolve = || {
            let files = [
                (
                    vsh,
                    Resource::file(ResourceSource::directory(pack.clone()), vsh.into()),
                ),
                (fsh, Resource::file(base.clone(), fsh.into())),
            ]
            .into_iter()
            .map(|(name, resource)| (name.to_owned(), resource))
            .collect();
            ResourceSource::layered(files, base.clone())
        };
        let resolved = resolve();
        let load = |root, defaults| {
            load_text(
                root,
                defaults,
                &["IS_GUI"],
                &TEXT_GLUE,
                &mut Modifiers::default(),
            )
        };
        assert!(load(&resolved, &resolved).is_some(), "the pack's shader");
        assert!(load(&base, &base).is_none(), "vanilla's own draws natively");
        // Its own top layer holds the pack's shader; the vanilla one is only underneath.
        let explicit = resolve();
        assert!(
            load(&resolved, &explicit).is_none(),
            "a caller's own defaults stay the baseline"
        );
    }

    /// One `core/text` draws in the world, where it may write depth, and in the GUI (#29238).
    #[test]
    fn a_packs_text_shader_may_write_depth() {
        use crate::resource_source::Resource;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_, device, _)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let fsh = FSH.replace("void main() {", "void main() {\n    gl_FragDepth = 0.5;");
        let root = ResourceSource::indexed(
            [("vsh", VSH.to_owned()), ("fsh", fsh)]
                .map(|(ext, text)| {
                    let name = format!("assets/minecraft/shaders/core/text.{ext}");
                    (name, Resource::bytes(text.into()))
                })
                .into(),
        );
        let none = ResourceSource::indexed(Default::default());
        let mut modifiers = Modifiers::default();
        let program = load_text(&root, &none, &["IS_GUI"], &TEXT_GLUE, &mut modifiers).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let atlas = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        for coverage in [false, true] {
            let kind = Kind::Text;
            assert!(
                PackText::new(&device, format, &atlas, &program, coverage, kind, None).is_some()
            );
        }
    }

    #[test]
    fn the_gui_projection_maps_gui_pixels_to_the_screen() {
        let mut batch = HudBatch::scratch([1920, 1080]);
        batch.scale = 4.0;
        let data = uniforms(&batch, [1920, 1080], batch.scale, Kind::Text);
        let column = |matrix: usize, c: usize| &data[matrix + 4 * c..matrix + 4 * c + 4];
        let apply = |matrix: usize, v: [f32; 4]| -> [f32; 4] {
            std::array::from_fn(|r| (0..4).map(|c| column(matrix, c)[r] * v[c]).sum())
        };
        // ProjMat * ModelViewMat * (x, y, 0, 1) for the GUI's corners: 480 x 270 GUI pixels.
        for ([x, y], [cx, cy]) in [([0.0, 0.0], [-1.0, 1.0]), ([480.0, 270.0], [1.0, -1.0])] {
            let clip = apply(64, apply(128, [x, y, 0.0, 1.0]));
            assert!(
                (clip[0] - cx).abs() < 1e-5 && (clip[1] - cy).abs() < 1e-5,
                "{clip:?}"
            );
            // At GL's far plane, as vanilla's GUI is.
            assert!((clip[2] - 1.0).abs() < 1e-4, "{clip:?}");
        }
        // A pack finds the GUI scale as ScreenSize.x * ProjMat[0][0] / 2.
        assert!((data[8] * data[64] / 2.0 - 4.0).abs() < 1e-4);
    }

    #[test]
    fn text_splits_from_the_rest() {
        let vertex = |text| HudVertex {
            pos: [0.0; 2],
            uv: [0.0; 2],
            color: 0,
            depth: 0.0,
            glint_uv: [0.0; 2],
            cit_tint: u32::MAX,
            text,
        };
        let vertices: Vec<HudVertex> = [0, 0, 2, 2, 3, 0].into_iter().map(vertex).collect();
        assert_eq!(
            text_runs(&vertices, 1..6).collect::<Vec<_>>(),
            [(1..2, 0), (2..4, 2), (4..5, 3), (5..6, 0)]
        );
    }
}
