use super::*;

/// The wgpu format of a pack format (6.7), the nearest one wgpu can render to.
pub(super) fn texture_format(f: Format, features: wgpu::Features) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as T;
    let pick = |r, rg, rgba| match f.channels {
        1 => r,
        2 => rg,
        _ => rgba,
    };
    let half = pick(T::R16Float, T::Rg16Float, T::Rgba16Float);
    match (f.kind, f.bits) {
        (Kind::Unorm, 10) => T::Rgb10a2Unorm,
        (Kind::Unorm, 16)
            if features.contains(
                wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
                    | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
            ) =>
        {
            pick(T::R16Unorm, T::Rg16Unorm, T::Rgba16Unorm)
        }
        (Kind::Unorm, b) if b <= 8 => pick(T::R8Unorm, T::Rg8Unorm, T::Rgba8Unorm),
        (Kind::Float, 32) => pick(T::R32Float, T::Rg32Float, T::Rgba32Float),
        (Kind::Float, 11) if features.contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE) => {
            T::Rg11b10Ufloat
        }
        (Kind::Int, 8) => pick(T::R8Sint, T::Rg8Sint, T::Rgba8Sint),
        (Kind::Int, 16) => pick(T::R16Sint, T::Rg16Sint, T::Rgba16Sint),
        (Kind::Int, _) => pick(T::R32Sint, T::Rg32Sint, T::Rgba32Sint),
        (Kind::Uint, 8) => pick(T::R8Uint, T::Rg8Uint, T::Rgba8Uint),
        (Kind::Uint, 10) => T::Rgb10a2Uint,
        (Kind::Uint, 16) => pick(T::R16Uint, T::Rg16Uint, T::Rgba16Uint),
        (Kind::Uint, _) => pick(T::R32Uint, T::Rg32Uint, T::Rgba32Uint),
        // Snorm, 16-bit norm without the feature, RGB9_E5: half floats hold them.
        _ => half,
    }
}

/// `format` where `renders` says it can be a colour target, else the nearest float format that can:
/// the same channels at 16 bits, then `Rgba8Unorm`. On OpenGL the 32-bit and 16-bit float formats
/// render only with `GL_EXT_color_buffer_float`/`half_float`, and wgpu aborts on creating a target
/// without. Other formats pass through. Float colour buffers are only sampled (never blended), so
/// RENDER_ATTACHMENT is the only usage that decides.
pub(super) fn renderable_float(
    format: wgpu::TextureFormat,
    renders: impl Fn(wgpu::TextureFormat) -> bool,
) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as T;
    let half = match format {
        T::R32Float | T::R16Float => T::R16Float,
        T::Rg32Float | T::Rg16Float => T::Rg16Float,
        T::Rgba32Float | T::Rgba16Float => T::Rgba16Float,
        _ => return format,
    };
    if renders(format) {
        format
    } else if renders(half) {
        half
    } else {
        T::Rgba8Unorm
    }
}

/// [`texture_format`] made renderable on this adapter (see [`renderable_float`]).
pub(super) fn target_format(
    f: Format,
    features: wgpu::Features,
    adapter: &wgpu::Adapter,
) -> wgpu::TextureFormat {
    renderable_float(texture_format(f, features), |format| {
        (adapter.get_texture_format_features(format).allowed_usages)
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    })
}

/// The SNORM wgpu format of SNORM pack format `f`, where this adapter can render to it. Iris
/// stores such a buffer clamped to [-1, 1] and quantised to its bits; elsewhere the half floats of
/// [`texture_format`] stand in.
pub(super) fn snorm_format(
    f: Format,
    features: wgpu::Features,
    adapter: &wgpu::Adapter,
) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat as T;
    let format = match (f.kind, f.bits, f.channels) {
        (Kind::Snorm, 8, 1) => T::R8Snorm,
        (Kind::Snorm, 8, 2) => T::Rg8Snorm,
        (Kind::Snorm, 8, _) => T::Rgba8Snorm,
        (Kind::Snorm, 16, 1) => T::R16Snorm,
        (Kind::Snorm, 16, 2) => T::Rg16Snorm,
        (Kind::Snorm, 16, _) => T::Rgba16Snorm,
        _ => return None,
    };
    let mut needs = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    if f.bits == 16 {
        needs |= wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
    }
    let renders = (adapter.get_texture_format_features(format).allowed_usages)
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT);
    (features.contains(needs) && renders).then_some(format)
}

/// The texture behind sampler `name` in a program of the shadow buffers (`shadow_space`: buffer
/// n is shadowcolor n) or of the others, when the shadow pass runs (`shadow_pass`). `shadow` is
/// `shadowtex1` when the program also declares `watershadow` (6.3).
/// Whether a `ty` sampler can read a custom texture of `sample_type`: custom textures hold
/// colours, never depth to compare against.
pub(super) fn fits(ty: &str, sample_type: wgpu::TextureSampleType) -> bool {
    use wgpu::TextureSampleType as T;
    !ty.contains("Shadow")
        && match sample_type {
            T::Sint => ty.starts_with('i'),
            T::Uint => ty.starts_with('u'),
            _ => ty.starts_with('s'),
        }
}

/// `hz_depth_linear` for a program: 1 for each of shadowtex0, shadowtex1, `shadow` and
/// `watershadow` whose depth filters (`linear`, bit n: shadowtex n). `shadow` is shadowtex1 in a
/// program that also declares `watershadow` (6.3).
pub(super) fn depth_linear(interface: &horizon_shaders::Interface, linear: u8) -> [f32; 4] {
    let watershadow = interface.samplers.iter().any(|s| s.name == "watershadow");
    [0, 1, usize::from(watershadow), 0].map(|n| f32::from(linear >> n & 1))
}

pub(super) fn source(
    name: &str,
    shadow_space: bool,
    shadow_pass: bool,
    watershadow: bool,
) -> Source {
    let shadow_color = horizon_shaders::shadow_color(name);
    let shadow_depth = match name {
        "shadowtex0" | "watershadow" | "shadowtex0HW" => Some(0),
        "shadowtex1" | "shadowtex1HW" => Some(1),
        "shadow" => Some(usize::from(watershadow)),
        _ => None,
    };
    if shadow_pass {
        if let Some(n) = shadow_depth {
            return Source::ShadowDepth(n, name.ends_with("HW"));
        }
        if let Some(n) = shadow_color {
            return if shadow_space {
                Source::Color(n)
            } else {
                Source::ShadowColor(n)
            };
        }
    }
    if shadow_space && horizon_shaders::buffer_index(name).is_some() {
        // colortex buffers are not this pass's.
        return Source::Dummy;
    }
    match name {
        "depthtex0" | "gdepthtex" => Source::Depth,
        "depthtex1" => Source::Depth1,
        "depthtex2" => Source::Depth2,
        "noisetex" => Source::Noise,
        "texture" | "gtexture" | "tex" => Source::Atlas,
        "lightmap" => Source::Lightmap,
        "normals" => Source::Normals,
        "specular" => Source::Specular,
        horizon_shaders::WATER_MASK => Source::WaterMask,
        n => horizon_shaders::buffer_index(n).map_or(Source::Dummy, Source::Color),
    }
}

/// `size`×`size` RGB white noise (6.4), from a fixed seed so every run looks the same.
pub(super) fn noise(device: &wgpu::Device, queue: &wgpu::Queue, size: u32) -> wgpu::TextureView {
    let size = size.min(device.limits().max_texture_dimension_2d);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let texels: Vec<u8> = (0..size as usize * size as usize * 4)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if i % 4 == 3 { 255 } else { (state >> 56) as u8 }
        })
        .collect();
    texture(device, queue, "Shader pack noisetex", size, &texels)
}

pub(super) fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    side: u32,
    texels: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        tex.as_image_copy(),
        texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side * 4),
            rows_per_image: None,
        },
        size,
    );
    tex.create_view(&Default::default())
}

pub(super) fn sampler(
    device: &wgpu::Device,
    filter: wgpu::FilterMode,
    address: wgpu::AddressMode,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Shader pack"),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: filter,
        min_filter: filter,
        ..Default::default()
    })
}

/// The block atlas's sampler: nearest texels, blended between the two nearest levels, as our
/// probe packs read `gtexture` (#9307). Classic packs sample `gtexture` directly; vanilla's
/// crisp look with a linear/anisotropic sampler comes from `sampleNearest` in its terrain
/// shaders, which classic packs don't use. wgpu also requires linear min/mag/mip filters for
/// anisotropy, which would blur their magnified pixel art, so the pack atlas keeps nearest
/// texels in every Texture Filtering mode (#25565).
pub(super) fn atlas_sampler_descriptor() -> wgpu::SamplerDescriptor<'static> {
    wgpu::SamplerDescriptor {
        label: Some("Shader pack atlas"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: 1,
        ..Default::default()
    }
}

/// Builds both even (hardware bilinear) and odd (exact weighted box) downsampling pipelines
/// for `format`, sharing one bind group layout and `pack_post.wgsl` shader module.
pub(super) fn down_pipelines(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> DownPipelines {
    let float = wgpu::TextureSampleType::Float { filterable: true };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fs_down"),
        entries: &[
            texture_entry(0, float),
            entry(
                2,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fs_down"),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let make = |entry_point: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry_point),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                targets: &[target(format)],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    DownPipelines {
        even: make("fs_down_even"),
        odd: make("fs_down"),
        layout,
    }
}

/// Bitmask of `colortex` buffers in `samplers` whose texture binding appears in `mip_bindings`.
/// Callers only invoke this for non-shadow passes (shadow-space passes never bind colortex mip
/// chains).
pub(super) fn color_mip_reads(
    samplers: &[Binding],
    mip_bindings: &std::collections::BTreeSet<(u32, u32)>,
) -> u16 {
    samplers.iter().fold(0u16, |mask, s| match s.source {
        Source::Color(b) if mip_bindings.contains(&(0, s.binding)) => mask | (1u16 << b),
        _ => mask,
    })
}

/// Whether `PackPost::sizes_differ` can skip `pass` at some render size.
pub(super) fn pass_can_skip_for_size(
    pass: &Pass,
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
) -> bool {
    if pass.group.shadow() || pass.group == Group::Final {
        return false;
    }
    let mut it = pass.writes.iter().map(|&(_, b)| sizes[b]);
    let Some(first) = it.next() else {
        return false;
    };
    it.any(|s| s != first)
}

/// Which of the uncleared, double-buffered targets need their frame-start copy (#30480).
///
/// `preserve` excludes in-place/compute accesses, images, pre-flips and flips without a write.
/// For the rest, require *every* write to replace the entire alternate and flip to it. Then
/// the first write replaces B before any read of A. A stays inaccessible until another full
/// write replaces A and flips back to it, even if that write never comes. This holds anew on
/// every frame. A read in the very first writer (including mip generation) still sees old A.
pub(super) fn history_copies(
    passes: &[Pass],
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
    history: u16,
    mut preserve: u16,
) -> u16 {
    let mut replaced = 0;
    for pass in passes {
        if history & !preserve == 0 {
            break;
        }
        preserve |= (pass.reads | pass.mipmaps) & !replaced;
        if pass.written & history & !preserve == 0 {
            continue;
        }
        // Setup runs once, geometry can be culled and mixed-size draws can disappear on resize.
        if !matches!(
            pass.group,
            Group::Begin | Group::Prepare | Group::Deferred | Group::Composite
        ) || pass.geometry != 0
            || pass_can_skip_for_size(pass, sizes)
        {
            preserve |= pass.written;
            continue;
        }
        for &(location, b) in &pass.writes {
            let bit = 1 << b;
            // Use the effective flip, including forced flips carried from dropped passes,
            // and the same vertex, fragment, blend, write-mask and viewport proof as LoadOp.
            if pass.flip & bit != 0 && pass.can_overwrite(location) {
                replaced |= bit;
            } else {
                preserve |= bit;
            }
        }
    }
    history & (preserve | !replaced)
}

/// Clears `pass.mipmaps` bits that no reachable pass can observe beyond mip level 0 before an
/// unconditional write clears `mips_valid` or the frame ends (`self.mips_valid = 0`).
///
/// Buffers subject to any flip without a write (`unwritten_flips`: `deferred_pre`, `composite_pre`,
/// or `pass.flip & !pass.written`, including flips carried from dropped passes) can switch `main`
/// back to an earlier physical side while `mips_valid` stays set; whenever any pass reads such a
/// buffer beyond level 0, all of its mipmap requests are retained conservatively.
pub(super) fn prune_dead_mipmaps(
    passes: &mut [Pass],
    opaque_mip_reads: u16,
    translucent_mip_reads: u16,
    unwritten_flips: u16,
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
) {
    struct PassInfo {
        group: Group,
        is_render: bool,
        can_skip_size: bool,
        written: u16,
        self_mip_reads: u16,
        compute_mip_reads: u16,
    }
    let info: Vec<PassInfo> = passes
        .iter()
        .map(|p| PassInfo {
            group: p.group,
            is_render: matches!(p.pipeline, Pipeline::Render(_)),
            can_skip_size: pass_can_skip_for_size(p, sizes),
            written: p.written,
            self_mip_reads: p.mip_reads,
            compute_mip_reads: p.compute.iter().fold(0u16, |m, c| m | c.mip_reads),
        })
        .collect();
    let any_mip_read = info
        .iter()
        .fold(opaque_mip_reads | translucent_mip_reads, |m, p| {
            m | p.self_mip_reads | p.compute_mip_reads
        });

    for (i, pass) in passes.iter_mut().enumerate() {
        if pass.mipmaps == 0 {
            continue;
        }
        if !info[i].is_render {
            // Compute-only passes return before `self.mipmap` runs in `PackPost::run`.
            pass.mipmaps = 0;
            continue;
        }
        let mut live_mask = 0u16;
        for b in 0..BUFFERS {
            let bit = 1u16 << b;
            if pass.mipmaps & bit == 0 {
                continue;
            }
            if any_mip_read & bit == 0 {
                continue;
            }
            if unwritten_flips & bit != 0 {
                live_mask |= bit;
                continue;
            }
            // `pass.compute` ran before `pass`'s mipmaps, so start with `pass`'s own draw.
            if info[i].self_mip_reads & bit != 0 {
                live_mask |= bit;
                continue;
            }
            // Whenever `pass` actually executes `self.mipmap`, there is no early return before
            // `self.mips_valid &= !pass.written` right after its draw, so writing `b` here clears
            // bit `b` before any subsequent pass or gbuffer phase can observe it.
            if info[i].written & bit != 0 {
                continue;
            }
            let mut checked_opaque =
                !matches!(info[i].group, Group::Setup | Group::Begin | Group::Prepare);
            let mut checked_translucent = !matches!(
                info[i].group,
                Group::Setup | Group::Begin | Group::Prepare | Group::Deferred
            );
            let mut live = false;
            let mut killed = false;
            for next in &info[i + 1..] {
                if !checked_opaque
                    && !matches!(next.group, Group::Setup | Group::Begin | Group::Prepare)
                {
                    checked_opaque = true;
                    if opaque_mip_reads & bit != 0 {
                        live = true;
                        break;
                    }
                }
                if !checked_translucent && matches!(next.group, Group::Composite | Group::Final) {
                    checked_translucent = true;
                    if translucent_mip_reads & bit != 0 {
                        live = true;
                        break;
                    }
                }
                if (next.compute_mip_reads | next.self_mip_reads) & bit != 0 {
                    live = true;
                    break;
                }
                if next.group != Group::Setup
                    && next.is_render
                    && !next.can_skip_size
                    && next.written & bit != 0
                {
                    killed = true;
                    break;
                }
            }
            if !live && !killed {
                if !checked_opaque && opaque_mip_reads & bit != 0 {
                    live = true;
                }
                if !checked_translucent && translucent_mip_reads & bit != 0 {
                    live = true;
                }
            }
            if live {
                live_mask |= bit;
            }
        }
        pass.mipmaps = live_mask;
    }
}

/// A full-screen helper pipeline of ours (`pack_post.wgsl`).
pub(super) fn helper(
    device: &wgpu::Device,
    vertex: &str,
    entry: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
    targets: &[Option<wgpu::ColorTargetState>],
    depth: Option<wgpu::DepthStencilState>,
) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Shader pack helpers"),
        source: wgpu::ShaderSource::Wgsl(include_str!("../pack_post.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(entry),
        entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    });
    (pipeline, layout)
}

pub(super) fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT | wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

pub(super) fn texture_entry(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
) -> wgpu::BindGroupLayoutEntry {
    texture_entry_of(binding, sample_type, wgpu::TextureViewDimension::D2)
}

pub(super) fn texture_entry_of(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    entry(
        binding,
        wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
    )
}

/// `blend.<program>`'s factors as wgpu's, adding both terms.
pub(super) fn blend_state(b: horizon_shaders::Blend) -> wgpu::BlendState {
    use horizon_shaders::Factor as F;
    use wgpu::BlendFactor as W;
    let f = |f| match f {
        F::Zero => W::Zero,
        F::One => W::One,
        F::SrcColor => W::Src,
        F::OneMinusSrcColor => W::OneMinusSrc,
        F::DstColor => W::Dst,
        F::OneMinusDstColor => W::OneMinusDst,
        F::SrcAlpha => W::SrcAlpha,
        F::OneMinusSrcAlpha => W::OneMinusSrcAlpha,
        F::DstAlpha => W::DstAlpha,
        F::OneMinusDstAlpha => W::OneMinusDstAlpha,
        F::SrcAlphaSaturate => W::SrcAlphaSaturated,
    };
    let component = |src, dst| wgpu::BlendComponent {
        src_factor: f(src),
        dst_factor: f(dst),
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState {
        color: component(b[0], b[1]),
        alpha: component(b[2], b[3]),
    }
}

/// A buffer whose texels are floats (normalized or not), not integers.
pub(super) fn holds_floats(format: wgpu::TextureFormat) -> bool {
    matches!(
        format.sample_type(None, None),
        Some(wgpu::TextureSampleType::Float { .. })
    )
}

pub(super) fn target(format: wgpu::TextureFormat) -> Option<wgpu::ColorTargetState> {
    Some(wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })
}

/// Color-attachment cost includes component alignment, not only the copied texel size.
pub(super) fn attachment_bytes(bytes: u32, format: wgpu::TextureFormat) -> u32 {
    let alignment = format
        .target_component_alignment()
        .expect("color attachment");
    bytes.next_multiple_of(alignment) + format.target_pixel_byte_cost().expect("color attachment")
}

/// The viewport of `scale.<program>` (scale, offset x, offset y) on buffers of `size`, in whole
/// pixels, at least one and inside them. Buffer rows are GL's, so the offsets count from GL's
/// bottom-left corner as they are.
pub(super) fn viewport(size: [u32; 2], [scale, x, y]: [f32; 3]) -> [f32; 4] {
    let [w, h] = size.map(|n| n as f32);
    let (x, y) = ((x * w).floor().min(w - 1.0), (y * h).floor().min(h - 1.0));
    [
        x,
        y,
        (scale * w).floor().clamp(1.0, w - x),
        (scale * h).floor().clamp(1.0, h - y),
    ]
}

pub(super) fn attach(
    view: &wgpu::TextureView,
    ops: wgpu::Operations<wgpu::Color>,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops,
    })
}
