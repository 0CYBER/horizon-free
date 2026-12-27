//! Native-only renderer slot for external temporal upscalers (DLSS, XeSS, custom shaders).
//! Keeps `horizon-client-render` free of `unsafe` code and vendor SDK dependencies.
//!
//! Dispatched only when Horizon's TAA pass is active (not on the title screen, under `shaders/`
//! packs, or under native packs with neither `engine_resolve` nor `chain_resolve`). Listeners must only record GPU
//! work onto [`NativeUpscale::encoder`], or hand over buffers of their own with
//! [`NativeUpscale::insert`], and must not call `queue.submit` mid-frame.

use std::sync::OnceLock;

/// Per-frame inputs and output target handed to an external upscaler mod (`native_upscale`).
///
/// Under a pack with `[frame] antialiasing = "engine"`, `color` is the picture its last post pass
/// drew: linear light (`linear_light == true`, `Rgba16Float`), as `output` must be. It is what the
/// pack wrote, so a pixel may be negative, NaN or infinite; and it lines up with `depth` and the
/// motion, since such a pack's post passes must not move the picture. Otherwise
/// Horizon's TAA world target is gamma 2.2-encoded (`linear_light == false`), with `1.0` at
/// paper white and HDR highlights above `1.0` preserved when `color_format == Rgba16Float`
/// (`docs/hdr-passes.md` Rules 3 & 4). Pre-exposure is `exposure` (`1.0` baseline).
///
/// Listeners must encode commands into [`NativeUpscale::encoder`] without calling
/// `queue.submit` mid-frame.
#[non_exhaustive]
pub struct NativeUpscale<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    head: &'a mut Vec<wgpu::CommandBuffer>,
    /// The jittered low-resolution world colour texture (`render_size`, `color_format`).
    pub color: &'a wgpu::Texture,
    pub color_view: &'a wgpu::TextureView,
    /// The world's depth texture (`render_size`, `Depth32Float`, reversed-Z: `1.0` near, `0.0` far).
    pub depth: &'a wgpu::Texture,
    pub depth_view: &'a wgpu::TextureView,
    /// Dedicated output texture (`output_size`, `Rgba16Float`,
    /// `RENDER_ATTACHMENT | TEXTURE_BINDING | STORAGE_BINDING | COPY_SRC | COPY_DST`).
    /// Never aliases Horizon's internal TAA history buffers.
    pub output: &'a wgpu::Texture,
    pub output_view: &'a wgpu::TextureView,
    /// Format of `color`.
    pub color_format: wgpu::TextureFormat,
    /// Whether `color` and `output` are linear-light HDR (a pack's picture; `false` for Horizon's
    /// 2.2-encoded TAA world target; see `docs/hdr-passes.md` Rules 3 & 4).
    pub linear_light: bool,
    pub render_size: [u32; 2],
    pub output_size: [u32; 2],
    /// Sub-pixel jitter applied to this frame's projection, in clip space.
    pub jitter_clip: [f32; 2],
    /// The same sub-pixel jitter in rendered pixels (Y down).
    pub jitter_pixels: [f32; 2],
    /// Unjittered current clip space to previous clip space reprojection matrix.
    pub reproject: [[f32; 4]; 4],
    /// `true` when temporal history is invalid (camera cut, resize, or handoff).
    pub reset: bool,
    /// Monotonic jitter frame index.
    pub index: u32,
    /// Per-pixel motion at `render_size` (`Rgba16Float`): xy the top-left UV each surface had
    /// last frame less the one it has now, without the jitter (scale by `render_size` and flip
    /// y as the upscaler needs); z 1 on an entity; w 1 where nothing matches last frame. It
    /// follows moving entities, not the camera alone (`reproject`). `None` when no motion guide
    /// was drawn this frame.
    pub motion: Option<&'a wgpu::TextureView>,
    /// Pre-exposure scale (`1.0` baseline).
    pub exposure: f32,
    handled: bool,
    skip_sharpen: bool,
}

impl<'a> NativeUpscale<'a> {
    pub(crate) fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        encoder: &'a mut wgpu::CommandEncoder,
        head: &'a mut Vec<wgpu::CommandBuffer>,
        color: &'a wgpu::Texture,
        color_view: &'a wgpu::TextureView,
        depth: &'a wgpu::Texture,
        depth_view: &'a wgpu::TextureView,
        output: &'a wgpu::Texture,
        output_view: &'a wgpu::TextureView,
        color_format: wgpu::TextureFormat,
        linear_light: bool,
        render_size: [u32; 2],
        output_size: [u32; 2],
        jitter_clip: [f32; 2],
        jitter_pixels: [f32; 2],
        reproject: [[f32; 4]; 4],
        reset: bool,
        index: u32,
        motion: Option<&'a wgpu::TextureView>,
        exposure: f32,
    ) -> Self {
        Self {
            device,
            queue,
            encoder,
            head,
            color,
            color_view,
            depth,
            depth_view,
            output,
            output_view,
            color_format,
            linear_light,
            render_size,
            output_size,
            jitter_clip,
            jitter_pixels,
            reproject,
            reset,
            index,
            motion,
            exposure,
            handled: false,
            skip_sharpen: false,
        }
    }

    /// Run command buffers of the mod's own here: after what the frame recorded so far, before
    /// what follows. [`Self::encoder`] is then a new, empty one.
    ///
    /// For an upscaler that records raw backend commands (`CommandEncoder::as_hal_mut`, as
    /// vendor SDKs need): wgpu refuses them on an encoder that holds its own commands, so
    /// they go into an encoder of the mod's, finished and handed over here.
    pub fn insert(&mut self, buffers: impl IntoIterator<Item = wgpu::CommandBuffer>) {
        super::insert(self.device, self.encoder, self.head, buffers);
    }

    /// Claim this frame as upscaled into [`Self::output`]. If not called, Horizon falls back to
    /// its built-in upscaler for this frame.
    pub fn mark_handled(&mut self) {
        self.handled = true;
    }

    /// Opt out of Horizon's post-upscale `fs_sharpen` pass for this frame (for example when the
    /// external upscaler already applies its own sharpening).
    pub fn skip_sharpen(&mut self) {
        self.skip_sharpen = true;
    }

    /// Whether the mod claimed this frame via [`Self::mark_handled`].
    pub fn is_handled(&self) -> bool {
        self.handled
    }

    /// Whether the mod opted out of Horizon's post-upscale sharpening via [`Self::skip_sharpen`].
    pub fn wants_skip_sharpen(&self) -> bool {
        self.skip_sharpen
    }
}

/// The native provider's installed upscaler callback type.
pub type Draw = for<'a> fn(&mut NativeUpscale<'a>);

static SELECT: OnceLock<fn() -> Option<Draw>> = OnceLock::new();

/// Install the native upscaler selector before constructing the renderer.
pub fn install(select: fn() -> Option<Draw>) {
    let _ = SELECT.set(select);
}

/// Returns the active external upscaler callback if a native mod hooked it.
pub(crate) fn listener() -> Option<Draw> {
    SELECT.get().and_then(|select| select())
}

/// Whether an external upscaler is currently hooked.
pub fn is_installed() -> bool {
    listener().is_some()
}
