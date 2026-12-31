use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// One background build owns one counter, even while an older build winds down.
#[derive(Default)]
pub(in crate::gfx) struct CompileProgress {
    total: AtomicUsize,
    done: AtomicUsize,
}

impl CompileProgress {
    pub(in crate::gfx) fn counts(&self) -> Option<(usize, usize)> {
        let total = self.total.load(Ordering::Relaxed);
        (total != 0).then(|| (self.done.load(Ordering::Relaxed), total))
    }

    fn run<T: Sync>(
        &self,
        jobs: &[T],
        threads: usize,
        cancel: &AtomicBool,
        create: impl Fn(&T) + Sync,
    ) {
        self.total.store(jobs.len(), Ordering::Relaxed);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while !cancel.load(Ordering::Relaxed)
                        && let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        create(job);
                        self.done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
    }
}

#[test]
fn shader_progress_counts_finished_pipelines_only() {
    let progress = CompileProgress::default();
    let cancel = AtomicBool::new(false);
    assert_eq!(progress.counts(), None);
    let jobs = ["sky", "terrain", "water", "clouds"];
    progress.run(&jobs, 1, &cancel, |job| match *job {
        "sky" => assert_eq!(progress.counts(), Some((0, 4))),
        "terrain" => {
            assert_eq!(progress.counts(), Some((1, 4)));
            cancel.store(true, Ordering::Relaxed);
        }
        _ => panic!("started {job} after cancellation"),
    });
    assert_eq!(progress.counts(), Some((2, 4)));

    let replacement = CompileProgress::default();
    let live = AtomicBool::new(false);
    replacement.run(&[()], 1, &live, |()| {
        assert_eq!(replacement.counts(), Some((0, 1)));
    });
    assert_eq!(replacement.counts(), Some((1, 1)));
}

/// What a pack brings besides its programs: custom textures, images and storage buffers.
pub(super) struct Resources<'a> {
    pub(super) textures: &'a [pack_textures::PackTexture],
    pub(super) images: &'a [pack_images::PackImage],
    /// The images this device can't make.
    pub(super) left_out: &'a [horizon_shaders::CustomImage],
    pub(super) buffers: &'a pack_images::Buffers,
    /// Set 5 of a program with a geometry stage: the draw's indices.
    pub(super) indices: Option<&'a wgpu::BindGroupLayout>,
    pub(super) gpu: Gpu,
    /// The buffers whose format can be bound as an image.
    pub(super) storable: u16,
    /// Shadow buffers whose actual format supports storage binding on this device.
    pub(super) shadow_storable: u16,
    /// Available `shadowcolor` buffers (`0b11` normally, `0b1111_1111` with `HIGHER_SHADOWCOLOR`).
    pub(super) shadow_colors: u16,
    /// Buffer formats this adapter can't blend though every device may (`Rgba8Snorm` on
    /// llvmpipe): their outputs draw unblended rather than fail the program.
    pub(super) unblendable: Vec<wgpu::TextureFormat>,
    /// The buffers of a three-channel format (`rgb`): they have no alpha to write, and read 1.
    pub(super) rgb: u16,
    /// The bits per channel a buffer of a small packed format keeps ([`packed::bits`]).
    pub(super) packed: [Option<[u8; 4]>; BUFFERS],
    /// The stage (`texture.<stage>`) of the programs built so far, and the buffers one of them
    /// flipped: a `texture.<stage>.colortexN` no longer stands in for buffer N in the stage's
    /// later programs, which read what was written, as in Iris. `final` continues
    /// `composite`'s. (Super Duper Vanilla's `texture.composite.colortex0` is its clouds, read
    /// before `composite4` writes bloom there; Bliss's `colortex6` is blue noise until
    /// `composite5` writes it.)
    pub(super) released: std::cell::Cell<(&'static str, u16)>,
    /// The formats and dimensions of the images no `image.*` gives, for their stand-ins.
    pub(super) stand_ins:
        &'a std::cell::RefCell<Vec<(wgpu::TextureFormat, wgpu::TextureViewDimension)>>,
    /// Bit n: shadowtex n read through a plain sampler filters linearly (`shadowtexNNearest`
    /// unset): the translator's helpers blend a gather of it (`hz_depth_linear`).
    pub(super) shadow_linear: u8,
    /// While the pack is laid out for `compile`: the pipelines its programs need. `None`
    /// compiles each as its program is built.
    pub(super) jobs: Option<std::cell::RefCell<Vec<Job>>>,
    /// Mod-declared auxiliary depth sampler names mapped to their aux depth target index.
    pub(super) mod_depth_samplers: &'a [(String, usize)],
    /// Mod-declared per-frame uniform store for resolving uniform slots during pass construction.
    pub(super) mod_uniforms: &'a mod_bindings::ModUniformStore,
}

impl Resources<'_> {
    /// The slot of the render pipeline `job` makes: filled now, or by `compile` when the pack
    /// is laid out.
    pub(super) fn render_pipeline(
        &self,
        device: &wgpu::Device,
        job: RenderJob,
    ) -> Slot<wgpu::RenderPipeline> {
        let slot = Slot::default();
        let job = Job::Render(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => job.create(device),
        }
        slot
    }
    /// As `render_pipeline`, for an optional optimization pipeline whose refusal leaves the
    /// slot empty rather than failing the program or pack.
    pub(super) fn optional_render_pipeline(
        &self,
        device: &wgpu::Device,
        job: RenderJob,
    ) -> Slot<wgpu::RenderPipeline> {
        let slot = Slot::default();
        let job = Job::OptionalRender(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => {
                if let Err(e) = job.create_checked(device) {
                    log::debug!(
                        "shader pack: optional pipeline {} skipped ({e})",
                        job.label()
                    );
                }
            }
        }
        slot
    }
    /// As `render_pipeline`, for a compute pipeline.
    pub(super) fn compute_pipeline(
        &self,
        device: &wgpu::Device,
        job: ComputeJob,
    ) -> Slot<wgpu::ComputePipeline> {
        let slot = Slot::default();
        let job = Job::Compute(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => job.create(device),
        }
        slot
    }
}

/// Fixed-state overrides or additional pipelines [`build_pass`] makes for this draw.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtraPipeline {
    None,
    /// Each registration supplies its own state even if two slots link the same GLSL.
    Mod {
        through_walls: bool,
        bias: Option<wgpu::DepthBiasState>,
    },
    /// `Pass::water_mask`.
    WaterMask,
    /// `Pass::no_depth_write`.
    NoDepthWrite,
    /// `Pass::no_depth_write`, blending as `RenderPipelines.BANNER_PATTERN` does where the
    /// program has no `blend.*` of its own (`PostProgram::vanilla_translucent_parts`).
    TranslucentPart,
    /// Optional `Pass::depth_prepass` pair for opaque terrain programs on Apple tiled GPUs.
    TerrainDepthPrepass,
}

/// What a render pipeline of a pack's program is made of, kept to make it later.
#[derive(Clone)]
pub(super) struct RenderJob {
    pub(super) label: String,
    pub(super) layout: wgpu::PipelineLayout,
    pub(super) vs: wgpu::ShaderModule,
    pub(super) fs: wgpu::ShaderModule,
    /// The vertex buffers: stride, step mode and attributes.
    pub(super) buffers: Vec<Option<(u64, wgpu::VertexStepMode, Vec<wgpu::VertexAttribute>)>>,
    pub(super) primitive: wgpu::PrimitiveState,
    pub(super) depth_stencil: Option<wgpu::DepthStencilState>,
    pub(super) targets: Vec<Option<wgpu::ColorTargetState>>,
}

/// What a compute pipeline of a pack's program is made of.
pub(super) struct ComputeJob {
    pub(super) label: String,
    pub(super) layout: wgpu::PipelineLayout,
    pub(super) module: wgpu::ShaderModule,
}

/// A pipeline to make, and the slot it goes in.
pub(super) enum Job {
    Render(Slot<wgpu::RenderPipeline>, RenderJob),
    OptionalRender(Slot<wgpu::RenderPipeline>, RenderJob),
    Compute(Slot<wgpu::ComputePipeline>, ComputeJob),
}

/// A compiled pipeline paired with its slot, stored only after `checked` succeeds.
pub(super) enum BuiltPipeline {
    Render(Slot<wgpu::RenderPipeline>, wgpu::RenderPipeline),
    Compute(Slot<wgpu::ComputePipeline>, wgpu::ComputePipeline),
}

impl BuiltPipeline {
    pub(super) fn store(self) {
        match self {
            BuiltPipeline::Render(slot, pipeline) => {
                let _ = slot.set(pipeline);
            }
            BuiltPipeline::Compute(slot, pipeline) => {
                let _ = slot.set(pipeline);
            }
        }
    }
}

impl Job {
    /// Makes the pipeline (the driver compiles its shaders here) into its slot.
    pub(super) fn create(&self, device: &wgpu::Device) {
        self.build(device).store();
    }
    /// Makes the pipeline under error scopes and fills its slot only on success.
    pub(super) fn create_checked(&self, device: &wgpu::Device) -> Result<(), String> {
        let memory = self
            .is_optional()
            .then(|| device.push_error_scope(wgpu::ErrorFilter::OutOfMemory));
        let built = checked(device, || self.build(device));
        match memory.and_then(|s| pollster::block_on(s.pop())) {
            Some(e) => Err(format!("out of memory: {e}")),
            None => built.map(BuiltPipeline::store),
        }
    }
    pub(super) fn build(&self, device: &wgpu::Device) -> BuiltPipeline {
        match self {
            Job::Render(slot, j) | Job::OptionalRender(slot, j) => {
                let buffers: Vec<Option<wgpu::VertexBufferLayout>> = j
                    .buffers
                    .iter()
                    .map(|b| {
                        b.as_ref()
                            .map(|(stride, step, attributes)| wgpu::VertexBufferLayout {
                                array_stride: *stride,
                                step_mode: *step,
                                attributes,
                            })
                    })
                    .collect();
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&j.label),
                    layout: Some(&j.layout),
                    vertex: wgpu::VertexState {
                        module: &j.vs,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        buffers: &buffers,
                    },
                    primitive: j.primitive,
                    depth_stencil: j.depth_stencil.clone(),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &j.fs,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        targets: &j.targets,
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                BuiltPipeline::Render(slot.clone(), pipeline)
            }
            Job::Compute(slot, j) => {
                let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(&j.label),
                    layout: Some(&j.layout),
                    module: &j.module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                });
                BuiltPipeline::Compute(slot.clone(), pipeline)
            }
        }
    }
    pub(super) fn label(&self) -> &str {
        match self {
            Job::Render(_, j) | Job::OptionalRender(_, j) => &j.label,
            Job::Compute(_, j) => &j.label,
        }
    }
    pub(super) fn is_optional(&self) -> bool {
        matches!(self, Job::OptionalRender(..))
    }
}

/// Makes the pipelines of `jobs` on as many threads as the machine has cores (up to 8): the
/// driver compiles a big pack's programs for tens of seconds one at a time, on one core. The
/// first one wgpu or the driver refuses, with why; `None` when all are made.
///
/// A refusal doesn't stop the others: every job is made, so that the serial rebuild `new` then
/// runs finds the driver's shader cache warm instead of compiling the rest cold, one at a time.
/// `cancel` set stops handing out jobs: the caller then drops the pack (`PackPost::new`).
pub(super) fn compile(
    device: &wgpu::Device,
    jobs: &[Job],
    cancel: &AtomicBool,
    progress: &CompileProgress,
) -> Option<(String, String)> {
    let threads = horizon_threads::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8)
        .min(jobs.len().max(1));
    let refused = std::sync::Mutex::new(None);
    progress.run(jobs, threads, cancel, |job| {
        if let Err(e) = job.create_checked(device) {
            if job.is_optional() {
                log::debug!(
                    "shader pack: optional pipeline {} skipped ({e})",
                    job.label()
                );
            } else {
                let mut refused = refused.lock().unwrap_or_else(|e| e.into_inner());
                refused.get_or_insert((job.label().to_owned(), e));
            }
        }
    });
    refused.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Vertex buffer layouts owned, for a `RenderJob`.
pub(super) fn owned_buffers(
    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
) -> Vec<Option<(u64, wgpu::VertexStepMode, Vec<wgpu::VertexAttribute>)>> {
    buffers
        .iter()
        .map(|b| {
            b.as_ref()
                .map(|b| (b.array_stride, b.step_mode, b.attributes.to_vec()))
        })
        .collect()
}

/// A program's bind group layout (its uniform block, samplers and images) and how each sampler
/// and image binds. `None` (with a note) for an image the game can't give it.
pub(super) fn bindings(
    features: wgpu::Features,
    interface: &horizon_shaders::Interface,
    name: &str,
    group: Group,
    buffers: &[u32],
    geometry: Option<&Geometry<'_>>,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    notes: &mut Vec<String>,
    pack: &Resources<'_>,
) -> Option<(
    Vec<wgpu::BindGroupLayoutEntry>,
    Vec<Binding>,
    HashMap<u32, u32>,
    u16,
    u16,
    Vec<(u32, Image)>,
)> {
    let textures = pack.textures;
    if let Some(b) = interface.buffers.iter().find(|&&b| !pack.buffers.has(b)) {
        notes.push(format!("{name}: buffer {b} has no `bufferObject.{b}`"));
        return None;
    }
    let mut entries = vec![entry(
        0,
        wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )];
    let mut samplers = Vec::new();
    let (mut kinds, mut slots) = (HashMap::new(), HashMap::new());
    let mut reads = 0u16;
    let mut shadow_reads = 0u16;
    let watershadow = interface.samplers.iter().any(|s| s.name == "watershadow");
    // Opaque gbuffers draws cannot sample their own attachments. Translucent draws can
    // read colortex4 and above from the preceding deferred stage; those reads use a copy
    // taken before the draw, so the sampled texture is never also an attachment. For shadow
    // geometry, derive the attached mask from actual fragment outputs mapped through `buffers`
    // so depth-only shadow passes (whose default `buffers` is `[0, 1]` with zero colour outputs)
    // can sample `shadowcolor` written by an earlier shadow pass instead of reading a blank stand-in.
    let in_place = match geometry {
        Some(_) if group.shadow() => interface
            .outputs
            .iter()
            .filter_map(|&location| buffers.get(location as usize))
            .fold(0u16, |m, &b| m | 1 << b),
        Some(_) => buffers.iter().fold(0u16, |m, &b| m | 1 << b),
        None => 0,
    };
    for s in &interface.samplers {
        let float = wgpu::TextureSampleType::Float { filterable: true };
        // A stand-in of the sampler's own dimension.
        let stand_in = if s.ty.contains("1D") {
            wgpu::TextureViewDimension::D1
        } else if s.ty.contains("3D") {
            wgpu::TextureViewDimension::D3
        } else {
            wgpu::TextureViewDimension::D2
        };
        if let Some(def) = pack
            .left_out
            .iter()
            .find(|d| d.sampler.as_deref() == Some(s.name.as_str()))
        {
            notes.push(format!(
                "{name}: samples image `{}`, which is left out",
                def.name
            ));
            return None;
        }
        let released = pack.released.get();
        let custom = pack_textures::find(textures, group, &s.ty, &s.name).filter(|&i| {
            let t = &textures[i];
            // A PNG under `texture.<stage>.<name>` whose name is no sampler of the game's
            // isn't bound: the sampler reads as if it had no texture. Iris 1.11.7 with a probe
            // pack of ours (#9064) bound it over `gaux2` and `noisetex` but not over names of its
            // own, where a raw texture was bound; this rule is a fit to those cases.
            let unbound = t.png
                && t.stage != horizon_shaders::EVERY_STAGE
                && source(&s.name, false, true, false) == Source::Dummy;
            !unbound
                && (t.stage != pack_textures::stage(group)
                    || released.0 != t.stage
                    || horizon_shaders::buffer_index(&t.name)
                        .is_none_or(|b| released.1 & 1 << b == 0))
        });
        let image = pack
            .images
            .iter()
            .position(|i| i.def.sampler.as_deref() == Some(s.name.as_str()));
        let (src, sample_type, dimension) = match custom {
            _ if let Some(k) = image => {
                let i = &pack.images[k];
                (Source::Image(k), i.sample_type(features), i.dimension)
            }
            Some(i) if !fits(&s.ty, textures[i].sample_type) => {
                notes.push(format!(
                    "{name}: `{} {}` can't read texture.{}.{}",
                    s.ty, s.name, textures[i].stage, textures[i].name
                ));
                (Source::Dummy, float, stand_in)
            }
            Some(i) => {
                let t = &textures[i];
                let src = match t.image {
                    pack_textures::Image::Lightmap => Source::Lightmap,
                    pack_textures::Image::Atlas => Source::Atlas,
                    pack_textures::Image::AtlasNormals => Source::Normals,
                    pack_textures::Image::AtlasSpecular => Source::Specular,
                    pack_textures::Image::View(_) => Source::Custom {
                        index: i,
                        blur: t.blur,
                        clamp: t.clamp,
                    },
                };
                (src, t.sample_type, t.dimension)
            }
            None => {
                let mut src = pack
                    .mod_depth_samplers
                    .iter()
                    .find(|(name, _)| *name == s.name)
                    .map(|&(_, idx)| Source::ModDepth(idx))
                    .unwrap_or_else(|| {
                        source(&s.name, group.shadow(), shadow.is_some(), watershadow)
                    });
                // A sampler the game gives no texture reads texture unit 0, as do the atlas's
                // names: the atlas in gbuffers programs, `colortex0` in deferred, composite and
                // final (OptiFine's shaders.txt). Iris 1.11.7 read the atlas through a name of
                // ours in gbuffers_terrain, and the scene in `colortex0` through such a name and
                // through `gtexture`, `tex` and `texture` in those three, with or without
                // `colortex0` declared (probe packs of ours, #9307). Translucent programs and
                // the other groups weren't measured and keep the stand-in.
                let unit_0 = match group {
                    Group::Gbuffers => Some(Source::Atlas),
                    Group::Deferred | Group::Composite | Group::Final => Some(Source::Color(0)),
                    _ => None,
                };
                // A name of the game's that has no texture here (a shadow sampler with no
                // shadow pass) stays blank; so does a sampler that isn't 2D, and one under a
                // `texture.<stage>.<name>` left unbound (#9064's probe read a 16-texel-wide
                // texture there in final, undiagnosed).
                let unknown = src == Source::Dummy
                    && source(&s.name, false, true, false) == Source::Dummy
                    && s.ty == "sampler2D"
                    && !textures.iter().any(|t| t.name == s.name);
                // colortex0 to colortex3 (gcolor, gdepth, gnormal, composite) are no gbuffers
                // samplers in shaders.txt's table: Iris 1.11.7 read the atlas through each of
                // colortex0-3 and gnormal in gbuffers_terrain (our probe, #9307).
                let not_gbuffers =
                    group == Group::Gbuffers && matches!(src, Source::Color(n) if n < 4);
                if let Some(unit_0) = unit_0
                    && (src == Source::Atlas || unknown || not_gbuffers)
                {
                    src = unit_0;
                }
                let unavailable_shadow = match src {
                    Source::Color(n) if group.shadow() => pack.shadow_colors & 1 << n == 0,
                    Source::ShadowColor(n) => pack.shadow_colors & 1 << n == 0,
                    _ => false,
                };
                if unavailable_shadow {
                    if matches!(s.ty.as_str(), "isampler2D" | "usampler2D") {
                        notes.push(format!(
                            "{}: `{} {}` needs HIGHER_SHADOWCOLOR; skipped",
                            name, s.ty, s.name
                        ));
                        return None;
                    }
                    src = Source::Dummy;
                }
                let blank = match src {
                    // The shadow pass writes the shadow map.
                    Source::ShadowDepth(..) => group == Group::Shadow,
                    Source::Atlas => geometry.is_none(),
                    Source::Depth => geometry.is_some(),
                    // Translucent terrain reads the copy; opaque terrain would read itself.
                    Source::Depth1 | Source::Depth2 => group == Group::Gbuffers,
                    Source::Color(n) => {
                        (group != Group::Translucent || n < 4) && in_place & 1 << n != 0
                    }
                    _ => false,
                };
                let mut sample_type = match src {
                    Source::Color(n) => formats[n]
                        .sample_type(None, Some(features))
                        .unwrap_or(float),
                    Source::ShadowColor(n) => shadow
                        .and_then(|f| f[n].sample_type(None, Some(features)))
                        .unwrap_or(float),
                    Source::Depth
                    | Source::Depth1
                    | Source::Depth2
                    | Source::ShadowDepth(..)
                    | Source::WaterMask
                    | Source::ModDepth(_) => wgpu::TextureSampleType::Float { filterable: false },
                    // Unfilterable on WebGPU-level devices; the lightmap is sampled at texel centres.
                    Source::Lightmap => float,
                    _ => float,
                };
                let int = !matches!(sample_type, wgpu::TextureSampleType::Float { .. });
                if s.ty == "sampler2DShadow" {
                    src = match src {
                        Source::ShadowDepth(n, _) => Source::ShadowDepth(n, true),
                        _ => Source::Shadow,
                    };
                    sample_type = wgpu::TextureSampleType::Depth;
                }
                let wanted = match s.ty.as_str() {
                    "sampler2DShadow" => true,
                    "sampler2D" => !int,
                    "isampler2D" => sample_type == wgpu::TextureSampleType::Sint,
                    "usampler2D" => sample_type == wgpu::TextureSampleType::Uint,
                    _ => false,
                };
                if !wanted {
                    notes.push(format!(
                        "{}: `{} {}` is not provided yet",
                        name, s.ty, s.name
                    ));
                    (src, sample_type) = (Source::Dummy, float);
                }
                if blank && sample_type == wgpu::TextureSampleType::Depth {
                    src = Source::Shadow;
                } else if blank {
                    // The blank texture is float: an integer sampler then fails the pipeline (a note).
                    src = Source::Dummy;
                    if int {
                        sample_type = float;
                    }
                }
                let dimension = match src {
                    Source::Dummy => stand_in,
                    _ => wgpu::TextureViewDimension::D2,
                };
                (src, sample_type, dimension)
            }
        };
        let filtering = sample_type == float;
        match src {
            Source::Color(n) => reads |= 1 << n,
            Source::ShadowColor(n) => shadow_reads |= 1 << n,
            _ => {}
        }
        entries.push(texture_entry_of(s.binding, sample_type, dimension));
        let kind = SamplerKind::of(src, filtering);
        let sampler = *kinds.entry(kind).or_insert_with(|| {
            entries.push(entry(
                s.binding + 1,
                wgpu::BindingType::Sampler(kind.binding_type()),
            ));
            s.binding + 1
        });
        slots.insert(s.binding + 1, sampler);
        samplers.push(Binding {
            source: src,
            binding: s.binding,
            filtering,
            sampler,
            dimension,
            atlas_map: custom.is_some() && matches!(src, Source::Normals | Source::Specular),
        });
    }
    let mut images = Vec::new();
    for i in &interface.images {
        let buffer = i
            .name
            .strip_prefix("colorimg")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n < BUFFERS && !group.shadow());
        let shadow_buffer = shadow_image(i.before.as_deref().unwrap_or(&i.name));
        let own = pack.images.iter().position(|c| c.def.name == i.name);
        let Some(format) = image_format(&i.format) else {
            notes.push(format!("{name}: `{}` has format {}", i.name, i.format));
            return None;
        };
        let dimension = if i.ty.ends_with("1D") {
            wgpu::TextureViewDimension::D1
        } else if i.ty.ends_with("3D") {
            wgpu::TextureViewDimension::D3
        } else {
            wgpu::TextureViewDimension::D2
        };
        // An image no `image.*` gives reads zero, also after the program stored into it
        // (Iris 1.11.7, observed with a probe pack).
        let stand_in = |of: &str, notes: &mut Vec<String>| {
            notes.push(format!(
                "{name}: image `{of}` has no `image.{of}`; it reads zero"
            ));
            let mut stand_ins = pack.stand_ins.borrow_mut();
            if !stand_ins.contains(&(format, dimension)) {
                stand_ins.push((format, dimension));
            }
            (Image::StandIn(format, dimension), format)
        };
        let (target, actual) = if let Some(b) = shadow_buffer {
            let Some(formats) = shadow else {
                notes.push(format!(
                    "{name}: `{}` needs enabled shadow buffers; skipped",
                    i.name
                ));
                return None;
            };
            if dimension != wgpu::TextureViewDimension::D2 || pack.shadow_storable & 1 << b == 0 {
                notes.push(format!(
                    "{name}: `{}` can't be a shadow image on this GPU; skipped",
                    i.name
                ));
                return None;
            }
            (
                if i.before.is_some() {
                    Image::ShadowBefore(b)
                } else {
                    Image::Shadow(b)
                },
                formats[b],
            )
        } else {
            match (buffer, own) {
                (_, Some(k)) => (Image::Custom(k), pack.images[k].format),
                (Some(b), None) => (Image::Color(b), formats[b]),
                (None, None) if i.before.is_some() => {
                    // Bound as the image it copies.
                    let of = i.before.as_deref().unwrap_or_default();
                    let buffer = of
                        .strip_prefix("colorimg")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|&n| n < BUFFERS && !group.shadow());
                    match (buffer, pack.images.iter().position(|c| c.def.name == of)) {
                        (_, Some(k)) => (Image::CustomBefore(k), pack.images[k].format),
                        (Some(b), None) => (Image::ColorBefore(b), formats[b]),
                        (None, None) => stand_in(of, notes),
                    }
                }
                (None, None) => stand_in(&i.name, notes),
            }
        };
        // The texture's format wins over a qualifier `binds_as` takes for it; the module's image
        // then declares it too (`storage_formats_of`).
        if !binds_as(format, actual) {
            notes.push(format!(
                "{name}: `{}` is {} but its texture is {actual:?}",
                i.name, i.format
            ));
            return None;
        }
        let format = actual;
        let access = match i.access.as_str() {
            "writeonly" => wgpu::StorageTextureAccess::WriteOnly,
            "readonly" => wgpu::StorageTextureAccess::ReadOnly,
            "atomic" => wgpu::StorageTextureAccess::Atomic,
            _ => wgpu::StorageTextureAccess::ReadWrite,
        };
        if let Image::Color(b) | Image::ColorBefore(b) = target
            && pack.storable & 1 << b == 0
        {
            notes.push(format!(
                "{name}: `{}` can't be an image on this GPU; skipped",
                i.name
            ));
            return None;
        }
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: i.binding,
            visibility: pack.gpu.storage_stages(),
            ty: wgpu::BindingType::StorageTexture {
                access,
                format,
                view_dimension: dimension,
            },
            count: None,
        });
        images.push((i.binding, target));
    }
    Some((entries, samplers, slots, reads, shadow_reads, images))
}

/// The value slot of the pack's custom uniform `name` for a program declaring it as GLSL type
/// `ty`: after the frame's uniforms, in the order of `custom` (each with the type
/// `shaders.properties` gives it). A `float`, `int`, `vec2`, `vec3` or `vec4` custom uniform
/// declared as another of these types gets none, and reads 0: Iris 1.11.7 logs "Wrong uniform
/// type ... Disabling that uniform" and our probes read 0 there (float as int, int as float,
/// vec3 as vec2, vec2 as vec3; the vec4 cases were not probed). Other pairs (a `bool` on either
/// side) keep the conversion `Value::write` makes: our probe read a float of 2.5 declared
/// `bool` as true in both games.
pub(super) fn custom_index(custom: &[(String, String)], name: &str, ty: &str) -> Option<usize> {
    const STRICT: [&str; 5] = ["float", "int", "vec2", "vec3", "vec4"];
    let k = custom.iter().position(|(c, _)| c == name)?;
    let declared = custom[k].1.as_str();
    let disabled = declared != ty && STRICT.contains(&declared) && STRICT.contains(&ty);
    (!disabled).then_some(pack_uniforms::NAMES.len() + k)
}

/// The pass of program `p`: a quad, or `geometry` drawn by the game. `None` (with a note) when
/// wgpu refuses it or it writes nothing. `formats` are its buffers' (for a program of the shadow
/// buffers, buffer n is shadowcolor n); `shadow` the shadowcolor formats when the shadow pass
/// runs.
pub(super) fn build_pass(
    device: &wgpu::Device,
    p: horizon_shaders::PostProgram,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    screen: wgpu::TextureFormat,
    notes: &mut Vec<String>,
    geometry: Option<&Geometry<'_>>,
    custom: &[(String, String)],
    draws: &wgpu::BindGroupLayout,
    pack: &Resources<'_>,
    extra: ExtraPipeline,
) -> Option<Pass> {
    let features = device.features();
    // The frame's uniforms, then the pack's custom ones.
    let index = |name: &str, ty: &str| {
        pack_uniforms::index_in(name, geometry.is_some()).or_else(|| custom_index(custom, name, ty))
    };
    let mask = |flips: &[(u32, bool)]| flips.iter().filter(|f| f.1).fold(0u16, |m, f| m | 1 << f.0);
    let mut p = p;
    let program = p.program.take()?;
    let interface = &program.interface;
    let draw = interface.draw;
    let storage = !interface.images.is_empty() || !interface.buffers.is_empty();
    if storage && !pack.gpu.fragment_storage {
        notes.push(format!(
            "{}: this GPU can't write images from a fragment shader; skipped",
            p.name
        ));
        return None;
    }
    // Terrain's geometry stage reads the draw's indices at set 5; entities' walk their quads.
    let reads_indices = p.geometry_triangles > 0
        && (program.vertex.global_variables.iter())
            .any(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 5));
    if p.geometry_triangles > 0
        && ((reads_indices && pack.indices.is_none()) || !pack.gpu.vertex_storage)
    {
        notes.push(format!(
            "{}: this GPU can't run a geometry stage; skipped",
            p.name
        ));
        return None;
    }
    let (entries, samplers, slots, reads, shadow_reads, images) = bindings(
        features, interface, &p.name, p.group, &p.buffers, geometry, formats, shadow, notes, pack,
    )?;
    let final_pass = p.group == Group::Final;
    // Outputs into an integer buffer, and its integer kind (`packed::bitcast_outputs`).
    let mut int_outputs = Vec::new();
    let mut targets = Vec::new();
    let mut writes = Vec::new();
    let mut written_mask = 0u16;
    // Outputs into a buffer of a small packed format, and the bits it keeps.
    let mut packed_outputs = Vec::new();
    // Each output's own `blend.<program>.<buffer>`, and whether its buffer blends at all: what
    // the sky's part pipelines keep (`PostProgram::vanilla_sky_blends`).
    let mut own_blends: Vec<(Option<wgpu::BlendState>, bool)> = Vec::new();
    for &location in &interface.outputs {
        let l = location as usize;
        if targets.len() <= l {
            targets.resize(l + 1, None);
        }
        if final_pass {
            if location == 0 {
                targets[0] = target(screen);
            }
        } else if let Some(&buffer) = p.buffers.get(l) {
            if written_mask & 1 << buffer != 0 {
                let kind = if p.group.shadow() {
                    "shadowcolor"
                } else {
                    "colortex"
                };
                notes.push(format!(
                    "{}: writes {kind}{buffer} to more than one output; skipped",
                    p.name
                ));
                return None;
            }
            written_mask |= 1 << buffer;
            let format = formats[buffer as usize];
            match format.sample_type(None, Some(features)) {
                Some(wgpu::TextureSampleType::Uint) => {
                    int_outputs.push((location, naga::ScalarKind::Uint));
                }
                Some(wgpu::TextureSampleType::Sint) => {
                    int_outputs.push((location, naga::ScalarKind::Sint));
                }
                _ => {}
            }
            let mut state = target(format);
            if !p.group.shadow()
                && pack.rgb & 1 << buffer != 0
                && let Some(t) = &mut state
            {
                t.write_mask = wgpu::ColorWrites::COLOR;
            }
            let own = p.buffer_blends.iter().find(|(n, _)| *n == buffer);
            let blendable = format
                .guaranteed_format_features(features)
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                && !pack.unblendable.contains(&format);
            let wants = own.map_or(p.blend, |(_, b)| *b).is_some()
                || (extra == ExtraPipeline::TranslucentPart && p.vanilla_translucent_parts);
            if wants && pack.unblendable.contains(&format) {
                let name = if p.group.shadow() {
                    "shadowcolor"
                } else {
                    "colortex"
                };
                let note =
                    format!("{name}{buffer} ({format:?}) can't blend on this GPU; drawn unblended");
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
            if let (Some(t), Some(b)) = (&mut state, own.map_or(p.blend, |(_, b)| *b))
                && blendable
            {
                t.blend = Some(blend_state(b));
            }
            if own_blends.len() <= l {
                own_blends.resize(l + 1, (None, false));
            }
            let own = own.and_then(|(_, b)| *b).filter(|_| blendable);
            own_blends[l] = (own.map(blend_state), blendable);
            if !p.group.shadow()
                && let Some(bits) = pack.packed[buffer as usize]
            {
                packed_outputs.push((location, bits));
            }
            targets[l] = state;
            writes.push((location, buffer as usize));
        }
    }
    // Outputs past the last buffer the program writes go nowhere, as in GL; a pass has no
    // attachment for them.
    while targets.last().is_some_and(Option::is_none) {
        targets.pop();
    }
    // A program that only writes images draws into a sink that keeps nothing; one drawing
    // geometry has the depth buffer, and draws with no colour target at all. A shadow geometry
    // program that writes only depth (hardware depth or `gl_FragDepth`) also needs no colour
    // attachment.
    let sink = !final_pass && writes.is_empty() && !program.interface.images.is_empty();
    let depth_only_shadow =
        p.group.shadow() && geometry.is_some_and(|g| g.depth_write) && writes.is_empty();
    if sink && geometry.is_none() {
        targets = vec![Some(wgpu::ColorTargetState {
            format: SINK,
            blend: None,
            write_mask: wgpu::ColorWrites::empty(),
        })];
    } else if !final_pass && writes.is_empty() && !sink && !depth_only_shadow {
        notes.push(format!("{}: writes no buffer; skipped", p.name));
        return None;
    }
    let written = writes.iter().fold(0u16, |m, w| m | 1 << w.1);
    if p.group.shadow() && geometry.is_some() && written & shadow_images(&images) != 0 {
        notes.push(format!(
            "{}: a shadow image aliases a render attachment; skipped",
            p.name
        ));
        return None;
    }
    let kept = p
        .flips
        .iter()
        .filter(|f| !f.1)
        .fold(0u16, |m, f| m | 1 << f.0);
    // Gbuffers programs write in place (6.1.6). A forced flip of a buffer the program writes
    // cancels the write's own flip, as in Iris 1.11.7 (probed with packs of our own).
    let flip = if final_pass || geometry.is_some() {
        0
    } else {
        (written & !kept) ^ mask(&p.flips)
    };
    let overwrite_locations = if geometry.is_none() && !final_pass && !sink {
        let proven = horizon_shaders::post_overwrite_locations(&program.vertex, &program.fragment);
        writes
            .iter()
            .filter(|&&(location, buffer)| {
                location < 32
                    && proven.contains(&location)
                    && targets
                        .get(location as usize)
                        .and_then(|t| t.as_ref())
                        .is_some_and(|t| {
                            t.blend.is_none()
                                && (t.write_mask == wgpu::ColorWrites::ALL
                                    || (!p.group.shadow()
                                        && pack.rgb & 1 << buffer != 0
                                        && holds_floats(t.format)
                                        && t.write_mask == wgpu::ColorWrites::COLOR))
                        })
            })
            .fold(0u32, |mask, &(location, _)| mask | (1u32 << location))
    } else {
        0
    };
    let mip_reads = if p.group.shadow() {
        0
    } else {
        let mut mip_bindings = horizon_shaders::module_mip_read_bindings(&program.vertex);
        mip_bindings.extend(horizon_shaders::module_mip_read_bindings(&program.fragment));
        color_mip_reads(&samplers, &mip_bindings)
    };
    let make_module = |mut m: naga::Module, label: &str| {
        share_samplers(&mut m, &slots);
        storage_formats_of(&mut m, &entries);
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(m)),
        })
    };
    let mut fragment = program.fragment;
    packed::quantise_outputs(&mut fragment, &packed_outputs);
    packed::bitcast_outputs(&mut fragment, &int_outputs);
    let prepass_shaders = (extra == ExtraPipeline::TerrainDepthPrepass
        && geometry.is_some_and(|g| g.depth_write)
        && p.geometry_triangles == 0
        && !p.group.shadow()
        && !sink
        && images.is_empty()
        && interface.buffers.is_empty()
        && targets.iter().flatten().all(|t| t.blend.is_none()))
    .then(|| horizon_shaders::build_depth_prepass(&program.vertex, &fragment))
    .flatten()
    .filter(|built| built.stats.worth_prepass());
    let (through_walls, bias) = match extra {
        ExtraPipeline::Mod {
            through_walls,
            bias,
        } => (through_walls, bias),
        _ => (false, None),
    };
    // Damage and block text both pull toward the camera in the pack's GL depth.
    let offset = DepthConvention::Pack.bias((-1.0, -10));
    let created = checked(device, || {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&p.name),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&p.name),
            bind_group_layouts: &[
                Some(&layout),
                geometry.and_then(|g| g.table),
                draw.then_some(draws),
                geometry.and_then(|g| g.ids),
                (!interface.buffers.is_empty()).then_some(&pack.buffers.layout),
                pack.indices.filter(|_| reads_indices),
            ],
            ..Default::default()
        });
        let (vs, fs) = (
            make_module(program.vertex, &p.name),
            make_module(fragment, &p.name),
        );
        let job = RenderJob {
            label: p.name.clone(),
            layout: pipeline_layout,
            vs,
            fs,
            // A geometry stage reads its vertices itself.
            buffers: geometry
                .filter(|_| p.geometry_triangles == 0)
                .map_or_else(Vec::new, |g| owned_buffers(g.buffers)),
            // Rows flipped to GL's turn front faces clockwise.
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Cw,
                cull_mode: geometry
                    .filter(|g| g.cull && p.geometry_triangles == 0)
                    .map(|_| wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: geometry.map(|g| wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(g.depth_write),
                depth_compare: Some(if through_walls {
                    wgpu::CompareFunction::Always
                } else {
                    wgpu::CompareFunction::LessEqual
                }),
                stencil: Default::default(),
                bias: bias
                    .or_else(|| (p.name == "gbuffers_damagedblock").then_some(offset))
                    .unwrap_or_default(),
            }),
            targets: targets.to_vec(),
        };
        // The program's own blend replaced by vanilla's for the part; a buffer's own
        // `blend.<program>.<buffer>` still applies (Iris 1.11.7 blended the sky disc into that
        // buffer only, with a probe pack of ours). Two more pipelines of the program, made
        // with the others (`compile`).
        let sky_parts = p.vanilla_sky_blends.then(|| {
            [None, Some(blend_state(horizon_shaders::STARS_BLEND))].map(|part| {
                let targets: Vec<_> = (job.targets.iter().enumerate())
                    .map(|(l, t)| {
                        let (own, blendable) = own_blends.get(l).copied().unwrap_or((None, false));
                        t.clone().map(|t| wgpu::ColorTargetState {
                            blend: own.or(part.filter(|_| blendable)),
                            ..t
                        })
                    })
                    .collect();
                pack.render_pipeline(
                    device,
                    RenderJob {
                        targets,
                        ..job.clone()
                    },
                )
            })
        });
        // The water patches' pipeline: the same program, depth only.
        let water_mask = (extra == ExtraPipeline::WaterMask).then(|| {
            let targets = (job.targets.iter())
                .map(|t| {
                    t.clone().map(|t| wgpu::ColorTargetState {
                        write_mask: wgpu::ColorWrites::empty(),
                        ..t
                    })
                })
                .collect();
            pack.render_pipeline(
                device,
                RenderJob {
                    targets,
                    ..job.clone()
                },
            )
        });
        // The beam glow's pipeline: the same program, without depth writes. Banner patterns'
        // too (`RenderPipelines.BANNER_PATTERN`), blending translucently where the program has
        // no `blend.*` of its own, a buffer's own `blend.<program>.<buffer>` kept; with one, Iris
        // overrides only the blend.
        let translucent = extra == ExtraPipeline::TranslucentPart && p.vanilla_translucent_parts;
        let no_depth_write = matches!(
            extra,
            ExtraPipeline::NoDepthWrite | ExtraPipeline::TranslucentPart
        )
        .then(|| {
            let blend = blend_state(horizon_shaders::TRANSLUCENT_BLEND);
            let targets = (job.targets.iter().enumerate())
                .map(|(l, t)| {
                    let (own, blendable) = own_blends.get(l).copied().unwrap_or((None, false));
                    t.clone().map(|t| wgpu::ColorTargetState {
                        blend: if translucent {
                            own.or(blendable.then_some(blend))
                        } else {
                            t.blend
                        },
                        ..t
                    })
                })
                .collect();
            pack.render_pipeline(
                device,
                RenderJob {
                    targets,
                    depth_stencil: job.depth_stencil.clone().map(|d| wgpu::DepthStencilState {
                        depth_write_enabled: Some(false),
                        ..d
                    }),
                    ..job.clone()
                },
            )
        });
        // `gbuffers_block` writes GL depth, so the offset is negative. Keep every
        // attachment, blend and discard of the original program.
        let text_offset = (extra == ExtraPipeline::TranslucentPart).then(|| {
            pack.render_pipeline(
                device,
                RenderJob {
                    depth_stencil: job
                        .depth_stencil
                        .clone()
                        .map(|d| wgpu::DepthStencilState { bias: offset, ..d }),
                    ..job.clone()
                },
            )
        });
        let prepass_base = prepass_shaders.is_some().then(|| job.clone());
        (
            layout,
            pack.render_pipeline(device, job),
            sky_parts,
            water_mask,
            no_depth_write,
            text_offset,
            prepass_base,
        )
    });
    let (layout, pipeline, sky_parts, water_mask, no_depth_write, text_offset, prepass_base) =
        match created {
            Ok(created) => created,
            Err(e) => {
                notes.push(format!("{}: skipped: {e}", p.name));
                return None;
            }
        };
    let depth_prepass = prepass_shaders.zip(prepass_base).and_then(|(built, base)| {
        let pre_label = format!("{} (depth pre-pass)", base.label);
        let shaded_label = format!("{} (early-depth)", base.label);
        let (inv_vs, pre_fs, shaded_fs) = checked(device, || {
            (
                make_module(built.vertex, &shaded_label),
                make_module(built.prepass_fragment, &pre_label),
                make_module(built.shaded_fragment, &shaded_label),
            )
        })
        .ok()?;
        let pre_job = RenderJob {
            label: pre_label,
            vs: inv_vs.clone(),
            fs: pre_fs,
            targets: Vec::new(),
            ..base.clone()
        };
        let shaded_job = RenderJob {
            label: shaded_label,
            vs: inv_vs,
            fs: shaded_fs,
            depth_stencil: base.depth_stencil.clone().map(|d| wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Equal),
                ..d
            }),
            ..base
        };
        Some([
            pack.optional_render_pipeline(device, pre_job),
            pack.optional_render_pipeline(device, shaded_job),
        ])
    });
    let interface = &program.interface;
    let missing: Vec<&str> = interface
        .uniforms
        .iter()
        .filter(|u| !u.name.starts_with("hz_") && index(&u.name, &u.ty).is_none())
        .map(|u| u.name.as_str())
        .collect();
    if !missing.is_empty() {
        notes.push(format!(
            "{}: shader defaults or zero: {}",
            p.name,
            missing.join(" ")
        ));
    }
    let image_copies = image_copies(&samplers, &images);
    let atlas_maps = samplers.iter().any(|s| s.atlas_map);
    Some(Pass {
        ubo: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&p.name),
            size: u64::from(interface.uniform_size.max(16)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        uploaded_block: UploadCache::new(),
        block: interface.initial_values.clone(),
        initial_block: interface.initial_values.clone(),
        uniforms: interface
            .uniforms
            .iter()
            .map(|u| (index(&u.name, &u.ty), u.ty.clone(), u.offset))
            .collect(),
        mod_uniforms: interface
            .uniforms
            .iter()
            .filter_map(|u| Some((pack.mod_uniforms.index(&u.name)?, u.ty.clone(), u.offset)))
            .collect(),
        name: p.name,
        group: p.group,
        pipeline: Pipeline::Render(pipeline),
        sky_parts,
        water_mask,
        no_depth_write,
        text_offset,
        depth_prepass,
        layout,
        samplers,
        writes,
        flip,
        depth_linear: depth_linear(interface, pack.shadow_linear),
        shadow_reads: shadow_reads | shadow_images(&images),
        written,
        mipmaps: p.mipmaps,
        mip_reads,
        draw,
        atlas: geometry.and_then(|g| g.atlas.clone()),
        material_maps: geometry.is_some_and(|g| g.material_maps) || atlas_maps,
        paged: false,
        ids: geometry.is_some_and(|g| g.ids.is_some()),
        groups: HashMap::new(),
        portal_groups: HashMap::new(),
        portal_ubo: None,
        copies: (image_buffers(&images)
            | if p.group == Group::Translucent {
                written
            } else {
                0
            })
            & reads,
        reads: reads | image_buffers(&images),
        buffers: !interface.buffers.is_empty(),
        images,
        compute: Vec::new(),
        sink,
        geometry: p.geometry_triangles,
        viewport: (!final_pass && p.scale != [1.0, 0.0, 0.0]).then_some(p.scale),
        overwrite_locations,
        image_copies,
        snapshots: 0,
    })
}

/// The pack's images a pass both samples and stores.
pub(super) fn image_copies(samplers: &[Binding], images: &[(u32, Image)]) -> u64 {
    samplers
        .iter()
        .filter_map(|s| match s.source {
            Source::Image(k) if images.iter().any(|i| i.1 == Image::Custom(k)) => Some(k),
            _ => None,
        })
        .fold(0, |m, k| m | 1 << k)
}

/// The pass of compute program `c` of a `group` program: `None` (with a note) when wgpu refuses
/// it or it needs what the game can't give.
pub(super) fn build_compute(
    device: &wgpu::Device,
    name: String,
    group: Group,
    c: horizon_shaders::ComputeProgram,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    notes: &mut Vec<String>,
    custom: &[(String, String)],
    pack: &Resources<'_>,
) -> Option<Pass> {
    if let Some(reason) =
        indirect::compute_skip_reason(device, &c, pack.gpu.indirect, |id| pack.buffers.has(id))
    {
        notes.push(format!("{name}: skipped: {reason}"));
        return None;
    }
    let index = |name: &str, ty: &str| {
        pack_uniforms::index(name).or_else(|| custom_index(custom, name, ty))
    };
    let interface = &c.interface;
    let (entries, samplers, slots, reads, shadow_reads, images) = bindings(
        device.features(),
        interface,
        &name,
        group,
        &[],
        None,
        formats,
        shadow,
        notes,
        pack,
    )?;
    let mip_reads = if group.shadow() {
        0
    } else {
        let mip_bindings = horizon_shaders::module_mip_read_bindings(&c.module);
        color_mip_reads(&samplers, &mip_bindings)
    };
    let local = c.module.entry_points[0].workgroup_size;
    let created = checked(device, || {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&name),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&name),
            bind_group_layouts: &[
                Some(&layout),
                None,
                None,
                None,
                (!interface.buffers.is_empty()).then_some(&pack.buffers.layout),
            ],
            ..Default::default()
        });
        let mut module = c.module;
        share_samplers(&mut module, &slots);
        storage_formats_of(&mut module, &entries);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&name),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        });
        let job = ComputeJob {
            label: name.clone(),
            layout: pipeline_layout,
            module,
        };
        let indirect = c.indirect.map(|r| indirect::Dispatch::new(device, r));
        (layout, pack.compute_pipeline(device, job), indirect)
    });
    let (layout, pipeline, indirect) = match created {
        Ok(created) => created,
        Err(e) => {
            notes.push(format!("{name}: skipped: {e}"));
            return None;
        }
    };
    let written = image_buffers(&images);
    let image_copies = image_copies(&samplers, &images);
    let atlas_maps = samplers.iter().any(|s| s.atlas_map);
    let (before_colors, snapshots) = befores(&images);
    Some(Pass {
        ubo: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&name),
            size: u64::from(interface.uniform_size.max(16)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        uploaded_block: UploadCache::new(),
        block: interface.initial_values.clone(),
        initial_block: interface.initial_values.clone(),
        uniforms: interface
            .uniforms
            .iter()
            .map(|u| (index(&u.name, &u.ty), u.ty.clone(), u.offset))
            .collect(),
        mod_uniforms: interface
            .uniforms
            .iter()
            .filter_map(|u| Some((pack.mod_uniforms.index(&u.name)?, u.ty.clone(), u.offset)))
            .collect(),
        name,
        group,
        pipeline: Pipeline::Compute {
            pipeline,
            groups: c.work_groups,
            render: c.work_groups_render,
            local,
            indirect,
        },
        sky_parts: None,
        water_mask: None,
        no_depth_write: None,
        text_offset: None,
        depth_prepass: None,
        layout,
        samplers,
        writes: Vec::new(),
        flip: 0,
        depth_linear: depth_linear(interface, pack.shadow_linear),
        copies: written & reads | before_colors,
        reads: reads | written,
        shadow_reads: shadow_reads | shadow_images(&images),
        written,
        mipmaps: 0,
        mip_reads,
        draw: false,
        atlas: None,
        material_maps: atlas_maps,
        paged: false,
        ids: false,
        groups: HashMap::new(),
        portal_groups: HashMap::new(),
        portal_ubo: None,
        buffers: !interface.buffers.is_empty(),
        images,
        compute: Vec::new(),
        sink: false,
        geometry: 0,
        image_copies,
        snapshots,
        viewport: None,
        overwrite_locations: 0,
    })
}
