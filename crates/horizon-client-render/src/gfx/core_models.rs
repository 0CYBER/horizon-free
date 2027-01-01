//! Pack core stages for the native GUI item and ordinary world model paths.
use std::{collections::HashMap, ops::Range};

use super::oit::Stage;
use crate::block_entity_render::{END_GATEWAY_LAYER, END_PORTAL_LAYER};
use crate::core_shader::{CoreProgram, FragmentGlue, Glue, other_binding, translate_core_mapped};
use crate::hud::copy_sprites::SpriteCopies;
use crate::hud::{HudAtlas, Rect, TextureFlags};
use crate::resource_source::ResourceSource;
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt as _;

const INPUTS: &[(&str, &str)] = &[
    ("Position", "vec3"),
    ("Color", "vec4"),
    ("UV0", "vec2"),
    ("UV1", "ivec2"),
    ("UV2", "ivec2"),
    ("Normal", "vec3"),
];

/// `GuiItemAtlas.drawToSlot`: the complete tint, posed normal and full-bright light coordinates.
const ITEM: Glue = Glue {
    inputs: INPUTS,
    prelude: "layout(location=0) in vec2 hz_xy;
              layout(location=1) in vec2 hz_uv;
              layout(location=2) in vec4 hz_tint;
              layout(location=3) in float hz_z;
              layout(location=4) in vec2 hz_aux;",
    setup: "Position = vec3(hz_xy, hz_z); Color = hz_tint; UV0 = hz_uv;
            UV1 = ivec2(0, 10); UV2 = ivec2(240);
            int bits = int(hz_aux.x);
            Normal = vec3((ivec3(bits, bits >> 8, bits >> 16) & 255) - 127) / 127.0;",
    // The GUI path sorts faces itself and has no depth attachment.
    finish: "",
    // `HudBatch::quad_3d` emits corners 0, 1, 2, 0, 2, 3.
    vertex_id: "(int(gl_VertexIndex) / 6) * 4 + (int(gl_VertexIndex) % 6 < 3 ? int(gl_VertexIndex) % 6 : (int(gl_VertexIndex) % 6 == 3 ? 0 : int(gl_VertexIndex) % 6 - 2))",
};

const ITEM_PICTURE: Glue = Glue {
    // Row zero is the GL framebuffer's bottom row. Store it there in the sampled texture
    // too, so both gl_FragCoord in the item and texelFetch in the blit use GL coordinates.
    finish: "gl_Position.y = -gl_Position.y;",
    ..ITEM
};

const ITEM_PICTURE_COLOR: FragmentGlue = FragmentGlue {
    prelude: "",
    color: "hz_color",
    bottom_up: true,
};

// Both world pipelines use ENTITY_ATTRIBUTES. Match entity.wgsl before a pack reads
// UV2, including in global initializers. Positions and lights are camera-relative.
const WORLD_INPUTS: &str = r#"
layout(location=0) in vec3 hz_pos;
layout(location=1) in vec2 hz_uv;
layout(location=2) in uint hz_layer;
layout(location=3) in vec4 hz_tint;
layout(location=4) in uvec4 hz_light;
layout(location=5) in vec4 hz_normal;
layout(location=6) in vec2 hz_item;
layout(std140,set=0,binding=10) uniform HorizonModelFrame {
    vec4 hz_frame;
    vec4 hz_lights[16];
};
layout(std140,set=0,binding=11) uniform HorizonTextureBounds { vec4 hz_rect; };
ivec2 hz_light_coords() {
    float block = float(hz_light.y);
    for (int i = 0; i < int(hz_frame.y); ++i) {
        vec4 source = hz_lights[i];
        block = max(block, 16.0 * (source.w - distance(hz_pos, source.xyz)));
    }
    return ivec2(round(block), hz_light.x);
}
"#;

/// `ModelFeatureRenderer.prepareModel`: pose and colour before the cardinal shade, and
/// coordinates relative to the actual `RenderType` entity image rather than to our packing.
const ENTITY: Glue = Glue {
    inputs: INPUTS,
    prelude: WORLD_INPUTS,
    setup: "Position = hz_pos; Color = hz_tint; Normal = hz_normal.xyz;
            UV0 = (hz_uv - hz_rect.xy) / hz_rect.zw;
            UV2 = hz_light_coords();
            uint overlay = hz_layer & 65535u;
            UV1 = overlay == 1u ? ivec2(0, 3) : ivec2(overlay == 5u ? 15 :
                  (overlay >= 16u && overlay < 32u ? int(overlay) - 16 : 0), 10);",
    finish: "",
    vertex_id: "int(gl_VertexIndex)",
};

/// `ItemFeatureRenderer` in the level (`RenderPipelines.item`): the quad's posed
/// position, normal and tint before the cardinal shade, with UVs in the atlas the shader
/// samples. `WorldSink` keeps the shade it baked into the colour in `glint_uv.x`.
const ITEM_WORLD: Glue = Glue {
    inputs: INPUTS,
    prelude: WORLD_INPUTS,
    setup: "Position = hz_pos; Normal = hz_normal.xyz; UV0 = hz_uv;
            Color = vec4(min(hz_tint.rgb / max(hz_item.x, 1.0 / 255.0), vec3(1.0)), hz_tint.a);
            UV1 = ivec2(0, 10); UV2 = hz_light_coords();",
    finish: "",
    vertex_id: "int(gl_VertexIndex)",
};

const WORLD_COLOR: FragmentGlue = FragmentGlue {
    bottom_up: false,
    prelude: concat!(
        "layout(std140,set=0,binding=10) uniform HorizonModelFrame { vec4 hz_frame; };
// An `Rgba16Float` frame holds at most 65504; neither branch writes a negative colour.
vec4 hz_world_color(vec4 color) {
    vec3 rgb = max(color.rgb, vec3(0.0));
    return vec4(hz_frame.x != 0.0 ? min(pow(rgb, vec3(2.2)), vec3(65504.0)) : rgb, color.a);
}",
        include_str!("core_text/oit.glsl")
    ),
    color: "hz_world_stage(hz_color)",
};

/// `AbstractEndPortalRenderer.submitCube` (`RenderPipelines.endPortal`): the
/// faces have a position only.
const PORTAL: Glue = Glue {
    inputs: &[("Position", "vec3")],
    prelude: WORLD_INPUTS,
    setup: "Position = hz_pos;",
    finish: "",
    vertex_id: "int(gl_VertexIndex)",
};

/// [`WORLD_COLOR`] for vanilla's unblended portal pipelines: the alpha a pack writes doesn't show.
const PORTAL_COLOR: FragmentGlue = FragmentGlue {
    color: "hz_frame.x != 0.0 ? vec4(min(pow(max(hz_color.rgb, vec3(0.0)), vec3(2.2)), vec3(65504.0)), 1.0) : vec4(max(hz_color.rgb, vec3(0.0)), 1.0)",
    ..WORLD_COLOR
};

/// `Sampler0` and `Sampler1` of the portal pipelines (`AbstractEndPortalRenderer`).
const PORTAL_SPRITES: [&str; 2] = ["environment/end_sky", "entity/end_portal/end_portal"];

#[derive(Default)]
pub struct ModelShaders {
    pub(crate) item: Option<CoreProgram>,
    item_picture: Option<CoreProgram>,
    world_item: Option<CoreProgram>,
    /// `world_item` in the stages of the improved transparency, as `core/text` runs in them
    /// (`hud::pack_text::load_oit`).
    oit_item: Option<[CoreProgram; 3]>,
    entity: Option<CoreProgram>,
    entity_cull: Option<CoreProgram>,
    /// `core/rendertype_end_portal` for End portals, then End gateways.
    portals: [Option<CoreProgram>; 2],
}

impl ModelShaders {
    /// Whether a pack's `core/item` draws items in the level: `WorldSink` then tags the quads
    /// it can hand over.
    pub(crate) fn has_world_item(&self) -> bool {
        self.world_item.is_some()
    }

    /// Whether a pack's `core/item` draws GUI items.
    pub(crate) fn has_item(&self) -> bool {
        self.item.is_some()
    }

    /// Whether a pack's `core/entity` draws entity models in the level.
    pub(crate) fn has_entity(&self) -> bool {
        self.entity.is_some() || self.entity_cull.is_some()
    }

    pub(crate) fn load(root: &ResourceSource, defaults: &ResourceSource) -> Self {
        let item = load(root, defaults, "item", &["ALPHA_CUTOUT 0.1"], &ITEM, None);
        let item_picture = item.as_ref().and_then(|_| {
            load(
                root,
                defaults,
                "item",
                &["ALPHA_CUTOUT 0.1"],
                &ITEM_PICTURE,
                Some(&ITEM_PICTURE_COLOR),
            )
        });
        let world_item = |stage: &[&str]| {
            load(
                root,
                defaults,
                "item",
                &[&["ALPHA_CUTOUT 0.1"], stage].concat(),
                &ITEM_WORLD,
                Some(&WORLD_COLOR),
            )
        };
        let [bounds, transmittance, accumulate] = super::core_text::STAGE_DEFINES;
        let plain_item = world_item(&[]);
        let oit_item = plain_item.as_ref().and_then(|_| {
            Some([
                world_item(&[bounds])?,
                world_item(&[transmittance])?,
                world_item(&[accumulate])?,
            ])
        });
        Self {
            item,
            item_picture,
            world_item: plain_item,
            oit_item,
            entity: load(
                root,
                defaults,
                "entity",
                &["ALPHA_CUTOUT 0.1", "PER_FACE_LIGHTING"],
                &ENTITY,
                Some(&WORLD_COLOR),
            ),
            entity_cull: load(
                root,
                defaults,
                "entity",
                &["ALPHA_CUTOUT 0.1"],
                &ENTITY,
                Some(&WORLD_COLOR),
            ),
            portals: ["PORTAL_LAYERS 15", "PORTAL_LAYERS 16"].map(|layers| {
                load(
                    root,
                    defaults,
                    "rendertype_end_portal",
                    &[layers],
                    &PORTAL,
                    Some(&PORTAL_COLOR),
                )
            }),
        }
    }
}

/// `ShaderManager.CompilationCache.getOrCompilePipeline`: both winning stages and their
/// imports come from the same generation. A resolved index's omissions are pack filters;
/// reading its underlay for a missing stage or include would undo those filters.
pub(crate) fn load(
    root: &ResourceSource,
    defaults: &ResourceSource,
    name: &str,
    defines: &[&str],
    glue: &Glue,
    output: Option<&FragmentGlue<'_>>,
) -> Option<CoreProgram> {
    let base = root.underlay().unwrap_or(defaults);
    let vertex_path = format!("assets/minecraft/shaders/core/{name}.vsh");
    let fragment_path = format!("assets/minecraft/shaders/core/{name}.fsh");
    let read = |path: &str| {
        root.read_to_string(path).ok().or_else(|| {
            (!root.contains(path) && root.underlay().is_none())
                .then(|| defaults.read_to_string(path).ok())
                .flatten()
        })
    };
    let vertex = read(&vertex_path)?;
    let fragment = read(&fragment_path)?;
    let include = |id: &str| {
        let (ns, path) = id.split_once(':')?;
        read(&format!("assets/{ns}/{path}"))
    };
    // Stock only when both stages match the base with their imports resolved: a pack may
    // replace an include alone.
    let base_include = |id: &str| {
        let (ns, path) = id.split_once(':')?;
        base.read_to_string(&format!("assets/{ns}/{path}")).ok()
    };
    let stock = |path: &str, text: &str| {
        const CORE: &str = "minecraft:shaders/core/";
        let Ok(base_text) = base.read_to_string(path) else {
            return false;
        };
        match (
            crate::core_shader::expand(text, CORE, &include),
            crate::core_shader::expand(&base_text, CORE, &base_include),
        ) {
            (Ok(ours), Ok(theirs)) => ours == theirs,
            _ => false,
        }
    };
    if stock(&vertex_path, &vertex) && stock(&fragment_path, &fragment) {
        return None;
    }
    match translate_core_mapped(
        &vertex,
        &fragment,
        defines,
        &include,
        glue,
        &|n| n == "Lighting",
        output,
    ) {
        Ok(program) => Some(program),
        Err(error) => {
            log::warn!("resource pack core/{name} ({defines:?}) is not used: {error}");
            None
        }
    }
}

const OFFSETS: [u64; 6] = [0, 256, 512, 768, 1024, 1280];
const SIZES: [u64; 6] = [48, 64, 160, 48, 32, ((WORDS - 320) * 4) as u64];
const WORDS: usize = 324 + 4 * crate::dynamic_light::MAX;

/// `DynamicUniforms.writeTransform`, `FogRenderer` and `Lighting` as std140 slices.
pub(crate) struct Uniforms([f32; WORDS]);

impl Uniforms {
    pub(crate) fn new(
        globals: [u8; 48],
        projection: Mat4,
        model_view: Mat4,
        fog: [f32; 4],
        distances: [f32; 6],
        lights: [Vec3; 2],
        linear: bool,
    ) -> Self {
        let mut data = [0.0; WORDS];
        bytemuck::cast_slice_mut(&mut data[..12]).copy_from_slice(&globals);
        data[64..80].copy_from_slice(&projection.to_cols_array());
        data[128..144].copy_from_slice(&model_view.to_cols_array());
        data[144..160].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
        data[160..164].fill(1.0);
        data[192..196].copy_from_slice(&fog);
        data[196..202].copy_from_slice(&distances);
        data[256..259].copy_from_slice(&lights[0].to_array());
        data[260..263].copy_from_slice(&lights[1].to_array());
        data[320] = u8::from(linear).into();
        Self(data)
    }

    pub(super) fn with_dynamic_lights(mut self, lights: &[[f32; 4]]) -> Self {
        let lights = &lights[..lights.len().min(crate::dynamic_light::MAX)];
        self.0[321] = lights.len() as f32;
        self.0[324..324 + lights.len() * 4].copy_from_slice(lights.as_flattened());
        self
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.0)
    }
}

/// The layout states the size `Resources::group` binds, so a program whose uniform block is
/// larger fails at pipeline creation (and falls back to native) rather than at draw time.
fn uniform_entry(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

pub(crate) fn material_sampler(device: &wgpu::Device, flags: TextureFlags) -> wgpu::Sampler {
    let address = if flags.clamp {
        wgpu::AddressMode::ClampToEdge
    } else {
        wgpu::AddressMode::Repeat
    };
    let filter = if flags.blur {
        wgpu::FilterMode::Linear
    } else {
        wgpu::FilterMode::Nearest
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: address,
        address_mode_v: address,
        min_filter: filter,
        mag_filter: filter,
        ..Default::default()
    })
}

pub(crate) fn texture(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::Texture {
    texture_with(device, label, size, wgpu::TextureUsages::empty())
}

fn texture_with(
    device: &wgpu::Device,
    label: &str,
    [width, height]: [u32; 2],
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | extra,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Creates a 2D RGBA8 texture while catching out-of-memory and validation failures
/// before callers invoke `create_view` or copy into an invalid handle.
fn try_texture(
    device: &wgpu::Device,
    label: &str,
    size: [u32; 2],
    extra: wgpu::TextureUsages,
) -> Option<wgpu::Texture> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let tex = texture_with(device, label, size, extra);
    let oom_err = pollster::block_on(oom.pop());
    let validation_err = pollster::block_on(validation.pop());
    if oom_err.is_some() || validation_err.is_some() {
        return None;
    }
    Some(tex)
}

/// `OverlayTexture`'s neutral and hurt rows are material inputs, not the diffuse texture.
fn overlay(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let t = texture(device, "Core model overlay", [16, 16]);
    let pixels: [[u8; 4]; 256] = std::array::from_fn(|i| {
        if i < 128 {
            crate::overlay::HURT_TEXEL
        } else {
            [255, 255, 255, crate::overlay::white_alpha((i % 16) as u32)]
        }
    });
    queue.write_texture(
        t.as_image_copy(),
        bytemuck::cast_slice(&pixels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(64),
            rows_per_image: None,
        },
        t.size(),
    );
    t.create_view(&Default::default())
}

/// What a core model pipeline draws into, and how.
#[derive(Clone, Copy, PartialEq)]
enum Pass<'a> {
    /// The GUI, or the level's ordinary entities and cutout items.
    Ordinary,
    /// A GUI item's own picture.
    Picture,
    /// The level's translucent items, as `Renderer::translucent_item_pipeline` draws them.
    Translucent,
    /// The same in a stage of the improved transparency, with the stage's group layout, as
    /// `oit_features::Features::entity`.
    Oit(Stage, &'a wgpu::BindGroupLayout),
}

pub(crate) struct Resources {
    layout: wgpu::BindGroupLayout,
    pub(crate) uniform: wgpu::Buffer,
    overlay: wgpu::TextureView,
    nearest: wgpu::Sampler,
    lighting: Option<u32>,
    world: bool,
}

impl Resources {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        program: &CoreProgram,
        world: bool,
    ) -> Self {
        let lighting = program
            .other
            .iter()
            .position(|n| n == "Lighting")
            .map(other_binding);
        let mut entries: Vec<_> = (0..4)
            .map(|i| uniform_entry(i, SIZES[i as usize]))
            .chain(lighting.map(|binding| uniform_entry(binding, SIZES[4])))
            .collect();
        if world {
            entries.extend([uniform_entry(10, SIZES[5]), uniform_entry(11, 16)]);
        }
        for (_, binding) in crate::core_shader::SAMPLERS {
            entries.extend([
                wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: binding + 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ]);
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Core model bindings"),
            entries: &entries,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Core model uniforms"),
            size: if world {
                (WORDS * 4) as u64
            } else {
                GUI_LIGHT_STRIDE * 2
            },
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            layout,
            uniform,
            lighting,
            world,
            overlay: overlay(device, queue),
            nearest: device.create_sampler(&Default::default()),
        }
    }

    pub(crate) fn group(
        &self,
        device: &wgpu::Device,
        diffuse: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
        bounds: Option<[f32; 4]>,
        base: u64,
    ) -> wgpu::BindGroup {
        let textures = [(diffuse, sampler), (&self.overlay, &self.nearest), lightmap];
        self.group_of(device, textures, bounds, base)
    }

    /// `textures`: `Sampler0` to `Sampler2`.
    fn group_of(
        &self,
        device: &wgpu::Device,
        textures: [(&wgpu::TextureView, &wgpu::Sampler); 3],
        bounds: Option<[f32; 4]>,
        base: u64,
    ) -> wgpu::BindGroup {
        let block = |binding, i: usize| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.uniform,
                offset: base + OFFSETS[i],
                size: wgpu::BufferSize::new(SIZES[i]),
            }),
        };
        let mut entries: Vec<_> = (0..4).map(|i| block(i as u32, i)).collect();
        if let Some(binding) = self.lighting {
            entries.push(block(binding, 4));
        }
        let bounds = bounds.map(|rect| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Core model texture bounds"),
                contents: bytemuck::bytes_of(&rect),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });
        if self.world {
            entries.push(block(10, 5));
            entries.push(wgpu::BindGroupEntry {
                binding: 11,
                resource: bounds.as_ref().unwrap().as_entire_binding(),
            });
        }
        for ((_, binding), (view, sampler)) in
            crate::core_shader::SAMPLERS.into_iter().zip(textures)
        {
            entries.push(wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: binding + 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Core model material"),
            layout: &self.layout,
            entries: &entries,
        })
    }

    pub(crate) fn pipeline(
        &self,
        device: &wgpu::Device,
        program: &CoreProgram,
        format: wgpu::TextureFormat,
        buffer: wgpu::VertexBufferLayout<'_>,
        cull: bool,
        coverage: bool,
    ) -> Option<super::hud_coverage::Pipeline> {
        let pass = Pass::Ordinary;
        self.pipeline_for(device, program, format, buffer, cull, coverage, pass)
    }

    fn pipeline_for(
        &self,
        device: &wgpu::Device,
        program: &CoreProgram,
        format: wgpu::TextureFormat,
        buffer: wgpu::VertexBufferLayout<'_>,
        cull: bool,
        coverage: bool,
        target: Pass<'_>,
    ) -> Option<super::hud_coverage::Pipeline> {
        let label = Some("Resource pack core model program");
        let picture = target == Pass::Picture;
        let oit = match target {
            Pass::Oit(stage, layout) => Some((stage, layout)),
            _ => None,
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = |source: &naga::Module| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label,
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(source.clone())),
            })
        };
        let vertex = module(&program.vertex);
        // The GUI item pass has no depth attachment, so a fragment shader that writes
        // gl_FragDepth would fail pipeline validation on wgpu. Strip that output when
        // !self.world (matching GL, where writes without a depth buffer are ignored).
        let stripped = (!self.world && !picture)
            .then(|| strip_frag_depth(&program.fragment, "main"))
            .flatten();
        let fragment_module = stripped.as_ref().unwrap_or(&program.fragment);
        let fragment = module(fragment_module);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[Some(&self.layout), None, oit.map(|(_, layout)| layout)]
                [..if oit.is_some() { 3 } else { 1 }],
            ..Default::default()
        });
        let targets = match oit {
            Some((stage, _)) => super::oit::stage_targets(stage),
            None => vec![Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        };
        let desc = wgpu::RenderPipelineDescriptor {
            label,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vertex,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(buffer)],
            },
            primitive: wgpu::PrimitiveState {
                front_face: if picture {
                    wgpu::FrontFace::Cw
                } else {
                    wgpu::FrontFace::Ccw
                },
                cull_mode: cull.then_some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: (self.world || picture).then_some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(oit.is_none()),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: match target {
                        Pass::Picture | Pass::Translucent => 0,
                        Pass::Ordinary | Pass::Oit(..) => 128,
                    },
                    ..Default::default()
                },
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        };
        let result = super::hud_coverage::Pipeline::new(
            device,
            &desc,
            wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(fragment_module.clone())),
            coverage,
        );
        if let Some(error) = pollster::block_on(scope.pop()) {
            log::warn!("resource pack model pipeline is not used: {error}");
            return None;
        }
        result
    }
}

fn is_frag_depth(binding: Option<&naga::Binding>) -> bool {
    matches!(
        binding,
        Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
    )
}

/// Drops `@builtin(frag_depth)` from a fragment entry point's struct return so pipelines
/// without a depth attachment pass validation. Returns `None` when the shader does not
/// write depth or when depth is its only output (no remaining color output).
pub(crate) fn strip_frag_depth(source: &naga::Module, entry_name: &str) -> Option<naga::Module> {
    let ep_idx = source
        .entry_points
        .iter()
        .position(|e| e.stage == naga::ShaderStage::Fragment && e.name == entry_name)?;
    let result = source.entry_points[ep_idx].function.result.clone()?;
    let naga::TypeInner::Struct { members, span } = &source.types[result.ty].inner else {
        return None;
    };
    if !members.iter().any(|m| is_frag_depth(m.binding.as_ref())) {
        return None;
    }
    let kept_indices: Vec<usize> = members
        .iter()
        .enumerate()
        .filter(|(_, m)| !is_frag_depth(m.binding.as_ref()))
        .map(|(i, _)| i)
        .collect();
    if kept_indices.is_empty() {
        return None;
    }
    let kept_members: Vec<naga::StructMember> =
        kept_indices.iter().map(|&i| members[i].clone()).collect();
    let struct_span = *span;
    let mut module = source.clone();
    let ir_span = naga::Span::UNDEFINED;
    let mut original = std::mem::take(&mut module.entry_points[ep_idx].function);
    let wrapper_args = original.arguments.clone();
    for arg in &mut original.arguments {
        arg.binding = None;
    }
    original.result.as_mut()?.binding = None;
    original.name = Some("color_with_depth".into());
    let helper = module.functions.append(original, ir_span);
    let (new_result, ret_expr) = {
        let f = &mut module.entry_points[ep_idx].function;
        f.arguments = wrapper_args;
        let args: Vec<_> = (0..f.arguments.len())
            .map(|i| {
                f.expressions
                    .append(naga::Expression::FunctionArgument(i as u32), ir_span)
            })
            .collect();
        let call = f
            .expressions
            .append(naga::Expression::CallResult(helper), ir_span);
        f.body.push(
            naga::Statement::Call {
                function: helper,
                arguments: args,
                result: Some(call),
            },
            ir_span,
        );
        let emit_start = f.expressions.len();
        let (new_result, ret_expr) = if kept_indices.len() == 1 {
            let member = &kept_members[0];
            let value = f.expressions.append(
                naga::Expression::AccessIndex {
                    base: call,
                    index: kept_indices[0] as u32,
                },
                ir_span,
            );
            (
                naga::FunctionResult {
                    ty: member.ty,
                    binding: member.binding.clone(),
                },
                value,
            )
        } else {
            let components: Vec<_> = kept_indices
                .iter()
                .map(|&i| {
                    f.expressions.append(
                        naga::Expression::AccessIndex {
                            base: call,
                            index: i as u32,
                        },
                        ir_span,
                    )
                })
                .collect();
            let out_ty = module.types.insert(
                naga::Type {
                    name: None,
                    inner: naga::TypeInner::Struct {
                        members: kept_members,
                        span: struct_span,
                    },
                },
                ir_span,
            );
            let value = f.expressions.append(
                naga::Expression::Compose {
                    ty: out_ty,
                    components,
                },
                ir_span,
            );
            (
                naga::FunctionResult {
                    ty: out_ty,
                    binding: None,
                },
                value,
            )
        };
        f.body.push(
            naga::Statement::Emit(f.expressions.range_from(emit_start)),
            ir_span,
        );
        (new_result, ret_expr)
    };
    let f = &mut module.entry_points[ep_idx].function;
    f.result = Some(new_result);
    f.body.push(
        naga::Statement::Return {
            value: Some(ret_expr),
        },
        ir_span,
    );
    Some(module)
}

fn key([u, v]: [f32; 2]) -> [u32; 2] {
    [u.to_bits(), v.to_bits()]
}

struct Variant {
    resources: Resources,
    pipeline: super::hud_coverage::Pipeline,
}

struct Material {
    groups: [Option<wgpu::BindGroup>; 2],
    /// A downloaded skin's atlas slot (`hud::SKIN_SLOTS`), which takes another skin at run
    /// time: its rect and the image a frame that draws it copies the slot into.
    slot: Option<(Rect, wgpu::Texture)>,
}

/// What draws a run of the entity geometry: Horizon's own pipeline, the pack's `core/entity`
/// with an entity image (its key and cull variant), its `core/item` (cull variant), or its
/// `core/rendertype_end_portal` (portal, gateway).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Native,
    Entity([u32; 2], usize),
    Item(usize),
    Portal(usize),
}

/// The pack's `core/item` on the translucent sheet, drawn with `World::items`' bindings: the
/// classic pipeline, and the improved transparency's three where the device has it.
struct TranslucentItems {
    classic: super::hud_coverage::Pipeline,
    oit: Option<[super::hud_coverage::Pipeline; 3]>,
}

pub(super) struct World {
    variants: [Option<Variant>; 2],
    materials: HashMap<[u32; 2], Material>,
    /// `core/item` over the whole atlas, which `WorldSink`'s UVs index, without and with
    /// back-face culling.
    items: [Option<(Variant, wgpu::BindGroup)>; 2],
    translucent_items: [Option<TranslucentItems>; 2],
    /// `core/rendertype_end_portal` for End portals, then End gateways.
    portals: [Option<(Variant, wgpu::BindGroup)>; 2],
    runs: Vec<(Range<u32>, Run)>,
    /// The translucent items' quads in draw order, and the cull variant of those the pack draws.
    translucent_runs: Vec<(Range<u32>, Option<usize>)>,
    /// The atlas the materials come from.
    source: wgpu::Texture,
}

fn ordinary(layer: u32) -> bool {
    // Glows, OIT, enchantments and other special pipelines aren't equivalent to ENTITY_CUTOUT.
    layer & !(0xffff | super::BANNER_PATTERN) == 0 && matches!(layer & 65535, 0 | 1 | 5 | 16..=31)
}

impl World {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        source: &wgpu::Texture,
        atlas: &HudAtlas,
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
    ) -> Option<Self> {
        let shaders = &atlas.model_shaders;
        let variants = std::array::from_fn(|i| {
            let program = [&shaders.entity, &shaders.entity_cull][i].as_ref()?;
            let resources = Resources::new(device, queue, program, true);
            let pipeline = resources.pipeline(
                device,
                program,
                format,
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<super::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &super::ENTITY_ATTRIBUTES,
                },
                i != 0,
                false,
            )?;
            Some(Variant {
                resources,
                pipeline,
            })
        });
        let atlas_view = source.create_view(&Default::default());
        let atlas_sampler = material_sampler(
            device,
            TextureFlags {
                clamp: true,
                blur: false,
            },
        );
        let items = std::array::from_fn(|i| {
            let program = shaders.world_item.as_ref()?;
            let resources = Resources::new(device, queue, program, true);
            let pipeline = resources.pipeline(
                device,
                program,
                format,
                wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<super::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &super::ENTITY_ATTRIBUTES,
                },
                i != 0,
                false,
            )?;
            let group = resources.group(
                device,
                &atlas_view,
                &atlas_sampler,
                lightmap,
                Some([0.0, 0.0, 1.0, 1.0]),
                0,
            );
            Some((
                Variant {
                    resources,
                    pipeline,
                },
                group,
            ))
        });
        let portals = portals(device, queue, format, source, atlas, lightmap);
        if variants.iter().all(Option::is_none) && items.iter().chain(&portals).all(Option::is_none)
        {
            return None;
        }
        let stages = super::oit::supported(device).then(|| super::oit::stage_layouts(device));
        let translucent_items = std::array::from_fn(|i| {
            let (variant, _) = items[i].as_ref()?;
            let pipeline = |program, pass| {
                let buffer = wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<super::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &super::ENTITY_ATTRIBUTES,
                };
                let resources = &variant.resources;
                resources.pipeline_for(device, program, format, buffer, i != 0, false, pass)
            };
            let oit = stages.as_ref().zip(shaders.oit_item.as_ref());
            Some(TranslucentItems {
                classic: pipeline(shaders.world_item.as_ref()?, Pass::Translucent)?,
                oit: oit.and_then(|(layouts, programs)| {
                    let stage = |stage: Stage| {
                        let i = stage as usize;
                        pipeline(&programs[i], Pass::Oit(stage, &layouts[i]))
                    };
                    Some([
                        stage(Stage::DepthBounds)?,
                        stage(Stage::Transmittance)?,
                        stage(Stage::Accumulate)?,
                    ])
                }),
            })
        });
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Core entity textures"),
        });
        let mut materials = HashMap::new();
        let entities = variants.iter().any(Option::is_some);
        for (name, &rect) in atlas.sprites.iter().filter(|_| entities) {
            let path = name.split_once(':').map_or(name.as_str(), |(_, p)| p);
            let slot = path.starts_with("horizon/skin");
            if !(path.starts_with("entity/") || path.starts_with("skins/") || slot) {
                continue;
            }
            let size = (atlas.width, atlas.height);
            let (w, h) = rect.texels(size);
            if w == 0 || h == 0 {
                continue;
            }
            let none = wgpu::TextureUsages::empty();
            let Some(t) = try_texture(device, "Core entity material", [w, h], none) else {
                let _ = pollster::block_on(oom.pop());
                return None;
            };
            copy_sprite(&mut encoder, source, rect, &t, [0, 0]);
            let view = t.create_view(&Default::default());
            let sampler =
                material_sampler(device, atlas.flags.get(name).copied().unwrap_or_default());
            let bounds = [rect.u0, rect.v0, rect.u1 - rect.u0, rect.v1 - rect.v0];
            let groups = variants.each_ref().map(|variant| {
                variant.as_ref().map(|v| {
                    v.resources
                        .group(device, &view, &sampler, lightmap, Some(bounds), 0)
                })
            });
            let slot = slot.then_some((rect, t));
            materials.insert(key([rect.u0, rect.v0]), Material { groups, slot });
        }
        queue.submit([encoder.finish()]);
        if pollster::block_on(oom.pop()).is_some() {
            return None;
        }
        Some(Self {
            variants,
            materials,
            items,
            translucent_items,
            portals,
            runs: Vec::new(),
            translucent_runs: Vec::new(),
            source: source.clone(),
        })
    }

    pub(super) fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        uniforms: &Uniforms,
        skin: Option<&super::entity_skin::SkinFrame>,
        posed: u32,
        cpu: &[super::Vertex],
    ) {
        let bound = self.items.iter().chain(&self.portals).flatten();
        let bound = bound.map(|(variant, _)| variant);
        for variant in self.variants.iter().flatten().chain(bound) {
            queue.write_buffer(&variant.resources.uniform, 0, uniforms.bytes());
        }
        self.runs.clear();
        let lookup = |uv, cull: bool| {
            let index = usize::from(cull);
            let id = key(uv);
            self.materials.get(&id)?.groups[index].as_ref()?;
            Some(Run::Entity(id, index))
        };
        if let Some(skin) = skin.filter(|_| posed != 0) {
            for job in &skin.jobs {
                let material = (job.mode == super::entity_skin::SkinJob::MODEL
                    && ordinary(job.overlay))
                .then(|| lookup([job.rect[0], job.rect[1]], job.cull != 0))
                .flatten();
                push_run(
                    &mut self.runs,
                    job.dst / 4..(job.dst + job.count) / 4,
                    material.unwrap_or(Run::Native),
                );
            }
        }
        for (i, quad) in cpu.as_chunks::<4>().0.iter().enumerate() {
            let v = &quad[0];
            let [u, tagged_v] = v.glint_uv;
            let material = if tagged_v == super::CORE_ITEM_QUAD && v.layer == 0 {
                // WorldSink's plain item quad: w is 0, or CULL_BACK's 1 for a culling one.
                let index = usize::from(v.normal[3] != 0);
                self.items[index].as_ref().map(|_| Run::Item(index))
            } else if let END_PORTAL_LAYER | END_GATEWAY_LAYER = v.layer {
                let index = usize::from(v.layer == END_GATEWAY_LAYER);
                self.portals[index].as_ref().map(|_| Run::Portal(index))
            } else {
                (tagged_v.is_sign_negative()
                    && ordinary(v.layer)
                    && v.normal[3].unsigned_abs() >= 126)
                    .then(|| lookup([u, -tagged_v], v.normal[3] == -126))
                    .flatten()
            };
            let q = posed / 4 + i as u32;
            push_run(&mut self.runs, q..q + 1, material.unwrap_or(Run::Native));
        }
        // A skin slot holds whichever skin took it last: copy the ones drawn this frame.
        let mut copied = std::collections::HashSet::new();
        for (_, run) in &self.runs {
            if let Run::Entity(id, _) = run
                && copied.insert(*id)
                && let Some((rect, image)) = &self.materials[id].slot
            {
                copy_sprite(encoder, &self.source, *rect, image, [0, 0]);
            }
        }
    }

    /// After [`Self::prepare`]: which of the translucent items the pack draws. `vertices` are
    /// theirs, from quad `first` of the entity buffer on; none in a frame it doesn't draw in.
    pub(super) fn prepare_translucent(&mut self, first: u32, vertices: &[super::Vertex]) {
        self.translucent_runs.clear();
        for (quad, q) in vertices.as_chunks::<4>().0.iter().zip(first..) {
            let v = &quad[0];
            let pack = v.glint_uv[1] == super::CORE_ITEM_QUAD
                && v.layer == super::TRANSLUCENT_ITEM_OVERLAY;
            let cull = usize::from(v.normal[3] != 0);
            let run = (pack && self.translucent_items[cull].is_some()).then_some(cull);
            push_run(&mut self.translucent_runs, q..q + 1, run);
        }
    }

    /// Whether [`Self::draw_translucent`] has this frame's translucent items.
    pub(super) fn has_translucent(&self) -> bool {
        !self.translucent_runs.is_empty()
    }

    /// The translucent items, in the improved transparency's `stage` or the classic pass, the
    /// pack's quads and the `native` ones in the order they lie in the entity buffer.
    pub(super) fn draw_translucent(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        stage: Option<Stage>,
        native: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
    ) {
        for (run, cull) in &self.translucent_runs {
            let pack = cull.and_then(|i| {
                let translucent = self.translucent_items[i].as_ref()?;
                let pipeline = match stage {
                    Some(stage) => &translucent.oit.as_ref()?[stage as usize],
                    None => &translucent.classic,
                };
                Some((pipeline.get(false), &self.items[i].as_ref()?.1))
            });
            let (pipeline, group) = pack.unwrap_or((native, group));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw_indexed(0..run.len() as u32 * 6, (run.start * 4) as i32, 0..1);
        }
    }

    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        native: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
    ) {
        self.draw_range(pass, native, group, 0..u32::MAX);
    }

    pub(super) fn draw_range(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        native: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
        quads: Range<u32>,
    ) {
        for (run, material) in &self.runs {
            let start = run.start.max(quads.start);
            let end = run.end.min(quads.end);
            if start >= end {
                continue;
            }
            match material {
                Run::Entity(key, i) => {
                    pass.set_pipeline(self.variants[*i].as_ref().unwrap().pipeline.get(false));
                    pass.set_bind_group(0, self.materials[key].groups[*i].as_ref().unwrap(), &[]);
                }
                Run::Item(i) => {
                    let (variant, items) = self.items[*i].as_ref().unwrap();
                    pass.set_pipeline(variant.pipeline.get(false));
                    pass.set_bind_group(0, items, &[]);
                }
                Run::Portal(i) => {
                    let (variant, textures) = self.portals[*i].as_ref().unwrap();
                    pass.set_pipeline(variant.pipeline.get(false));
                    pass.set_bind_group(0, textures, &[]);
                }
                Run::Native => {
                    pass.set_pipeline(native);
                    pass.set_bind_group(0, group, &[]);
                }
            }
            pass.draw_indexed(start * 6..end * 6, 0, 0..1);
        }
    }
}

/// The pack's portal pipelines, each with the two portal textures as images of their own: a
/// pack's shader reads them with coordinates of the whole texture, which may repeat.
fn portals(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    source: &wgpu::Texture,
    atlas: &HudAtlas,
    lightmap: (&wgpu::TextureView, &wgpu::Sampler),
) -> [Option<(Variant, wgpu::BindGroup)>; 2] {
    let programs = &atlas.model_shaders.portals;
    if programs.iter().all(Option::is_none) {
        return [None, None];
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Core portal textures"),
    });
    let mut image = |name: &str| {
        let rect = *atlas.sprites.get(name)?;
        let size = rect.texels((atlas.width, atlas.height));
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let none = wgpu::TextureUsages::empty();
        let texture = try_texture(device, "Core portal texture", [size.0, size.1], none)?;
        copy_sprite(&mut encoder, source, rect, &texture, [0, 0]);
        let flags = atlas.flags.get(name).copied().unwrap_or_default();
        Some((
            texture.create_view(&Default::default()),
            material_sampler(device, flags),
        ))
    };
    let [Some(sky), Some(portal)] = PORTAL_SPRITES.map(&mut image) else {
        return [None, None];
    };
    queue.submit([encoder.finish()]);
    programs.each_ref().map(|program| {
        let program = program.as_ref()?;
        let resources = Resources::new(device, queue, program, true);
        let pipeline = resources.pipeline(
            device,
            program,
            format,
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<super::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &super::ENTITY_ATTRIBUTES,
            },
            true,
            false,
        )?;
        let textures = [(&sky.0, &sky.1), (&portal.0, &portal.1), lightmap];
        let group = resources.group_of(device, textures, Some([0.0, 0.0, 1.0, 1.0]), 0);
        Some((
            Variant {
                resources,
                pipeline,
            },
            group,
        ))
    })
}

fn push_run<K: Eq>(runs: &mut Vec<(Range<u32>, K)>, range: Range<u32>, key: K) {
    match runs.last_mut() {
        Some((before, current)) if *current == key && before.end == range.start => {
            before.end = range.end
        }
        _ => runs.push((range, key)),
    }
}

pub(crate) fn copy_sprite(
    encoder: &mut wgpu::CommandEncoder,
    source: &wgpu::Texture,
    rect: Rect,
    dest: &wgpu::Texture,
    [x, y]: [u32; 2],
) {
    let size = (source.width(), source.height());
    let (width, height) = rect.texels(size);
    let origin = wgpu::Origin3d {
        x: (rect.u0 * size.0 as f32).round() as u32,
        y: (rect.v0 * size.1 as f32).round() as u32,
        z: 0,
    };
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            origin,
            ..source.as_image_copy()
        },
        wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x, y, z: 0 },
            ..dest.as_image_copy()
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

const GUI_LIGHT_STRIDE: u64 = 1536;

pub(crate) struct Gui {
    variant: Variant,
    picture_pipeline: Option<super::hud_coverage::Pipeline>,
    lights: [[Vec3; 2]; 2],
    items: Sheet,
    /// `Sheets.cutoutBlockItemSheet`, for sprites only the blocks atlas has.
    blocks: Option<Sheet>,
}

/// One stitched atlas `core/item` samples, bound with each of the two GUI lightings.
struct Sheet {
    groups: [wgpu::BindGroup; 2],
    texture: wgpu::Texture,
    animated: SpriteCopies,
}

impl Gui {
    /// `Sheets.cutoutItemSheet`: bind the stitched items image, not the GUI texture or an
    /// isolated sprite. Share the current sprite uploads with that sheet for animated icons.
    /// `layouts`: the items atlas, then the blocks atlas.
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        coverage: bool,
        source: &wgpu::Texture,
        atlas: &HudAtlas,
        layouts: [&HashMap<String, Rect>; 2],
        lights: [[Vec3; 2]; 2],
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
    ) -> Option<(Self, crate::hud::ItemSprites)> {
        let program = atlas.model_shaders.item.as_ref()?;
        let resources = Resources::new(device, queue, program, false);
        let vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::hud::HudVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4,3=>Float32,4=>Float32x2],
        };
        let pipeline =
            resources.pipeline(device, program, format, vertex.clone(), false, coverage)?;
        let picture_pipeline = atlas
            .blit_shader
            .as_ref()
            .and(atlas.model_shaders.item_picture.as_ref())
            .and_then(|program| {
                resources.pipeline_for(
                    device,
                    program,
                    wgpu::TextureFormat::Rgba8Unorm,
                    vertex,
                    true,
                    false,
                    Pass::Picture,
                )
            });
        let sheet = |layout| Sheet::new(device, queue, &resources, source, atlas, layout, lightmap);
        let (items, item_sprites) = sheet(layouts[0])?;
        let (blocks, block_sprites) = sheet(layouts[1]).unzip();
        // `MaterialBaker.get`: the items atlas first, then the blocks atlas.
        let mut sprites: crate::hud::ItemSprites = block_sprites
            .unwrap_or_default()
            .into_iter()
            .map(|(name, rect)| (name, (rect, true)))
            .collect();
        sprites.extend(
            item_sprites
                .into_iter()
                .map(|(name, rect)| (name, (rect, false))),
        );
        Some((
            Self {
                variant: Variant {
                    resources,
                    pipeline,
                },
                picture_pipeline,
                lights,
                items,
                blocks,
            },
            sprites,
        ))
    }

    /// Copies the animated sprites flagged in `changed` from the shared atlas to the sheets.
    pub(crate) fn animate(
        &mut self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Texture,
        changed: &[bool],
    ) {
        for sheet in std::iter::once(&mut self.items).chain(&mut self.blocks) {
            sheet
                .animated
                .record(uploads, encoder, source, &sheet.texture, changed);
        }
    }

    fn group(&self, material: crate::hud::ItemMaterial) -> &wgpu::BindGroup {
        let sheet = self
            .blocks
            .as_ref()
            .filter(|_| material.blocks)
            .unwrap_or(&self.items);
        &sheet.groups[usize::from(material.block_light)]
    }
}

impl Sheet {
    /// The sheet of `layout`, and the sprites of it that `atlas` could fill.
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resources: &Resources,
        source: &wgpu::Texture,
        atlas: &HudAtlas,
        layout: &HashMap<String, Rect>,
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
    ) -> Option<(Self, HashMap<String, Rect>)> {
        let missing = layout.get("missingno")?;
        let size = [
            (missing.w as f32 / (missing.u1 - missing.u0)).round() as u32,
            (missing.h as f32 / (missing.v1 - missing.v0)).round() as u32,
        ];
        if size.contains(&0) || size.into_iter().max()? > device.limits().max_texture_dimension_2d {
            return None;
        }
        // Where the atlas can be written by a compute pass, so can its animated sprites here.
        let storage = source.usage() & wgpu::TextureUsages::STORAGE_BINDING;
        let sheet = try_texture(device, "Core item sheet", size, storage)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let sampler = material_sampler(
            device,
            TextureFlags {
                clamp: true,
                blur: false,
            },
        );
        let view = sheet.create_view(&Default::default());
        let groups = std::array::from_fn(|i| {
            resources.group(
                device,
                &view,
                &sampler,
                lightmap,
                None,
                i as u64 * GUI_LIGHT_STRIDE,
            )
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Copy core item sheet"),
        });
        let mut accepted = HashMap::new();
        let mut animated = Vec::new();
        let corner = |r: &Rect| [r.u0.to_bits(), r.v0.to_bits()];
        let mut animations = HashMap::<_, crate::hud::copy_sprites::Sprites>::new();
        for (i, (rect, _)) in atlas.sprite_animations.iter().enumerate() {
            animations.entry(corner(rect)).or_default().push(i);
        }
        let mut occupied = std::collections::HashSet::new();
        for (name, &to) in layout {
            let from = if name == "missingno" {
                atlas.sprites.get(crate::hud::MISSING_SPRITE)
            } else {
                atlas.sprites.get(name)
            };
            let Some(&from) = from else {
                continue;
            };
            let dst = [
                (to.u0 * size[0] as f32).round() as u32,
                (to.v0 * size[1] as f32).round() as u32,
            ];
            if (name != "missingno" && to.u0 == missing.u0 && to.v0 == missing.v0)
                || from.texels((atlas.width, atlas.height)) != to.texels((size[0], size[1]))
                || !occupied.insert(dst)
            {
                continue;
            }
            copy_sprite(&mut encoder, source, from, &sheet, dst);
            if let Some(sprites) = animations.get(&corner(&from)) {
                animated.push((sprites.clone(), from, dst));
            }
            accepted.insert(name.clone(), to);
        }
        queue.submit([encoder.finish()]);
        if pollster::block_on(oom.pop()).is_some() {
            return None;
        }
        let animated = SpriteCopies::new(device, source, &sheet, animated);
        Some((
            Self {
                groups,
                texture: sheet,
                animated,
            },
            accepted,
        ))
    }
}

impl Gui {
    pub(crate) fn prepare(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &crate::hud::HudBatch,
        size: [u32; 2],
        scale: f32,
    ) {
        if !batch.blends.iter().any(|(_, b)| {
            matches!(
                b,
                crate::hud::Blend::ItemModel(_) | crate::hud::Blend::ItemPictureNative(..)
            )
        }) {
            return;
        }
        for i in 0..2 {
            self.prepare_projection(uploads, encoder, batch, size, scale, i, false);
        }
    }

    pub(crate) fn prepare_projection(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &crate::hud::HudBatch,
        size: [u32; 2],
        scale: f32,
        light: usize,
        picture: bool,
    ) {
        let mut globals = [0; 48];
        for (at, value) in [
            (12, batch.glint_alpha),
            (28, batch.game_time),
            (32, size[0] as f32),
            (36, size[1] as f32),
        ] {
            globals[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let [near, far] = if picture {
            [1000.0, -1000.0]
        } else {
            [-1000.0, 1000.0]
        };
        let projection = Mat4::orthographic_rh(
            0.0,
            size[0] as f32 / scale,
            size[1] as f32 / scale,
            0.0,
            near,
            far,
        );
        let uniforms = Uniforms::new(
            globals,
            projection,
            Mat4::IDENTITY,
            [0.0; 4],
            [f32::MAX; 6],
            self.lights[light],
            false,
        );
        uploads.buffer(
            encoder,
            &self.variant.resources.uniform,
            light as u64 * GUI_LIGHT_STRIDE,
            // The GUI has no world frame block and fits two sets at GUI_LIGHT_STRIDE.
            &uniforms.bytes()[..OFFSETS[5] as usize],
        );
    }

    pub(crate) fn supports_pictures(&self) -> bool {
        self.picture_pipeline.is_some()
    }

    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        range: Range<u32>,
        material: crate::hud::ItemMaterial,
        coverage: bool,
    ) {
        pass.set_pipeline(self.variant.pipeline.get(coverage));
        pass.set_bind_group(0, self.group(material), &[]);
        pass.draw(range, 0..1);
    }

    pub(crate) fn draw_picture(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        range: Range<u32>,
        material: crate::hud::ItemMaterial,
    ) {
        let pipeline = self
            .picture_pipeline
            .as_ref()
            .expect("checked picture pipeline");
        pass.set_pipeline(pipeline.get(false));
        pass.set_bind_group(0, self.group(material), &[]);
        pass.draw(range, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_assets::resource_source::Resource;
    const VSH: &str = "assets/minecraft/shaders/core/item.vsh";
    const FSH: &str = "assets/minecraft/shaders/core/item.fsh";
    const INCLUDE: &str = "assets/minecraft/shaders/include/tint.glsl";

    fn indexed(entries: &[(&str, &str)]) -> std::collections::BTreeMap<String, Resource> {
        entries
            .iter()
            .map(|(path, text)| ((*path).into(), Resource::bytes(text.as_bytes().to_vec())))
            .collect()
    }

    #[test]
    fn core_model_stages_and_imports_respect_resolved_filters() {
        let vertex = "in vec3 Position;\nvoid main() { gl_Position = vec4(Position, 1.0); }";
        let stock = "out vec4 fragColor;\nvoid main() { fragColor = vec4(1.0); }";
        let pack = "#include <minecraft:tint.glsl>\nout vec4 fragColor;\nvoid main() { fragColor = tint; }";
        let include = "const vec4 tint = vec4(0.2, 0.4, 0.6, 1.0);";
        let base =
            ResourceSource::indexed(indexed(&[(VSH, vertex), (FSH, stock), (INCLUDE, include)]));
        let resolved =
            |entries: &[(&str, &str)]| ResourceSource::layered(indexed(entries), base.clone());
        assert!(ModelShaders::load(&base, &base).item.is_none());
        let complete = resolved(&[(VSH, vertex), (FSH, pack), (INCLUDE, include)]);
        assert!(ModelShaders::load(&complete, &complete).item.is_some());
        let no_vertex = resolved(&[(FSH, pack), (INCLUDE, include)]);
        assert!(ModelShaders::load(&no_vertex, &no_vertex).item.is_none());
        let no_import = resolved(&[(VSH, vertex), (FSH, pack)]);
        assert!(ModelShaders::load(&no_import, &no_import).item.is_none());
        // A pack that replaces only an include the stock stages read still runs.
        let base =
            ResourceSource::indexed(indexed(&[(VSH, vertex), (FSH, pack), (INCLUDE, include)]));
        let tint = "const vec4 tint = vec4(1.0, 0.0, 0.0, 1.0);";
        let include_only = ResourceSource::layered(
            indexed(&[(VSH, vertex), (FSH, pack), (INCLUDE, tint)]),
            base.clone(),
        );
        assert!(ModelShaders::load(&base, &base).item.is_none());
        assert!(
            ModelShaders::load(&include_only, &include_only)
                .item
                .is_some()
        );
    }

    fn writes_frag_depth(module: &naga::Module) -> bool {
        let Some(ep) = module
            .entry_points
            .iter()
            .find(|e| e.stage == naga::ShaderStage::Fragment && e.name == "main")
        else {
            return false;
        };
        let Some(res) = ep.function.result.as_ref() else {
            return false;
        };
        match &module.types[res.ty].inner {
            naga::TypeInner::Struct { members, .. } => {
                members.iter().any(|m| is_frag_depth(m.binding.as_ref()))
            }
            _ => is_frag_depth(res.binding.as_ref()),
        }
    }

    fn parse_fragment(source: &str) -> naga::Module {
        let options = naga::front::glsl::Options::from(naga::ShaderStage::Fragment);
        let module = horizon_shaders::parse_glsl(&options, source).expect("parse glsl");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validate source");
        module
    }

    #[test]
    fn strip_frag_depth_drops_depth_for_pipelines_without_depth_attachment() {
        let with_depth = parse_fragment(
            "#version 450 core\n\
             layout(location = 0) out vec4 fragColor;\n\
             void main() { fragColor = vec4(1.0); gl_FragDepth = 0.25; }\n",
        );
        assert!(writes_frag_depth(&with_depth));
        let stripped = strip_frag_depth(&with_depth, "main").expect("strip frag depth");
        assert!(!writes_frag_depth(&stripped));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&stripped)
        .expect("validate stripped");

        let without_depth = parse_fragment(
            "#version 450 core\n\
             layout(location = 0) out vec4 fragColor;\n\
             void main() { fragColor = vec4(1.0); }\n",
        );
        assert!(strip_frag_depth(&without_depth, "main").is_none());

        let depth_only = parse_fragment(
            "#version 450 core\n\
             void main() { gl_FragDepth = 0.5; }\n",
        );
        assert!(strip_frag_depth(&depth_only, "main").is_none());

        let with_extra_output = parse_fragment(
            "#version 450 core\n\
             layout(location = 0) out vec4 fragColor;\n\
             layout(location = 1) out vec4 extra;\n\
             void main() { fragColor = vec4(1.0); extra = vec4(0.5); gl_FragDepth = 0.25; }\n",
        );
        assert!(writes_frag_depth(&with_extra_output));
        let stripped_extra =
            strip_frag_depth(&with_extra_output, "main").expect("strip frag depth keeping extra");
        assert!(!writes_frag_depth(&stripped_extra));
        let ep = stripped_extra
            .entry_points
            .iter()
            .find(|e| e.stage == naga::ShaderStage::Fragment && e.name == "main")
            .expect("entry point");
        let res = ep.function.result.as_ref().expect("result");
        let naga::TypeInner::Struct { members, .. } = &stripped_extra.types[res.ty].inner else {
            panic!("expected struct return keeping both color outputs");
        };
        assert_eq!(members.len(), 2);
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&stripped_extra)
        .expect("validate stripped with extra output");
    }

    #[test]
    fn try_texture_returns_none_instead_of_panicking_on_invalid_size() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let none = wgpu::TextureUsages::empty();
        let too_large = device.limits().max_texture_dimension_2d.saturating_add(1);
        assert!(try_texture(&device, "Oversized core item sheet", [too_large, 16], none).is_none());
        assert!(try_texture(&device, "Zero core item sheet", [0, 16], none).is_none());
    }
}
