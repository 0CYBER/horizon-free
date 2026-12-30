//! HDR output (Horizon setting, off by default): the world is drawn as light into a float
//! frame, in vanilla's gamma space, the HUD on a layer of its own, and the last pass
//! (`hdr.wgsl`) writes the picture to an HDR10 or scRGB swapchain at the player's paper white.
//! Under a `shaders/` pack the frame is the pack's 8-bit SDR picture, shown at paper white.
//!
//! On the float frame Horizon's world light is the same on every display (hdr_look.wgsl: its
//! tiers, up to its scene peak), and the tone curve alone fits it to the display's peak
//! (docs/design/hdr-linear-light.md, step 6a). Lit surfaces get no gain: diffuse white stays at
//! paper white, and HDR's range above it is the light sources' and the sun's. The sun's disc
//! alone follows the display past the scene's peak (`HDR_SUN_CAP`).

/// The swapchain HDR output presents to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Output {
    /// HDR10: 10-bit BT.2020 with the PQ curve, the display's own signal.
    Pq,
    /// scRGB: linear 16-bit float, BT.709 primaries, 1.0 = 80 nits (on Wayland, mostly the
    /// compositor's reference white: `surface_scale`).
    ScRgb,
}

/// Horizon's nits in the surface's for `output`: 1, but 80 / 203 for scRGB on a surface whose
/// reference white is 80 nits (`reference_80`), which the compositor shows at its own white,
/// Horizon's 203 nits (`gfx::reported`). The HDR metadata's nits are on that scale too.
pub fn surface_scale(output: Output, reference_80: bool) -> f32 {
    if output == Output::ScRgb && reference_80 {
        80.0 / 203.0
    } else {
        1.0
    }
}

/// Whether the Vulkan driver (the adapter's PCI `vendor` and `driver` name) leaves a Wayland scRGB
/// swapchain at wp_color_manager_v1's default reference white, 80 nits. Mesa (NVK included)
/// describes it as sRGB primaries with the linear transfer function and sets no luminances, so the
/// protocol's default reference of 80 applies; NVIDIA's own driver declares luminances 0..80 with
/// reference 203, which is Horizon's scale already.
pub fn scrgb_reference_80(vendor: u32, driver: &str) -> bool {
    !(vendor == 0x10de && driver == "NVIDIA")
}

/// The CIE 1931 xy chromaticities of a red, green and blue primary.
pub type Primaries = [[f32; 2]; 3];
/// A linear RGB to RGB matrix, columns first (WGSL's `mat3x3<f32>`): column `i` is where
/// channel `i` alone goes.
pub type Matrix = [[f32; 3]; 3];
const BT709: Primaries = [[0.640, 0.330], [0.300, 0.600], [0.150, 0.060]];
const BT2020: Primaries = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]];
const DISPLAY_P3: Primaries = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]];
/// Every colour here keeps D65 as white, whatever white point the display reports.
const D65: [f64; 2] = [0.3127, 0.3290];

/// Reported primaries as the display reading keeps them: `None` for a coordinate that isn't a
/// number, which would also never compare equal to the next reading.
pub(super) fn reported_primaries(p: Primaries) -> Option<Primaries> {
    p.as_flattened().iter().all(|c| c.is_finite()).then_some(p)
}

/// The primaries Color Boost stretches toward on a display that `reported` its own: those, or
/// Display P3 where none were reported, all are zero, or they don't hold BT.709's (nothing
/// would be stretched toward the display then, only away from it). Each one outside BT.2020
/// is moved onto BT.2020's edge, so the stretch never goes past it: Display P3's red too,
/// which lies a hair outside.
pub fn boost_target(reported: Option<Primaries>) -> Primaries {
    let clamp = |p: Primaries| p.map(|p| onto_triangle(p, BT2020));
    reported
        .filter(|p| p.as_flattened().iter().any(|&c| c != 0.0))
        .map(clamp)
        .filter(|clamped| BT709.iter().all(|&p| inside(p, *clamped, 2e-3)))
        .unwrap_or_else(|| clamp(DISPLAY_P3))
}

/// Whether `p` lies in `triangle`, or within `slack` of it (a quantised report of Display P3
/// holds BT.709's blue a hair outside). A triangle with no area holds nothing.
fn inside(p: [f32; 2], triangle: Primaries, slack: f32) -> bool {
    let cross = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let area = cross(triangle[0], triangle[1], triangle[2]);
    if area.abs() < 1e-6 {
        return false;
    }
    (0..3).all(|i| {
        let (a, b) = (triangle[i], triangle[(i + 1) % 3]);
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        cross(a, b, p) * area.signum() / length >= -slack
    })
}

/// `p`, or outside `triangle` the nearest point on its edges.
fn onto_triangle(p: [f32; 2], triangle: Primaries) -> [f32; 2] {
    if inside(p, triangle, 0.0) {
        return p;
    }
    let nearest = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        [a[0] + t * dx, a[1] + t * dy]
    };
    (0..3)
        .map(|i| nearest(triangle[i], triangle[(i + 1) % 3]))
        .min_by(|a, b| {
            let d = |q: &[f32; 2]| (q[0] - p[0]).hypot(q[1] - p[1]);
            d(a).total_cmp(&d(b))
        })
        .unwrap_or(p)
}

/// HDR output's linear BT.709 to BT.2020 with Color Boost `boost` (0..=1) toward `target`
/// (`boost_target`): `None` at 0, where the shader keeps its exact constant.
pub fn gamut(boost: f32, target: Primaries) -> Option<Matrix> {
    (boost > 0.0).then(|| stretched_to_bt2020(boost.min(1.0), target))
}

/// Linear RGB in BT.709's primaries, each moved `boost` of the way toward `target`'s, D65
/// white kept, to BT.2020: RGB to XYZ by those primaries, then XYZ to BT.2020.
fn stretched_to_bt2020(boost: f32, target: Primaries) -> Matrix {
    let s = f64::from(boost);
    let stretched: [[f64; 2]; 3] = std::array::from_fn(|i| {
        std::array::from_fn(|c| {
            let from = f64::from(BT709[i][c]);
            from + s * (f64::from(target[i][c]) - from)
        })
    });
    let bt2020 = BT2020.map(|p| p.map(f64::from));
    let m = mul(inverse(rgb_to_xyz(bt2020)), rgb_to_xyz(stretched));
    // Rows here; the shader takes columns.
    std::array::from_fn(|col| std::array::from_fn(|row| m[row][col] as f32))
}

/// The RGB to XYZ matrix (rows) of `primaries` with D65 white: each primary's XYZ at Y = 1,
/// scaled so that RGB 1, 1, 1 is D65 at Y = 1.
fn rgb_to_xyz(primaries: [[f64; 2]; 3]) -> [[f64; 3]; 3] {
    let xyz = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
    let columns = primaries.map(xyz);
    let p: [[f64; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| columns[c][r]));
    let white = xyz(D65);
    let inv = inverse(p);
    let scale: [f64; 3] =
        std::array::from_fn(|r| (0..3).map(|c| inv[r][c] * white[c]).sum::<f64>());
    std::array::from_fn(|r| std::array::from_fn(|c| p[r][c] * scale[c]))
}

fn mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn inverse(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    // The adjugate is the cofactors transposed.
    std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det))
}

impl Output {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pq => "HDR10 (PQ)",
            Self::ScRgb => "scRGB",
        }
    }
    pub fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Pq => wgpu::TextureFormat::Rgb10a2Unorm,
            Self::ScRgb => wgpu::TextureFormat::Rgba16Float,
        }
    }
    pub fn color_space(self) -> wgpu::SurfaceColorSpace {
        match self {
            Self::Pq => wgpu::SurfaceColorSpace::Bt2100Pq,
            Self::ScRgb => wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
        }
    }
    fn space(self) -> wgpu::SurfaceColorSpaces {
        match self {
            Self::Pq => wgpu::SurfaceColorSpaces::BT2100_PQ,
            Self::ScRgb => wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR,
        }
    }
}

/// `HORIZON_HDR_OUTPUT`'s names, in order of preference.
const NAMES: [(Output, &str); 2] = [(Output::Pq, "pq"), (Output::ScRgb, "scrgb")];

/// The HDR output `caps` can present: HDR10 where offered, else scRGB.
/// `HORIZON_HDR_OUTPUT=pq` or `scrgb` allows only that one.
pub fn output(caps: &wgpu::SurfaceCapabilities) -> Option<Output> {
    pick(caps, std::env::var("HORIZON_HDR_OUTPUT").ok().as_deref())
}
fn pick(caps: &wgpu::SurfaceCapabilities, only: Option<&str>) -> Option<Output> {
    NAMES
        .into_iter()
        .filter(|(_, name)| only.is_none_or(|o| o == *name))
        .map(|(output, _)| output)
        .find(|o| caps.color_spaces(o.format()).contains(o.space()))
}
/// The HDR output an offscreen renderer (`--offscreen`) offers: it has no display to ask, so
/// only the one `HORIZON_HDR_OUTPUT` names, for HDR screenshots without an HDR display.
pub fn offscreen_output() -> Option<Output> {
    named(std::env::var("HORIZON_HDR_OUTPUT").ok().as_deref())
}
/// What an offscreen renderer's display reports: nothing, or for a test of Auto without an
/// HDR display, the system's HDR as the file `HORIZON_HDR_DISPLAY` names says it now (`on` or
/// `off`), read at each poll as the system is.
pub(super) fn offscreen_display() -> super::DisplayReading {
    let said =
        std::env::var_os("HORIZON_HDR_DISPLAY").and_then(|file| std::fs::read_to_string(file).ok());
    super::DisplayReading {
        luminance: None,
        primaries: None,
        hdr: match said.as_deref().map(str::trim) {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        },
        compositor: false,
    }
}
fn named(name: Option<&str>) -> Option<Output> {
    NAMES
        .into_iter()
        .find(|(_, n)| name == Some(*n))
        .map(|(output, _)| output)
}

struct LayeredSide {
    frame_view: wgpu::TextureView,
    tonemap: wgpu::BindGroup,
    keep: wgpu::BindGroup,
    composite: wgpu::BindGroup,
    present: wgpu::BindGroup,
}

enum Bindings {
    Plain(wgpu::BindGroup),
    Layered {
        /// The other frame texture (`Targets::frame` is always the active one).
        /// `tonemap` swaps `frame` with `world` and flips `parity`.
        world: wgpu::Texture,
        /// Per-parity prebuilt views and bind groups; index `parity` matches `(frame, world)`.
        sides: [LayeredSide; 2],
        parity: usize,
    },
}

struct Targets {
    size: [u32; 2],
    frame: wgpu::Texture,
    coverage: Option<wgpu::Texture>,
    /// The layered frame's HUD target: what the HUD draws on.
    hud: Option<wgpu::Texture>,
    bindings: Bindings,
}

impl Targets {
    fn present_group(&self) -> &wgpu::BindGroup {
        match &self.bindings {
            Bindings::Plain(group) => group,
            Bindings::Layered { sides, parity, .. } => &sides[*parity].present,
        }
    }
}

/// The float frame with HUD coverage (`hud_coverage::supported`, docs/design/hdr-linear-light.md
/// "The HUD and menus"): the default world draws write light directly; the tone curve eases
/// it into the peak after the post effects (`tonemap`); the
/// camera overlays draw on that light; the HUD draws on a target of its own,
/// the world clipped to white (`hud_backdrop`); and the last pass composites the HUD over the
/// world's light by its coverage (`fs_hdr_layered`), as the menu blur does before it blurs
/// (`composite`).
struct Layered {
    tonemap: (wgpu::BindGroupLayout, wgpu::RenderPipeline),
    keep: (wgpu::BindGroupLayout, wgpu::RenderPipeline),
    composite: (wgpu::BindGroupLayout, wgpu::RenderPipeline),
    /// Compiled only when a screenshot needs it, for its readback format and HUD mode.
    screenshot: Option<(wgpu::TextureFormat, bool, bool, wgpu::RenderPipeline)>,
    /// What `tonemap` and `composite` read, written before they run (`begin`).
    params: wgpu::Buffer,
}

/// The look's scene peak and its sun's cap, in multiples of paper white, as the tests expect
/// them of the shaders (hdr_look.wgsl `HDR_SCENE_PEAK`, `HDR_SUN_CAP`): the renderer itself
/// reads neither.
#[cfg(test)]
pub const SCENE_PEAK: f32 = 1000.0 / 203.0;
#[cfg(test)]
pub const SUN_CAP: f32 = 2000.0 / 203.0;

/// Which pixels of a light source's sprite may shine (`hdr_stats.wgsl`), as a fraction of
/// the way from its darkest to its brightest opaque pixel: `parts` for one whose bright parts
/// shine (a torch's flame, not its handle), `whole` for one that shines all over
/// (`mesher::WHOLE`). The tier windows still decide how much.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Masks {
    pub parts: f32,
    pub whole: f32,
}
pub const MASKS: Masks = Masks {
    parts: 0.32,
    whole: 0.0,
};
/// A step of HDR calibration (`crate::hdr_calibration`): its test picture is drawn in nits
/// above the controls instead of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calibration {
    /// 1 black level, 2 peak brightness, 3 paper white.
    pub step: u32,
    /// The slider's value, in nits.
    pub nits: f32,
    /// Where the controls start, as a share of the height.
    pub band: f32,
}

pub struct Hdr {
    layout: wgpu::BindGroupLayout,
    /// Horizon's logo as a 1-bit mask, for calibration's test pictures.
    logo: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    /// The same pass drawing HDR10 for a screenshot (`capture`), with its own parameters,
    /// so it can differ from the swapchain's in one frame, and without the swapchain's dither:
    /// a screenshot keeps the exact codes.
    capture_pipeline: wgpu::RenderPipeline,
    capture_params: wgpu::Buffer,
    pub output: Output,
    /// The frame's format: what every other pipeline draws in.
    format: wgpu::TextureFormat,
    targets: Option<Targets>,
    /// `HORIZON_HDR_DEBUG=1`: grey what isn't expanded, tint what is magenta.
    debug: bool,
    layered: Option<Layered>,
    /// Paper white and peak brightness, in nits.
    pub paper_white: f32,
    pub peak: f32,
    /// The display's black level, in nits: shadows are lifted onto it (`hdr.wgsl`).
    pub black: f32,
    /// The HUD and menus' brightness, as a share of paper white: above 1 brighter than it.
    pub ui: f32,
    /// Which pixels of a light source shine (`Masks`).
    pub masks: Masks,
    /// HDR lighting, whether Horizon lifts this frame's world: off under a Horizon shader pack
    /// that draws, while a `shaders/` pack's post or material stage runs (the pack's own),
    /// and with the Vanilla look (`look` off).
    pub lighting: bool,
    /// The Look setting, on for Horizon's: off (Vanilla), nothing in the world is lifted, light
    /// sources and the sun included, so the picture is SDR's on the HDR canvas.
    pub look: bool,
    /// Calibration's test picture while it runs.
    pub calibration: Option<Calibration>,
    /// An scRGB surface's reference white is 80 nits, the compositor's white (`surface_scale`):
    /// on Wayland, but for NVIDIA's own driver (`scrgb_reference_80`).
    pub reference_80: bool,
    /// Color Boost's BT.709 to BT.2020 (`gamut`) for the whole picture HDR output writes, the
    /// HDR screenshot included; `None` shows the colours exactly. Calibration's test pictures
    /// never take it.
    pub gamut: Option<Matrix>,
}

/// hdr.wgsl's `Params` in floats: 7 scalars and a pad, `calibration`, `gamut`'s three columns
/// of 16 bytes each, and `boost` padded to the struct's 16-byte alignment.
const PARAMS: usize = 28;

/// `Params`' last 16 floats, from `gamut` on: its columns, each padded to 16 bytes, and
/// `boost`, 1 with a matrix, 0 without.
fn gamut_params(gamut: Option<Matrix>) -> [f32; 16] {
    let mut floats = [0.0; 16];
    if let Some(gamut) = gamut {
        for (i, column) in gamut.iter().enumerate() {
            floats[4 * i..][..3].copy_from_slice(column);
        }
        floats[12] = 1.0;
    }
    floats
}

pub(super) fn shader() -> String {
    super::wgsl_prefix::HDR_LIGHT.to_owned() + include_str!("../hdr.wgsl")
}

impl Hdr {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        output: Output,
        coverage: bool,
    ) -> Self {
        let debug = std::env::var("HORIZON_HDR_DEBUG").ok();
        Self::with_debug(device, queue, format, output, coverage, debug.as_deref())
    }

    fn with_debug(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        output: Output,
        coverage: bool,
        debug: Option<&str>,
    ) -> Self {
        let coverage_debug = coverage && debug == Some("coverage");
        // The layered frame's last pass, else the one over a `shaders/` pack's picture.
        let entry_point = if coverage { "fs_hdr_layered" } else { "fs_hdr" };
        let mut source = shader();
        if coverage_debug {
            // The debug view wraps the last pass as it is, so the picture under the tint is
            // exactly the one without it.
            let entry = format!(
                "@fragment fn {entry_point}(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32>"
            );
            assert!(
                source.contains(&entry),
                "hdr.wgsl's {entry_point} changed its signature"
            );
            source = source.replace(&entry, "fn picture_hdr(pos: vec4<f32>) -> vec4<f32>");
            source.push_str(&entry);
            source.push_str(
                r#" {
    let picture = picture_hdr(pos);
    let c = textureLoad(coverage, vec2<i32>(pos.xy), 0).r;
    // Magenta at paper white, in the output's own encoding.
    let paper = vec3(params.paper, 0.0, params.paper);
    let magenta = select(paper, pq(BT709_TO_BT2020 * paper * 80.0), params.pq > 0.5);
    return vec4(mix(picture.rgb, magenta, c), picture.a);
}
"#,
            );
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon HDR"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        // hdr.wgsl's bindings: the textures at `textures`, and its `Params` at 2 if `params`.
        let layout = |label, textures: &[u32], params: bool| {
            let texture = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let mut entries: Vec<_> = textures.iter().map(|&b| texture(b)).collect();
            if params {
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                });
            }
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        // One full-screen pass of hdr.wgsl's `entry` into `format`, reading `layout`; `dither`
        // for the last pass into the HDR10 swapchain (`pq_dither`).
        let pass = |label, layout: &wgpu::BindGroupLayout, entry, format, dither: bool| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                ..Default::default()
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_hdr"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("pq_dither", f64::from(u8::from(dither)))],
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let layout_bindings: &[u32] = if coverage { &[0, 3, 4, 5] } else { &[0, 3] };
        let display = layout("Horizon HDR bindings", layout_bindings, true);
        let pipeline_for =
            |format, dither| pass("Horizon HDR", &display, entry_point, format, dither);
        let params = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Horizon HDR parameters"),
                size: std::mem::size_of::<[f32; PARAMS]>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let layered = coverage.then(|| {
            let with = |label, textures: &[u32], params, entry, format| {
                let layout = layout(label, textures, params);
                let pipeline = pass(label, &layout, entry, format, false);
                (layout, pipeline)
            };
            let hud = super::hud_coverage::HUD_FORMAT;
            Layered {
                tonemap: with("Horizon HDR tone curve", &[1], true, "fs_tonemap", format),
                keep: with("Horizon HDR HUD backdrop", &[0], false, "fs_keep", hud),
                composite: with(
                    "Horizon HDR composite",
                    &[0, 4, 5],
                    true,
                    "fs_composite",
                    format,
                ),
                screenshot: None,
                params: params(),
            }
        });
        Self {
            logo: logo_mask(device, queue),
            pipeline: pipeline_for(output.format(), output == Output::Pq),
            capture_pipeline: pipeline_for(Output::Pq.format(), false),
            layout: display,
            params: params(),
            capture_params: params(),
            output,
            format,
            targets: None,
            debug: debug == Some("1"),
            layered,
            paper_white: 200.0,
            peak: 1000.0,
            black: 0.0,
            ui: 1.0,
            masks: MASKS,
            lighting: true,
            look: true,
            calibration: None,
            reference_80: false,
            gamut: None,
        }
    }

    /// The same HDR output presenting `output` instead (`output_apply`): the same frame and
    /// HUD layer, and the player's tuning as it is (the look, the world's lighting, the UI
    /// brightness, Color Boost, the masks, the debug view, calibration and the luminance). Its
    /// targets are made again on the next frame.
    pub fn retargeted(&self, device: &wgpu::Device, queue: &wgpu::Queue, output: Output) -> Self {
        Self {
            debug: self.debug,
            paper_white: self.paper_white,
            peak: self.peak,
            black: self.black,
            ui: self.ui,
            masks: self.masks,
            lighting: self.lighting,
            look: self.look,
            calibration: self.calibration,
            reference_80: self.reference_80,
            gamut: self.gamut,
            ..Self::new(device, queue, self.format, output, self.layered.is_some())
        }
    }

    /// The frame every pass draws into this frame, sized like the window.
    pub fn frame(&mut self, device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            self.targets = Some(self.targets_at(device, size));
        }
        self.targets.as_ref().unwrap().frame.clone()
    }

    /// Makes the window frame's targets at `size` where they are missing, the old ones let go
    /// first so a resize never holds both: `false` where there was no room for them (#13624),
    /// and nothing is kept then. The frame is skipped and this is tried again on the next.
    pub(super) fn ready(&mut self, device: &wgpu::Device, size: [u32; 2]) -> bool {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return true;
        }
        self.targets = None;
        self.targets =
            super::frame_targets::made(device, super::frame_targets::Kind::HdrFrame, || {
                self.targets_at(device, size)
            });
        self.targets.is_some()
    }

    fn targets_at(&self, device: &wgpu::Device, size: [u32; 2]) -> Targets {
        let texture = |label, format, usage| {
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
                usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let frame_usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        let frame = texture("Horizon HDR frame", self.format, frame_usage);
        let layered = self.layered.is_some();
        let world = layered.then(|| texture("Horizon HDR world", self.format, frame_usage));
        let coverage = layered.then(|| {
            texture(
                "HUD coverage",
                super::hud_coverage::FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            )
        });
        // 8-bit, so each HUD draw clips and rounds as on the frame with HDR off.
        let hud = layered.then(|| {
            texture(
                "HUD",
                super::hud_coverage::HUD_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            )
        });
        let bindings = match (
            self.layered.as_ref(),
            world,
            coverage.as_ref().zip(hud.as_ref()),
        ) {
            (Some(l), Some(world), Some((coverage, hud))) => {
                let view = |t: &wgpu::Texture| t.create_view(&Default::default());
                let (coverage, hud) = (view(coverage), view(hud));
                let views = [view(&frame), view(&world)];
                fn entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
                    wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    }
                }
                let params = wgpu::BindGroupEntry {
                    binding: 2,
                    resource: l.params.as_entire_binding(),
                };
                let group = |layout, entries: &[wgpu::BindGroupEntry]| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Horizon HDR layered bindings"),
                        layout,
                        entries,
                    })
                };
                let side = |active: &wgpu::TextureView, previous: &wgpu::TextureView| LayeredSide {
                    frame_view: active.clone(),
                    tonemap: group(&l.tonemap.0, &[entry(1, previous), params.clone()]),
                    keep: group(&l.keep.0, &[entry(0, active)]),
                    composite: group(
                        &l.composite.0,
                        &[
                            entry(0, active),
                            params.clone(),
                            entry(4, &coverage),
                            entry(5, &hud),
                        ],
                    ),
                    present: self.group_views(
                        device,
                        active,
                        Some((&coverage, &hud)),
                        &self.params,
                    ),
                };
                Bindings::Layered {
                    world,
                    sides: [side(&views[0], &views[1]), side(&views[1], &views[0])],
                    parity: 0,
                }
            }
            _ => Bindings::Plain(self.group(
                device,
                &frame,
                coverage.as_ref(),
                hud.as_ref(),
                &self.params,
            )),
        };
        Targets {
            size,
            frame,
            coverage,
            hud,
            bindings,
        }
    }

    /// Lets the targets go, a scaled screenshot's: the next `frame` makes them again.
    pub fn release_targets(&mut self) {
        self.targets = None;
    }

    /// The float frame with HUD coverage (`Layered`).
    pub fn layered(&self) -> bool {
        self.layered.is_some()
    }

    /// The layered frame's HUD target, which the HUD and menus draw on instead of the frame
    /// once `hud_backdrop` made it.
    pub fn hud(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref()?.hud.as_ref()
    }

    /// The layered frame's SDR screenshot, directly in the readback's texture; the icon
    /// maps only the world. Light above white keeps its hue; where Horizon lifted nothing
    /// (`lighting` off: the Vanilla look, or under a shader pack) each channel clips as SDR's
    /// does. Neither the display's targets nor its parameters are changed.
    pub fn sdr_screenshot(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        format: wgpu::TextureFormat,
        world_only: bool,
    ) -> Option<wgpu::Texture> {
        let keeps_hue = self.lighting;
        let (l, t) = (self.layered.as_mut()?, self.targets.as_ref()?);
        if l.screenshot
            .as_ref()
            .is_none_or(|(f, w, s, _)| (*f, *w, *s) != (format, world_only, keeps_hue))
        {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("HDR SDR screenshot"),
                source: wgpu::ShaderSource::Wgsl(shader().into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("HDR SDR screenshot"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_hdr"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_sdr_screenshot"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[
                            ("screenshot_world_only", f64::from(u8::from(world_only))),
                            ("screenshot_keeps_hue", f64::from(u8::from(keeps_hue))),
                        ],
                        ..Default::default()
                    },
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            l.screenshot = Some((format, world_only, keeps_hue, pipeline));
        }
        let pipeline = &l.screenshot.as_ref()?.3;
        let views = [
            (0, &t.frame),
            (4, t.coverage.as_ref()?),
            (5, t.hud.as_ref()?),
        ]
        .map(|(binding, texture)| (binding, texture.create_view(&Default::default())));
        let entries = views
            .each_ref()
            .map(|(binding, view)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HDR SDR screenshot"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: if world_only { &entries[..1] } else { &entries },
        });
        let copy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Horizon screenshot copy"),
            size: t.frame.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self::draw(
            encoder,
            pipeline,
            &group,
            &copy.create_view(&Default::default()),
            "HDR SDR screenshot",
            None,
        );
        Some(copy)
    }

    /// On the layered frame, before `tonemap` and `composite`: what they read, for a frame that
    /// drew a world (`world`) or not.
    #[cfg(test)]
    pub fn begin(&self, queue: &wgpu::Queue, world: bool) {
        if let Some(l) = &self.layered {
            queue.write_buffer(
                &l.params,
                0,
                bytemuck::cast_slice(&self.params(world, false)),
            );
        }
    }

    /// Like `begin`, staged through `uploads` so Linux's submit thread is not stalled.
    pub fn begin_staged(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        world: bool,
    ) {
        if let Some(l) = &self.layered {
            uploads.buffer(
                encoder,
                &l.params,
                0,
                bytemuck::cast_slice(&self.params(world, false)),
            );
        }
    }

    /// On the layered frame, after the post effects and before the camera overlays: the tone
    /// curve eases the light into the peak (`fs_tonemap`). Swaps the active frame with the
    /// offscreen ping-pong target instead of copying, returning the new active frame and its view.
    pub fn tonemap(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        let (Some(l), Some(t)) = (&self.layered, &mut self.targets) else {
            return None;
        };
        let Bindings::Layered {
            world,
            sides,
            parity,
        } = &mut t.bindings
        else {
            return None;
        };
        std::mem::swap(&mut t.frame, world);
        *parity ^= 1;
        let side = &sides[*parity];
        Self::draw(
            encoder,
            &l.tonemap.1,
            &side.tonemap,
            &side.frame_view,
            "HDR tone curve",
            timing,
        );
        Some((t.frame.clone(), side.frame_view.clone()))
    }

    /// On the layered frame: the picture so far (`fs_composite`), as the frame stores light,
    /// into `target`, for the menu blur to blur it and make it the world (`hud_backdrop` after).
    pub fn composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        if let (
            Some(l),
            Some(Targets {
                bindings: Bindings::Layered { sides, parity, .. },
                ..
            }),
        ) = (&self.layered, &self.targets)
        {
            Self::draw(
                encoder,
                &l.composite.1,
                &sides[*parity].composite,
                target,
                "HDR composite",
                timing,
            );
        }
    }

    pub fn coverage_view(&self) -> Option<wgpu::TextureView> {
        Some(
            self.targets
                .as_ref()?
                .coverage
                .as_ref()?
                .create_view(&Default::default()),
        )
    }

    /// The peak the HDR metadata gives: while calibration's peak step runs, PQ's own
    /// 10 000 nits, so a compositor that clips at the declared peak (KWin) lets the test
    /// patch through as bright as the display goes and the logo under it shows.
    pub fn declared_peak(&self) -> f32 {
        match self.calibration {
            Some(c) if c.step == 2 => 10_000.0,
            _ => self.peak,
        }
    }

    /// The HDR metadata's peak (`declared_peak`) and black level, in the surface's nits
    /// (`surface_scale`).
    pub fn metadata(&self) -> (f32, f32) {
        let scale = surface_scale(self.output, self.reference_80);
        (self.declared_peak() * scale, self.black * scale)
    }

    /// On the layered frame, which holds the world, the hand and the camera overlays as light:
    /// makes the HUD's backdrop from it, clipped to white, alpha 0 (`fs_keep`). The HUD and the
    /// menus draw on it from here on.
    pub fn hud_backdrop(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        if let (
            Some(l),
            Some(Targets {
                hud: Some(hud),
                bindings: Bindings::Layered { sides, parity, .. },
                ..
            }),
        ) = (&self.layered, &self.targets)
        {
            let view = hud.create_view(&Default::default());
            Self::draw(
                encoder,
                &l.keep.1,
                &sides[*parity].keep,
                &view,
                "HDR HUD backdrop",
                timing,
            );
        }
    }

    /// Writes the finished frame to the swapchain image `target`.
    #[cfg(test)]
    pub fn present(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Texture,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(t) = &self.targets else {
            return;
        };
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::cast_slice(&self.params(false, self.output == Output::Pq)),
        );
        let view = target.create_view(&Default::default());
        Self::draw(
            encoder,
            &self.pipeline,
            t.present_group(),
            &view,
            "HDR output",
            timing,
        );
    }

    /// Like `present`, staged through `uploads` so Linux's submit thread is not stalled.
    pub fn present_staged(
        &self,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Texture,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(t) = &self.targets else {
            return;
        };
        uploads.buffer(
            encoder,
            &self.params,
            0,
            bytemuck::cast_slice(&self.params(false, self.output == Output::Pq)),
        );
        let view = target.create_view(&Default::default());
        Self::draw(
            encoder,
            &self.pipeline,
            t.present_group(),
            &view,
            "HDR output",
            timing,
        );
    }

    /// The frame `present` writes, as HDR10 (BT.2020, PQ, 10 bits a channel) whatever
    /// the swapchain is, in a texture of its own for a screenshot (`Rgb10a2Unorm`).
    pub fn capture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Option<wgpu::Texture> {
        let t = self.targets.as_ref()?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Horizon HDR screenshot"),
            size: t.frame.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Output::Pq.format(),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let group = self.group(
            device,
            &t.frame,
            t.coverage.as_ref(),
            t.hud.as_ref(),
            &self.capture_params,
        );
        queue.write_buffer(
            &self.capture_params,
            0,
            bytemuck::cast_slice(&self.params(false, true)),
        );
        let view = texture.create_view(&Default::default());
        Self::draw(
            encoder,
            &self.capture_pipeline,
            &group,
            &view,
            "HDR output",
            None,
        );
        Some(texture)
    }

    fn group(
        &self,
        device: &wgpu::Device,
        frame: &wgpu::Texture,
        coverage: Option<&wgpu::Texture>,
        hud: Option<&wgpu::Texture>,
        params: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let frame = view(frame);
        let layered = coverage.zip(hud).map(|(c, h)| (view(c), view(h)));
        self.group_views(
            device,
            &frame,
            layered.as_ref().map(|(c, h)| (c, h)),
            params,
        )
    }

    fn group_views(
        &self,
        device: &wgpu::Device,
        frame: &wgpu::TextureView,
        layered: Option<(&wgpu::TextureView, &wgpu::TextureView)>,
        params: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        let texture = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let mut entries = vec![
            texture(0, frame),
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params.as_entire_binding(),
            },
            texture(3, &self.logo),
        ];
        if let Some((coverage, hud)) = layered {
            entries.extend([texture(4, coverage), texture(5, hud)]);
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Horizon HDR bindings"),
            layout: &self.layout,
            entries: &entries,
        })
    }

    /// The display's headroom: its peak over paper white, at least 1.
    fn headroom(&self) -> f32 {
        (self.peak / self.paper_white.max(1.0)).max(1.0)
    }

    /// What the world's writers read (`hdr_written`): the display's headroom, an unused lane,
    /// world/look and debug. The look's own numbers are the shaders' (hdr_look.wgsl), and of
    /// the display only the sun's disc reads the headroom, for its peak (`hdr_sun_peak`): the
    /// other writers leave the display to the tone curve.
    pub(super) fn draw_params(&self, world: bool) -> [f32; 4] {
        let shows = f32::from(u8::from(world && self.look));
        let debug = f32::from(u8::from(self.debug));
        [self.headroom(), 0.0, shows, debug]
    }

    /// hdr.wgsl's `Params`.
    fn params(&self, world: bool, pq: bool) -> [f32; PARAMS] {
        let paper = self.paper_white.max(1.0);
        // Only Horizon's lifted world is known to end at the look's scene peak; elsewhere (the
        // Vanilla look, a pack's own light, the title) the curve's source follows the display.
        let look = f32::from(u8::from(world && self.lighting));
        let c = self.calibration;
        let mut params = [0.0; PARAMS];
        params[..12].copy_from_slice(&[
            paper / 80.0,
            self.headroom(),
            f32::from(u8::from(pq)),
            self.black.clamp(0.0, paper),
            self.ui,
            look,
            if pq {
                1.0
            } else {
                surface_scale(self.output, self.reference_80)
            },
            // Pad `calibration` to its 16-byte alignment.
            0.0,
            c.map_or(0.0, |c| c.step as f32),
            c.map_or(0.0, |c| c.nits),
            c.map_or(0.0, |c| c.band),
            0.0,
        ]);
        params[12..].copy_from_slice(&gamut_params(self.gamut));
        params
    }

    /// One full-screen pass of `pipeline` into `view`.
    fn draw(
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
        view: &wgpu::TextureView,
        label: &'static str,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes: timing.and_then(|t| t.writes(label)),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The windows' icon (`window::set_icon_png`: Horizon's in the official game) as a 1-bit mask:
/// its white strokes, one colour with hard edges, are the logo; everything else is not. No icon
/// given: an empty mask.
fn logo_mask(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    use wgpu::util::DeviceExt;
    let (w, h, rgba) = horizon_client_input::window::icon_png()
        .and_then(|png| crate::hud::decode_bytes(png).ok())
        .unwrap_or((1, 1, vec![0; 4]));
    let mask: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            if p[3] > 128 && p[..3].iter().all(|&c| c > 200) {
                255
            } else {
                0
            }
        })
        .collect();
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("Horizon HDR calibration logo"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &mask,
        )
        .create_view(&Default::default())
}

#[cfg(test)]
#[path = "hdr_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "hdr_written_tests.rs"]
mod written_tests;

#[cfg(test)]
#[path = "hdr_dither_tests.rs"]
mod dither_tests;
