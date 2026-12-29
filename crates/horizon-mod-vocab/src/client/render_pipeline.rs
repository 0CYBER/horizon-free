//! Render pipelines a client mod registers as plain data, and the quads it draws with them.
use crate::{Identifier, WorldDepth};

/// A pipeline registered by `Hooks::register_render_pipelines`: either a single-stage WGSL
/// fragment shader with a host-fixed vertex stage, or a vanilla-style two-stage GLSL core shader
/// (`assets/<ns>/shaders/core/<path>.vsh` and `.fsh`) with optional preprocessor defines, plus
/// the fixed blend/depth state it draws with. The engine builds every GPU object.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct RenderPipeline {
    owner: String,
    /// The pipeline's own name (`mymod:glow`), in a namespace the mod owns.
    pub id: Identifier,
    /// The fragment shader. Without [`Self::vertex`], `mymod:glow` is the WGSL fragment file
    /// `assets/mymod/shaders/pipeline/glow.wgsl`. With [`Self::vertex`], `mymod:glow` is the GLSL
    /// core fragment shader `assets/mymod/shaders/core/glow.fsh`.
    pub fragment: Identifier,
    /// Optional GLSL core vertex shader (`mymod:glow` is `assets/mymod/shaders/core/glow.vsh`),
    /// set with [`Self::vertex_shader`]. `None` selects the single-stage WGSL fragment form.
    #[wire(since = 3, absent = None)]
    pub vertex: Option<Identifier>,
    /// Preprocessor defines for a GLSL core-shader pipeline
    /// (`RenderPipeline.Builder::withShaderDefine`), each `(name, value)` where an empty value
    /// defines the macro with no replacement body.
    #[wire(since = 3, absent = Vec::new())]
    pub defines: Vec<(String, String)>,
    /// What the pipeline's draws are made of.
    pub vertex_format: PipelineVertexFormat,
    /// How the shader's result joins the frame.
    pub blend: PipelineBlend,
    /// Whether nearer world surfaces hide the draw.
    pub depth: WorldDepth,
    /// Whether a resource load may go on without this pipeline (NeoForge's
    /// `registerOptionalPipeline`). A required pipeline (NeoForge's `registerPipeline`, the
    /// default) that a load cannot build fails the load: the game does not start, and a reload
    /// fails and keeps the previous resources. An optional one is logged once by id and resolves
    /// to [`RenderPipelineError::Invalid`] while the other pipelines draw.
    pub optional: bool,
    /// What the shader samples with `pipeline_texture(uv)` (WGSL) or `Sampler0` /
    /// `sampleSprite(uv)` (GLSL), if anything ([`Self::textured`]). `None`, the default, binds
    /// no texture.
    pub texture: Option<PipelineTexture>,
    /// Whether the shader reads the opaque scene's depth ([`Self::reads_scene_depth`]).
    #[wire(since = 3, absent = false)]
    pub scene_depth: bool,
    /// The buffers of the mod's own data the shader reads, in the order registered
    /// ([`Self::reads_buffer`]).
    #[wire(since = 3, absent = Vec::new())]
    pub buffers: Vec<PipelineBuffer>,
    /// Whether the draw writes the depth of the surface its shader returns
    /// ([`Self::writes_depth`]).
    #[wire(since = 3, absent = false)]
    pub depth_write: bool,
    /// What kind of world geometry this pipeline draws, used to select default shader-pack
    /// program fallback chains and pass slots when a shader pack is active.
    #[wire(since = 4, absent = Default::default())]
    pub geometry_class: PipelineGeometryClass,
    /// Optional declarative shader-pack integration metadata (program fallback chain,
    /// preprocessor defines, auxiliary depth target, per-frame uniforms, GLSL vertex inputs).
    #[wire(since = 4, absent = None)]
    pub pack_binding: Option<PackBinding>,
    /// Rasterized depth offset. `None` keeps the selected program's own bias, if any.
    #[wire(since = 8, absent = None)]
    pub depth_bias: Option<PipelineDepthBias>,
}
impl RenderPipeline {
    /// Describe a required pipeline that draws [`PipelineVertexFormat::PositionTexColor`]
    /// geometry. Defaults to the single-stage WGSL fragment form; call [`Self::vertex_shader`]
    /// to use vanilla-style GLSL core shaders instead.
    pub fn new(
        id: Identifier,
        fragment: Identifier,
        blend: PipelineBlend,
        depth: WorldDepth,
    ) -> Self {
        Self {
            owner: String::new(),
            id,
            fragment,
            vertex: None,
            defines: Vec::new(),
            vertex_format: PipelineVertexFormat::PositionTexColor,
            blend,
            depth,
            optional: false,
            texture: None,
            scene_depth: false,
            buffers: Vec::new(),
            depth_write: false,
            geometry_class: PipelineGeometryClass::Basic,
            pack_binding: None,
            depth_bias: None,
        }
    }
    /// The owning mod, assigned by the host after registration.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Use vanilla-style GLSL core shaders instead of a single-stage WGSL fragment file
    /// (vanilla's `RenderPipeline.Builder::withVertexShader` + `withFragmentShader`). `vertex`
    /// resolves to `assets/<ns>/shaders/core/<path>.vsh` and `fragment` resolves to
    /// `assets/<ns>/shaders/core/<path>.fsh`.
    /// Vertex inputs are `Position`, `UV0` and `Color`. The renderer supplies `Globals`,
    /// `Projection`, `DynamicTransforms` and `Fog`. Textured pipelines can declare
    /// `uniform sampler2D Sampler0;` and include `<horizon:pipeline_sprite.glsl>`.
    /// `Color` and `sampleSprite(uv)` provide linear RGB. Return linear RGB from the
    /// fragment shader; Horizon encodes it for the frame. Alpha remains coverage.
    pub fn vertex_shader(mut self, vertex: Identifier) -> Self {
        self.vertex = Some(vertex);
        self
    }

    /// Add a flag preprocessor define (`#define <name>`) to a GLSL core-shader pipeline
    /// (vanilla's `RenderPipeline.Builder::withShaderDefine(String)`).
    pub fn define(mut self, name: impl Into<String>) -> Self {
        self.defines.push((name.into(), String::new()));
        self
    }

    /// Add a valued preprocessor define (`#define <name> <value>`) to a GLSL core-shader pipeline
    /// (vanilla's `RenderPipeline.Builder::withShaderDefine(String, ...)`).
    pub fn define_value(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.defines.push((name.into(), value.into()));
        self
    }

    /// Validate that [`Self::defines`] are well-formed GLSL preprocessor defines and only present
    /// on GLSL core-shader pipelines.
    pub fn validate_defines(&self) -> Result<(), String> {
        if self.vertex.is_none() && !self.defines.is_empty() {
            return Err(
                "shader defines require a GLSL vertex shader (`RenderPipeline::vertex_shader`)"
                    .into(),
            );
        }
        for (name, value) in &self.defines {
            let mut chars = name.chars();
            let valid_name = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid_name {
                return Err(format!("invalid shader define name `{name}`"));
            }
            if value.contains(['\n', '\r', '\0']) {
                return Err(format!(
                    "shader define `{name}` value cannot contain line breaks or NUL"
                ));
            }
        }
        Ok(())
    }

    /// Let a resource load that cannot build this pipeline go on without it (NeoForge's
    /// `registerOptionalPipeline`).
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    /// Let the shader sample `texture` with `pipeline_texture(uv)` (vanilla's `Sampler0`, as
    /// `RenderPipeline.withSampler` declares it). A texture the load refuses
    /// ([`PipelineTextureError`]) refuses the pipeline as a missing shader does: a required one
    /// fails the load, an optional one is logged with the named cause and resolves to
    /// [`RenderPipelineError::Invalid`].
    pub fn textured(mut self, texture: PipelineTexture) -> Self {
        self.texture = Some(texture);
        self
    }

    /// Let the shader read the depth of the opaque world, terrain without its translucent
    /// layers, at its pixel: `pipeline_scene_depth`, `pipeline_scene_position` and
    /// `pipeline_scene_distance`, for geometry a mod traces or places itself (ray marching,
    /// volumes, decals). The game copies the depth once a frame, after the opaque terrain, and
    /// only when such a pipeline draws: at `AfterSky` everything reads as sky, and from
    /// `AfterOpaqueBlocks` on the copy holds the opaque terrain, never later draws.
    pub fn reads_scene_depth(mut self) -> Self {
        self.scene_depth = true;
        self
    }

    /// Give the shader a buffer of `size` bytes of the mod's own data, read in the shader as
    /// `name`, an `array<vec4<f32>>` (bitcast for other types). The mod writes it with
    /// [`crate::WorldDrawContext::write_pipeline_buffer`], by its place among this pipeline's
    /// buffers (the first is 0); it starts as zeros and keeps what was written across frames and
    /// resource reloads. A pipeline reads at most 4 buffers, each 16 bytes to 16 MiB in steps of
    /// 16, and a mod's buffers hold at most 64 MiB together; `name` starts with a letter, has
    /// only letters, digits and `_`, and isn't the game's (`frame`, or starting `horizon_`,
    /// `pipeline_` or `Pipeline`). A registration past these is logged and dropped.
    pub fn reads_buffer(mut self, name: &str, size: u32) -> Self {
        self.buffers.push(PipelineBuffer::new(name, size));
        self
    }

    /// Let the draw write depth, as solid geometry does: the shader returns a `PipelineSurface`,
    /// its colour and the point it found in blocks relative to the camera, and the game writes
    /// that point's depth, so what draws after it (entities, translucent terrain, particles) is
    /// hidden behind it or blends over it. For surfaces a shader traces or generates itself. A
    /// point behind the camera, or not finite, draws nothing. Only with [`WorldDepth::Tested`]:
    /// a registration drawing through walls is logged and dropped.
    pub fn writes_depth(mut self) -> Self {
        self.depth_write = true;
        self
    }

    /// Offset rasterized depth before testing it, without changing the comparison or enabling
    /// depth writes. This replaces any shader-pack program bias, even for an explicit zero.
    /// A fragment shader that supplies its own depth replaces the rasterized depth.
    pub fn depth_bias(mut self, bias: PipelineDepthBias) -> Self {
        self.depth_bias = Some(bias);
        self
    }

    /// Declare what kind of geometry this pipeline draws for shader-pack integration.
    pub fn geometry_class(mut self, class: PipelineGeometryClass) -> Self {
        self.geometry_class = class;
        self
    }

    /// Attach optional declarative shader-pack binding metadata to this pipeline.
    pub fn pack_binding(mut self, binding: PackBinding) -> Self {
        self.pack_binding = Some(binding);
        self
    }

    /// The ordered shader-pack program fallback chain for this pipeline: explicit
    /// [`PackBinding::programs`] when non-empty, otherwise
    /// [`PipelineGeometryClass::default_programs`].
    pub fn effective_pack_programs(&self) -> Vec<&str> {
        if let Some(binding) = &self.pack_binding
            && !binding.programs.is_empty()
        {
            return binding.programs.iter().map(String::as_str).collect();
        }
        self.geometry_class.default_programs().to_vec()
    }

    /// The shader-pack pass slot for this pipeline: explicit [`PackBinding::slot`] when set,
    /// otherwise [`PipelineGeometryClass::default_slot`].
    pub fn effective_pack_slot(&self) -> PackPassSlot {
        self.pack_binding
            .as_ref()
            .and_then(|binding| binding.slot)
            .unwrap_or_else(|| self.geometry_class.default_slot())
    }
}

/// Polygon offset for [`RenderPipeline::depth_bias()`], in OpenGL `glPolygonOffset(factor, units)`
/// order and conventional depth (near = 0). Negative pulls a decal toward the camera. Horizon
/// reverses both signs where near = 1. The default value explicitly disables polygon offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(via = (f32, i32))]
#[non_exhaustive]
pub struct PipelineDepthBias {
    factor: f32,
    units: i32,
}

// Both native construction and wire decoding exclude NaN.
impl Eq for PipelineDepthBias {}

impl PipelineDepthBias {
    /// `factor` multiplies the maximum absolute depth slope per pixel; `units` counts the
    /// device's resolvable depth steps. Returns `None` for a non-finite factor or `i32::MIN`
    /// (the only constant that cannot be negated for reversed depth).
    pub fn new(factor: f32, units: i32) -> Option<Self> {
        (factor.is_finite() && units != i32::MIN).then_some(Self { factor, units })
    }

    /// The slope multiplier.
    pub fn factor(self) -> f32 {
        self.factor
    }

    /// The constant offset in depth steps.
    pub fn units(self) -> i32 {
        self.units
    }
}

impl From<&PipelineDepthBias> for (f32, i32) {
    fn from(bias: &PipelineDepthBias) -> Self {
        (bias.factor, bias.units)
    }
}

impl TryFrom<(f32, i32)> for PipelineDepthBias {
    type Error = ();

    fn try_from((factor, units): (f32, i32)) -> Result<Self, Self::Error> {
        Self::new(factor, units).ok_or(())
    }
}

/// A buffer of a mod's own data a pipeline's shader reads ([`RenderPipeline::reads_buffer`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PipelineBuffer {
    /// The name the shader reads it by.
    pub name: String,
    /// Its size in bytes.
    pub size: u32,
}
impl PipelineBuffer {
    /// Describe a buffer; the registration checks it.
    pub fn new(name: &str, size: u32) -> Self {
        Self {
            name: name.to_owned(),
            size,
        }
    }
}

/// What kind of world geometry a [`RenderPipeline`] draws, guiding default shader-pack program
/// fallback chains and pass ordering when a shader pack is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineGeometryClass {
    /// Opaque terrain-like geometry.
    Terrain,
    /// Alpha-tested cutout terrain-like geometry.
    TerrainCutout,
    /// Water-like translucent terrain geometry.
    Water,
    /// General translucent geometry drawn after deferred passes.
    Translucent,
    /// Untextured sky geometry.
    SkyBasic,
    /// Textured sky / celestial geometry.
    SkyTextured,
    /// Cloud geometry.
    Clouds,
    /// Entity-like geometry.
    Entities,
    /// Basic geometry with minimal fallback chain (default).
    #[default]
    Basic,
}

impl PipelineGeometryClass {
    /// Default Iris/OptiFine `gbuffers_*` program fallback chain for this geometry class.
    pub fn default_programs(self) -> &'static [&'static str] {
        match self {
            Self::Terrain => &[
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ],
            Self::TerrainCutout => &[
                "gbuffers_terrain_cutout",
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ],
            Self::Water | Self::Translucent => &[
                "gbuffers_water",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ],
            Self::SkyBasic => &["gbuffers_skybasic", "gbuffers_basic"],
            Self::SkyTextured => &[
                "gbuffers_skytextured",
                "gbuffers_textured",
                "gbuffers_basic",
            ],
            Self::Clouds => &["gbuffers_clouds", "gbuffers_textured", "gbuffers_basic"],
            Self::Entities => &[
                "gbuffers_entities",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ],
            Self::Basic => &["gbuffers_basic"],
        }
    }

    /// Default shader-pack pass slot for this geometry class.
    pub fn default_slot(self) -> PackPassSlot {
        match self {
            Self::Terrain | Self::TerrainCutout | Self::Clouds | Self::Entities => {
                PackPassSlot::AfterOpaqueGbuffers
            }
            Self::Water | Self::Translucent | Self::Basic => PackPassSlot::AfterTranslucentGbuffers,
            Self::SkyBasic | Self::SkyTextured => PackPassSlot::AfterSky,
        }
    }
}

/// Where in a shader pack's frame a bound mod pipeline runs, ordered in frame execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PackPassSlot {
    /// During the pack's shadow pass.
    Shadow,
    /// After the pack's sky passes (`gbuffers_skybasic` / `gbuffers_skytextured`).
    AfterSky,
    /// After opaque gbuffers (terrain, entities, lines, clouds) and before `deferred`.
    AfterOpaqueGbuffers,
    /// After translucent gbuffers (water, late entities) and before `composite`.
    AfterTranslucentGbuffers,
    /// After the pack's weather pass and before `composite`.
    AfterWeather,
}

/// An optional auxiliary depth target exposed to shader-pack programs as a sampler.
/// Multiple pipelines owned by the same mod may share one `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PackDepthTarget {
    /// Logical identifier for sharing this target across pipelines of the same mod.
    pub id: String,
    /// GLSL sampler name exposed to pack programs (e.g. `modAuxDepth`).
    pub sampler: String,
    /// Whether this pipeline writes depth into the auxiliary target.
    pub write_depth: bool,
}

impl PackDepthTarget {
    /// Declare an auxiliary pack-visible depth target.
    pub fn new(id: impl Into<String>, sampler: impl Into<String>, write_depth: bool) -> Self {
        Self {
            id: id.into(),
            sampler: sampler.into(),
            write_depth,
        }
    }
}

/// The GLSL value type of a mod-supplied shader-pack uniform ([`PackUniformDecl`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PackUniformType {
    /// GLSL `float`.
    Float,
    /// GLSL `int` or `bool`.
    Int,
    /// GLSL `vec2`.
    Vec2,
    /// GLSL `vec3`.
    Vec3,
    /// GLSL `vec4`.
    Vec4,
    /// GLSL `mat4`.
    Mat4,
}

/// Declaration of a per-frame shader-pack uniform supplied by a mod via
/// [`crate::WorldDrawContext::set_pack_uniform`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PackUniformDecl {
    /// GLSL uniform name.
    pub name: String,
    /// Uniform value type.
    pub ty: PackUniformType,
    /// Optional GLSL uniform name automatically populated with the previous frame's value.
    pub previous_name: Option<String>,
}

impl PackUniformDecl {
    /// Declare a per-frame uniform without a previous-frame counterpart.
    pub fn new(name: impl Into<String>, ty: PackUniformType) -> Self {
        Self {
            name: name.into(),
            ty,
            previous_name: None,
        }
    }

    /// Also expose the previous frame's value under `previous_name`.
    pub fn with_previous(mut self, previous_name: impl Into<String>) -> Self {
        self.previous_name = Some(previous_name.into());
        self
    }
}

/// A per-frame uniform value passed to [`crate::WorldDrawContext::set_pack_uniform`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PackUniformValue {
    /// Scalar `float`.
    Float(f32),
    /// Scalar `int` (or `bool` as `0`/`1`).
    Int(i32),
    /// Two-component `vec2`.
    Vec2([f32; 2]),
    /// Three-component `vec3`.
    Vec3([f32; 3]),
    /// Four-component `vec4`.
    Vec4([f32; 4]),
    /// Column-major 4×4 `mat4`.
    Mat4([[f32; 4]; 4]),
}

impl PackUniformValue {
    /// The declared [`PackUniformType`] matching this value.
    pub fn ty(&self) -> PackUniformType {
        match self {
            Self::Float(_) => PackUniformType::Float,
            Self::Int(_) => PackUniformType::Int,
            Self::Vec2(_) => PackUniformType::Vec2,
            Self::Vec3(_) => PackUniformType::Vec3,
            Self::Vec4(_) => PackUniformType::Vec4,
            Self::Mat4(_) => PackUniformType::Mat4,
        }
    }
}

/// Optional GLSL vertex-input declarations and body statements injected when compiling a
/// shader-pack vertex program for a mod pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PackGlslInput {
    /// GLSL declarations placed at the top of the translated vertex stage.
    pub declarations: String,
    /// GLSL statements placed in the translated vertex stage's `main()`.
    pub vertex_body: String,
}

impl PackGlslInput {
    /// Construct a GLSL vertex-input snippet pair.
    pub fn new(declarations: impl Into<String>, vertex_body: impl Into<String>) -> Self {
        Self {
            declarations: declarations.into(),
            vertex_body: vertex_body.into(),
        }
    }
}

/// Optional declarative shader-pack integration metadata attached to a [`RenderPipeline`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PackBinding {
    /// Ordered fallback chain of shader-pack program names to try (without extension).
    /// When empty, [`PipelineGeometryClass::default_programs`] is used.
    pub programs: Vec<String>,
    /// Explicit pass slot; when `None`, [`PipelineGeometryClass::default_slot`] is used.
    pub slot: Option<PackPassSlot>,
    /// Preprocessor `#define` pairs `(NAME, VALUE)` injected when compiling the pack.
    pub defines: Vec<(String, String)>,
    /// Optional auxiliary depth target shared across same-mod pipelines and exposed to the pack.
    pub depth_target: Option<PackDepthTarget>,
    /// Per-frame uniforms supplied via [`crate::WorldDrawContext::set_pack_uniform`].
    pub frame_uniforms: Vec<PackUniformDecl>,
    /// Optional GLSL vertex-input declarations and body statements for pack vertex compilation.
    pub glsl_input: Option<PackGlslInput>,
}

impl PackBinding {
    /// Create an empty [`PackBinding`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the explicit pack program fallback chain.
    pub fn programs(mut self, programs: Vec<String>) -> Self {
        self.programs = programs;
        self
    }

    /// Set the explicit pass slot.
    pub fn slot(mut self, slot: PackPassSlot) -> Self {
        self.slot = Some(slot);
        self
    }

    /// Add a preprocessor define `(name, value)`.
    pub fn define(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.defines.push((name.into(), value.into()));
        self
    }

    /// Attach an auxiliary depth target.
    pub fn depth_target(mut self, target: PackDepthTarget) -> Self {
        self.depth_target = Some(target);
        self
    }

    /// Declare a per-frame uniform.
    pub fn uniform(mut self, uniform: PackUniformDecl) -> Self {
        self.frame_uniforms.push(uniform);
        self
    }

    /// Attach GLSL vertex-input snippets.
    pub fn glsl_input(mut self, input: PackGlslInput) -> Self {
        self.glsl_input = Some(input);
        self
    }

    /// Validate all identifiers, defines, program names, and uniform declarations for GLSL
    /// syntax safety.
    pub fn validate_syntax(&self) -> Result<(), PackBindingError> {
        use PackBindingError as E;
        for program in &self.programs {
            if !is_valid_program_name(program) {
                return Err(E::ProgramName(program.clone()));
            }
        }
        let mut define_names = std::collections::HashSet::new();
        for (name, value) in &self.defines {
            if !is_valid_glsl_ident(name) {
                return Err(E::DefineName(name.clone()));
            }
            if !define_names.insert(name.as_str()) {
                return Err(E::DuplicateDefine(name.clone()));
            }
            if !is_valid_define_value(value) {
                return Err(E::DefineValue(name.clone()));
            }
        }
        if let Some(target) = &self.depth_target {
            if target.id.is_empty() || target.id.chars().any(char::is_whitespace) {
                return Err(E::DepthTargetId(target.id.clone()));
            }
            if !is_valid_glsl_ident(&target.sampler) {
                return Err(E::DepthTargetSampler(target.sampler.clone()));
            }
        }
        let mut uniform_names = std::collections::HashSet::new();
        for uniform in &self.frame_uniforms {
            if !is_valid_glsl_ident(&uniform.name) {
                return Err(E::UniformName(uniform.name.clone()));
            }
            if !uniform_names.insert(uniform.name.as_str()) {
                return Err(E::DuplicateUniform(uniform.name.clone()));
            }
            if let Some(prev) = &uniform.previous_name {
                if !is_valid_glsl_ident(prev) {
                    return Err(E::PreviousName(prev.clone()));
                }
                if prev == &uniform.name {
                    return Err(E::PreviousSameName(prev.clone()));
                }
                if !uniform_names.insert(prev.as_str()) {
                    return Err(E::DuplicateUniform(prev.clone()));
                }
            }
        }
        if let Some(glsl) = &self.glsl_input {
            for (label, text) in [
                ("declarations", &glsl.declarations),
                ("vertex_body", &glsl.vertex_body),
            ] {
                if text.contains('\0') {
                    return Err(E::GlslNul(label));
                }
                if text.lines().any(|l| l.trim_start().starts_with("#version")) {
                    return Err(E::GlslVersion(label));
                }
            }
        }
        Ok(())
    }
}

/// Why a [`PackBinding`] is not safe to write into a pack's GLSL. Each carries the text at fault.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: answered where the binding was checked; never crosses the boundary
pub enum PackBindingError {
    /// A program name that is no plain file name.
    ProgramName(String),
    /// A define's name that is no free GLSL identifier.
    DefineName(String),
    /// A define given twice, by its name.
    DuplicateDefine(String),
    /// The define of this name has a value with a line break, a comment or a directive.
    DefineValue(String),
    /// A depth target's id that is empty or has a space.
    DepthTargetId(String),
    /// A depth target's sampler that is no free GLSL identifier.
    DepthTargetSampler(String),
    /// A uniform's name that is no free GLSL identifier.
    UniformName(String),
    /// The name of a uniform's previous value that is no free GLSL identifier.
    PreviousName(String),
    /// A uniform name given twice, previous values' included.
    DuplicateUniform(String),
    /// A uniform whose previous value has the uniform's own name.
    PreviousSameName(String),
    /// This part of the GLSL input (`declarations` or `vertex_body`) has a NUL byte.
    GlslNul(&'static str),
    /// This part of the GLSL input (`declarations` or `vertex_body`) has a `#version` line.
    GlslVersion(&'static str),
}

impl std::fmt::Display for PackBindingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProgramName(name) => write!(f, "invalid pack program name `{name}`"),
            Self::DefineName(name) => write!(f, "invalid pack define name `{name}`"),
            Self::DuplicateDefine(name) => write!(f, "duplicate pack define `{name}`"),
            Self::DefineValue(name) => write!(
                f,
                "invalid pack define value for `{name}`: must be single-line without comments or directives"
            ),
            Self::DepthTargetId(id) => write!(f, "invalid pack depth target id `{id}`"),
            Self::DepthTargetSampler(name) => {
                write!(f, "invalid pack depth target sampler `{name}`")
            }
            Self::UniformName(name) => write!(f, "invalid pack uniform name `{name}`"),
            Self::PreviousName(name) => {
                write!(f, "invalid pack previous uniform name `{name}`")
            }
            Self::DuplicateUniform(name) => write!(f, "duplicate pack uniform name `{name}`"),
            Self::PreviousSameName(name) => write!(
                f,
                "pack uniform `{name}` cannot use the same name for previous_name"
            ),
            Self::GlslNul(part) => write!(f, "pack glsl_input.{part} contains NUL byte"),
            Self::GlslVersion(part) => {
                write!(f, "pack glsl_input.{part} must not contain #version")
            }
        }
    }
}

impl std::error::Error for PackBindingError {}

/// How an active shader pack is currently handling a [`RenderPipelineRef`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PackOverrideState {
    /// No shader pack is active in this view.
    Inactive,
    /// A shader pack is active and the pipeline draws into pack targets using its own shader.
    Fallback,
    /// A shader pack is active and compiled a pack-provided program for this pipeline.
    PackProgram,
}

fn is_valid_glsl_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !name.starts_with("gl_") && !name.contains("__")
}

fn is_valid_define_value(value: &str) -> bool {
    !value.contains('\n')
        && !value.contains('\r')
        && !value.contains('\0')
        && !value.contains("//")
        && !value.contains("/*")
        && !value.contains("*/")
        && !value.contains('#')
}

fn is_valid_program_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.starts_with('/')
        && !name.ends_with('/')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/'))
}

/// A texture a pipeline's shader samples ([`RenderPipeline::textured`]): always a rectangle of
/// the atlas the host binds, never a texture of its own. `pipeline_texture(uv)` maps `fract(uv)`
/// into that rectangle and loads one texel by integer coordinates at mip level 0 (nearest, no
/// filtering, so no neighbouring sprite's texel enters): `uv` 0 to 1 spans it once and beyond
/// that it repeats. It returns linear light (the mod render colour rule) with the texel's alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineTexture {
    /// A sprite of the game's block or item atlas, by its texture id: `powah:block/energy_charge`
    /// is `assets/powah/textures/block/energy_charge.png` as the `minecraft:blocks` atlas holds
    /// it, `minecraft:item/diamond` an item sprite. An animated sprite animates. A sprite in
    /// neither atlas refuses the pipeline ([`PipelineTextureError::NoSuchSprite`]). A texture
    /// file of the mod's own, packed into the runtime atlas's slot pool (arismoko/horizon#4438) and drawn the
    /// same way, follows once that pool exists.
    Sprite(Identifier),
}

/// Why a pipeline's texture was refused: the named cause its refusal is logged with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineTextureError {
    /// No sprite of that id in the block or item atlas.
    NoSuchSprite,
    /// No texture file of that id in the mod's assets or a resource pack.
    NoSuchTextureFile,
    /// The id names a file (a `textures/` path or a `.png` name), not a sprite key.
    NotASpriteKey,
    /// A texture file over the pool's cap of 1024 x 1024 pixels.
    OverCap,
    /// A texture file that isn't an image the game can decode.
    Undecodable,
    /// No free atlas slot, or over the mod's image budget.
    NoSlot,
}

impl std::fmt::Display for PipelineTextureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoSuchSprite => "no such sprite in the block or item atlas",
            Self::NoSuchTextureFile => "no such texture file",
            Self::NotASpriteKey => "the id names a file, not a sprite key",
            Self::OverCap => "the texture file is over 1024 x 1024 pixels",
            Self::Undecodable => "the texture file cannot be decoded",
            Self::NoSlot => "no free atlas slot, or over the mod's image budget",
        })
    }
}

impl std::error::Error for PipelineTextureError {}

/// The vertex data a pipeline's draws carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineVertexFormat {
    /// A position, a texture coordinate and a colour: what [`PipelineQuad`] gives.
    PositionTexColor,
}

/// How a pipeline's fragments join the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineBlend {
    /// Laid over the frame by the fragment's alpha, as [`crate::WorldQuad`] is.
    Translucent,
    /// Added to the frame, scaled by the fragment's alpha.
    Additive,
}

/// A registered pipeline as the current resources built it, resolved through
/// [`crate::RenderAssets::render_pipeline`]. Retain it between frames; resolve it again after a
/// successful resource reload.
// no wire: decoding from_parts rejects generation zero (an unpublished pipeline handle).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: private fields; only the engine resolves pipeline handles
pub struct RenderPipelineRef(pub(crate) u64, pub(crate) u32);

impl RenderPipelineRef {
    pub(crate) fn from_parts(generation: u64, slot: u32) -> Result<Self, &'static str> {
        if generation == 0 {
            return Err("unpublished pipeline generation");
        }
        Ok(Self(generation, slot))
    }
}

/// An entity or block-entity render type bound to a dynamic texture id, resolved through
/// [`crate::RenderAssets::entity_solid`], [`crate::RenderAssets::entity_cutout`] or
/// [`crate::RenderAssets::entity_translucent`] and drawn with
/// [`crate::BlockEntityDrawContext::textured_quad`].
///
/// Handles are memoized per render-type kind and texture id and survive resource reloads.
// no wire: the manual codec calls from_id to reject zero (an unpublished handle).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: private field; only the engine constructs render type handles
pub struct RenderTypeRef(pub(crate) u64);

impl RenderTypeRef {
    pub(crate) fn from_id(id: u64) -> Result<Self, &'static str> {
        if id == 0 {
            return Err("unpublished render type handle");
        }
        Ok(Self(id))
    }
}

/// Why a pipeline could not be resolved or drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum RenderPipelineError {
    /// No mod registered a pipeline of this id.
    Unknown,
    /// The pipeline is registered, but the current resources give it no usable shader. The log
    /// names the pipeline and the reason.
    Invalid,
    /// A successful resource reload superseded the handle's generation.
    Stale,
}

/// A two-sided quad drawn by a mod pipeline. Corners run top left, bottom left, bottom right,
/// top right as seen from the front.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PipelineQuad {
    /// Four world-space corners in blocks, before camera subtraction.
    pub corners: [[f64; 3]; 4],
    /// Each corner's texture coordinate, handed to the shader as given.
    pub uv: [[f32; 2]; 4],
    /// Packed 0xAARRGGBB colour in vanilla's space; the shader reads it as linear light.
    pub color: u32,
}
impl PipelineQuad {
    /// Describe a quad; the draw context validates it when submitting the batch.
    pub fn new(corners: [[f64; 3]; 4], uv: [[f32; 2]; 4], color: u32) -> Self {
        Self { corners, uv, color }
    }
    /// A quad whose texture coordinates span 0 to 1: (0, 0) at the top left corner and (1, 1)
    /// at the bottom right.
    pub fn spanning(corners: [[f64; 3]; 4], color: u32) -> Self {
        Self::new(
            corners,
            [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            color,
        )
    }
}

/// Why a whole pipeline batch was refused; nothing from that batch was appended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PipelineDrawError {
    /// The handle is stale, or names no usable pipeline.
    Pipeline(RenderPipelineError),
    /// A coordinate is not finite, or a camera-relative coordinate overflows f32.
    NonFinite,
    /// The batch would exceed this view's quad capacity, which pipeline quads share with
    /// [`crate::WorldDrawContext::quads`]; or a buffer write would bring what this view wrote
    /// into that buffer past its size.
    CapacityExceeded,
    /// The pipeline has no buffer at that place, or the write reaches past its end, or its
    /// offset or length is not a multiple of 4.
    #[wire(since = 3)]
    BufferRange,
}

/// The most buffers a pipeline reads.
const MAX_BUFFERS: usize = 4;
/// The most bytes one buffer holds: 16 MiB.
const MAX_BUFFER_BYTES: u32 = 16 << 20;
/// The most bytes a mod's buffers hold together: 64 MiB.
const MAX_MOD_BUFFER_BYTES: u64 = 64 << 20;

/// Why `pipeline`'s buffers are refused, when its mod's earlier pipelines hold `held` bytes.
fn buffers_refusal(pipeline: &RenderPipeline, held: u64) -> Option<&'static str> {
    let buffers = &pipeline.buffers;
    if buffers.len() > MAX_BUFFERS {
        return Some("it reads more than 4 buffers");
    }
    if buffers
        .iter()
        .any(|b| b.size == 0 || !b.size.is_multiple_of(16) || b.size > MAX_BUFFER_BYTES)
    {
        return Some("a buffer's size is not 16 bytes to 16 MiB in steps of 16");
    }
    if buffers.iter().any(|b| !shader_name(&b.name)) {
        return Some("a buffer's name is not one of its own the shader can use");
    }
    if buffers
        .iter()
        .enumerate()
        .any(|(i, b)| buffers[..i].iter().any(|other| other.name == b.name))
    {
        return Some("two of its buffers have the same name");
    }
    let size: u64 = buffers.iter().map(|b| u64::from(b.size)).sum();
    (held + size > MAX_MOD_BUFFER_BYTES).then_some("the mod's buffers would hold more than 64 MiB")
}

/// A name a mod may give a buffer: a WGSL identifier of letters, digits and `_` that starts with
/// a letter and is none of the names the game puts before the mod's file.
fn shader_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 64
        && !["horizon_", "pipeline_", "Pipeline"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        && name != "frame"
}

/// What `owner` added to `pipelines` in `register_render_pipelines`, checked as it returns: a
/// pipeline outside the mod's namespaces or whose id an earlier registration took is logged
/// with the mod and dropped.
pub(crate) fn validate_render_pipelines(
    owner: &str,
    previous: &[RenderPipeline],
    pipelines: &mut Vec<RenderPipeline>,
) {
    validate_in(owner, previous, pipelines, &|namespace| {
        crate::parts::owns_namespace(owner, namespace)
    });
}

fn validate_in(
    owner: &str,
    previous: &[RenderPipeline],
    pipelines: &mut Vec<RenderPipeline>,
    owns: &dyn Fn(&str) -> bool,
) {
    // A mod registers its own pipelines; it cannot change the state of an earlier mod's
    // draws. As on the Wasm boundary, only an intact prefix can be followed by additions.
    if !pipelines.starts_with(previous) {
        log::warn!("register_render_pipelines: mod {owner} changed earlier registrations");
        previous.clone_into(pipelines);
        return;
    }
    let added = pipelines.split_off(previous.len());
    for mut pipeline in added {
        let refusal = if !owns(pipeline.id.namespace()) {
            Some("its id is outside the mod's namespaces".to_owned())
        } else if pipelines.iter().any(|kept| kept.id == pipeline.id) {
            Some("an earlier registration has that id".to_owned())
        } else if pipeline.depth_write && pipeline.depth == WorldDepth::ThroughWalls {
            Some("it writes depth but draws through walls".to_owned())
        } else if let Err(reason) = pipeline.validate_defines() {
            Some(reason)
        } else {
            let held: u64 = pipelines
                .iter()
                .filter(|kept| kept.owner == owner)
                .flat_map(|kept| &kept.buffers)
                .map(|b| u64::from(b.size))
                .sum();
            buffers_refusal(&pipeline, held).map(str::to_owned)
        };
        match refusal {
            Some(reason) => log::warn!(
                "register_render_pipelines: mod {owner}: pipeline {} refused: {reason}",
                pipeline.id
            ),
            None => {
                pipeline.owner = owner.to_owned();
                pipelines.push(pipeline);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(id: &str) -> RenderPipeline {
        let id = Identifier::parse(id).unwrap();
        RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
    }
    fn ids(pipelines: &[RenderPipeline]) -> Vec<String> {
        pipelines.iter().map(|p| p.id.to_string()).collect()
    }

    #[test]
    fn a_mod_keeps_only_new_pipelines_in_its_own_namespace() {
        let previous = vec![pipeline("other:glow")];
        let mut pipelines = previous.clone();
        pipelines.extend([
            pipeline("mine:glow"),
            pipeline("other:beam"),
            pipeline("mine:glow"),
            pipeline("mine:beam"),
        ]);
        validate_in("owning_mod", &previous, &mut pipelines, &|namespace| {
            namespace == "mine"
        });
        assert_eq!(ids(&pipelines), ["other:glow", "mine:glow", "mine:beam"]);
        assert_eq!(pipelines[1].owner(), "owning_mod");
    }

    #[test]
    fn a_mod_cannot_take_an_id_registered_before_it() {
        let previous = vec![pipeline("shared:glow")];
        let mut pipelines = previous.clone();
        pipelines.push(pipeline("shared:glow"));
        validate_in("late", &previous, &mut pipelines, &|_| true);
        assert_eq!(pipelines, previous);
    }

    #[test]
    fn a_later_registration_cannot_replace_another_mods_depth_bias() {
        let previous =
            vec![pipeline("first:decal").depth_bias(PipelineDepthBias::new(-1., -10).unwrap())];
        let mut pipelines = previous.clone();
        pipelines[0].depth_bias = None;
        pipelines.push(pipeline("late:decal"));
        validate_in("late", &previous, &mut pipelines, &|_| true);
        assert_eq!(pipelines, previous);
    }

    /// A pipeline that writes depth tests it: one registered to draw through walls is refused.
    #[test]
    fn a_depth_writing_pipeline_must_test_depth() {
        let through = |id: &str| {
            let id = Identifier::parse(id).unwrap();
            RenderPipeline::new(
                id.clone(),
                id,
                PipelineBlend::Translucent,
                WorldDepth::ThroughWalls,
            )
        };
        let mut pipelines = vec![
            pipeline("mine:surface").writes_depth(),
            through("mine:walls").writes_depth(),
            through("mine:plain"),
        ];
        validate_in("mine", &[], &mut pipelines, &|_| true);
        assert_eq!(ids(&pipelines), ["mine:surface", "mine:plain"]);
        assert!(pipelines[0].depth_write);
    }

    /// A pipeline's buffers are refused with the pipeline unless each is 16 bytes to 16 MiB in
    /// steps of 16, there are at most 4, each has a name of its own the shader can use, and the
    /// mod's buffers come to no more than 64 MiB.
    #[test]
    fn a_pipelines_buffers_must_keep_to_the_limits() {
        let with = |id: &str, buffers: &[(&str, u32)]| {
            buffers
                .iter()
                .fold(pipeline(id), |p, (name, size)| p.reads_buffer(name, *size))
        };
        let mut pipelines = vec![
            with("mine:ok", &[("blasts", 256), ("grid_2", 16 << 20)]),
            with("mine:odd", &[("blasts", 100)]),
            with("mine:empty", &[("blasts", 0)]),
            with("mine:huge", &[("blasts", (16 << 20) + 16)]),
            with(
                "mine:many",
                &[("a", 16), ("b", 16), ("c", 16), ("d", 16), ("e", 16)],
            ),
            with("mine:twice", &[("a", 16), ("a", 16)]),
            with("mine:games", &[("horizon_view", 16)]),
            with("mine:prelude", &[("pipeline_data", 16)]),
            with("mine:frame", &[("frame", 16)]),
            with("mine:digit", &[("1st", 16)]),
            with("mine:space", &[("my data", 16)]),
        ];
        validate_in("mine", &[], &mut pipelines, &|_| true);
        assert_eq!(ids(&pipelines), ["mine:ok"]);

        // 64 MiB for the mod: the fifth 16 MiB buffer is refused, another mod's still fits.
        let previous = vec![with("other:big", &[("data", 16 << 20)])];
        let mut big = previous.clone();
        big.extend((0..5).map(|i| with(&format!("mine:b{i}"), &[("data", 16 << 20)])));
        validate_in("mine", &previous, &mut big, &|_| true);
        assert_eq!(
            ids(&big),
            ["other:big", "mine:b0", "mine:b1", "mine:b2", "mine:b3"]
        );
    }

    #[test]
    fn a_mod_can_register_more_than_vanillas_pipeline_count() {
        let mut pipelines: Vec<_> = (0..131).map(|i| pipeline(&format!("mine:p{i}"))).collect();
        validate_in("mine", &[], &mut pipelines, &|_| true);
        assert_eq!(pipelines.len(), 131);
        assert_eq!(pipelines.last().unwrap().id.to_string(), "mine:p130");

        let previous = pipelines.clone();
        pipelines.push(pipeline("next:glow"));
        validate_in("next", &previous, &mut pipelines, &|_| true);
        assert_eq!(pipelines.len(), 132);
    }

    #[test]
    fn depth_bias_refuses_nonfinite_slopes_and_unnegatable_units_on_both_boundaries() {
        use crate::wire::revision_tests::{bytes, read};
        use crate::wire::{REVISION, WireError};

        for (factor, units) in [
            (f32::NAN, 1),
            (f32::INFINITY, 0),
            (f32::NEG_INFINITY, -1),
            (1., i32::MIN),
        ] {
            assert!(PipelineDepthBias::new(factor, units).is_none());
            let raw = bytes(&(factor, units), REVISION).unwrap();
            assert!(matches!(
                read::<PipelineDepthBias>(&raw, REVISION),
                Err(WireError::Invalid(_))
            ));
        }
    }

    #[test]
    fn geometry_class_defaults_and_pack_binding_overrides() {
        let base = pipeline("mine:terrain").geometry_class(PipelineGeometryClass::Terrain);
        assert_eq!(
            base.effective_pack_programs(),
            vec![
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic"
            ]
        );
        assert_eq!(
            base.effective_pack_slot(),
            PackPassSlot::AfterOpaqueGbuffers
        );

        let bound = base.pack_binding(
            PackBinding::new()
                .programs(vec!["gbuffers_custom".into(), "gbuffers_terrain".into()])
                .slot(PackPassSlot::AfterWeather),
        );
        assert_eq!(
            bound.effective_pack_programs(),
            vec!["gbuffers_custom", "gbuffers_terrain"]
        );
        assert_eq!(bound.effective_pack_slot(), PackPassSlot::AfterWeather);
        assert!(PackPassSlot::Shadow < PackPassSlot::AfterSky);
        assert!(PackPassSlot::AfterOpaqueGbuffers < PackPassSlot::AfterTranslucentGbuffers);
    }

    #[test]
    fn pack_binding_syntax_validation_rejects_unsafe_inputs() {
        let valid = PackBinding::new()
            .programs(vec!["gbuffers_mod_water".into()])
            .define("MOD_FEATURE", "1")
            .depth_target(PackDepthTarget::new("mod_aux", "modAuxDepth", true))
            .uniform(
                PackUniformDecl::new("modTime", PackUniformType::Float)
                    .with_previous("prevModTime"),
            )
            .glsl_input(PackGlslInput::new(
                "vec4 custom_v;",
                "custom_v = vec4(1.0);",
            ));
        assert!(valid.validate_syntax().is_ok());

        assert_eq!(
            PackBinding::new()
                .programs(vec!["../escape".into()])
                .validate_syntax(),
            Err(PackBindingError::ProgramName("../escape".into()))
        );
        assert_eq!(
            PackBinding::new()
                .define("gl_Reserved", "1")
                .validate_syntax(),
            Err(PackBindingError::DefineName("gl_Reserved".into()))
        );
        assert_eq!(
            PackBinding::new()
                .define("OK", "1\n#define BAD")
                .validate_syntax(),
            Err(PackBindingError::DefineValue("OK".into()))
        );
        assert_eq!(
            PackBinding::new()
                .define("OK", "1 // comment")
                .validate_syntax(),
            Err(PackBindingError::DefineValue("OK".into()))
        );
        assert_eq!(
            PackBinding::new()
                .depth_target(PackDepthTarget::new("bad id", "okSampler", true))
                .validate_syntax(),
            Err(PackBindingError::DepthTargetId("bad id".into()))
        );
        assert_eq!(
            PackBinding::new()
                .uniform(PackUniformDecl::new("u", PackUniformType::Float).with_previous("u"))
                .validate_syntax(),
            Err(PackBindingError::PreviousSameName("u".into()))
        );
        let bad_previous = PackBinding::new()
            .uniform(PackUniformDecl::new("u", PackUniformType::Float).with_previous("bad-name"))
            .validate_syntax()
            .unwrap_err();
        assert_eq!(
            bad_previous,
            PackBindingError::PreviousName("bad-name".into())
        );
        assert_eq!(
            bad_previous.to_string(),
            "invalid pack previous uniform name `bad-name`"
        );
        assert_eq!(
            PackBinding::new()
                .glsl_input(PackGlslInput::new("#version 450\n", ""))
                .validate_syntax(),
            Err(PackBindingError::GlslVersion("declarations"))
        );
        assert_eq!(
            PackUniformValue::Vec3([1.0, 2.0, 3.0]).ty(),
            PackUniformType::Vec3
        );
    }

    #[test]
    fn glsl_defines_are_validated_at_registration() {
        let good = pipeline("mine:good")
            .vertex_shader(Identifier::parse("mine:good").unwrap())
            .define("USE_PULSE")
            .define_value("STRENGTH", "2.0");
        assert_eq!(good.validate_defines(), Ok(()));

        let wgsl_with_define = pipeline("mine:wgsl_define").define("USE_PULSE");
        assert!(wgsl_with_define.validate_defines().is_err());

        let bad_name = pipeline("mine:bad_name")
            .vertex_shader(Identifier::parse("mine:bad_name").unwrap())
            .define("1INVALID");
        assert!(bad_name.validate_defines().is_err());

        let bad_value = pipeline("mine:bad_value")
            .vertex_shader(Identifier::parse("mine:bad_value").unwrap())
            .define_value("OK", "1\n#define INJECTED");
        assert!(bad_value.validate_defines().is_err());

        let mut pipelines = vec![good, wgsl_with_define, bad_name, bad_value];
        validate_in("mine", &[], &mut pipelines, &|ns| ns == "mine");
        assert_eq!(ids(&pipelines), ["mine:good"]);
    }
}
