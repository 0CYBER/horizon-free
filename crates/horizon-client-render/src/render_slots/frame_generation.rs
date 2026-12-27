//! Native-only renderer slot for a mod's own frame generator (a vendor's library, custom
//! shaders). Keeps `horizon-client-render` free of `unsafe` code and vendor SDK dependencies.
//!
//! Each frame the renderer first asks how many frames the mod will make before this one
//! ([`FrameGenerationRequest`]), before it allocates or draws anything for them. Where the mod
//! asks for some, Horizon's own interpolation neither runs nor holds memory: the frame is drawn
//! as without frame generation, then handed over whole ([`NativeFrameGeneration`]). Horizon keeps
//! the window: it shows the made frames, then the real one, evenly spaced.
//!
//! The player's own Frame Generation setting does not matter to the mod's frames, and applies
//! as before where the mod asks for none. Nothing is asked where nothing can be made between
//! two frames: the title screen, a menu that blurs the world, a `shaders/` pack's own post
//! passes, HDR output, and a world bent by a mod (`Frame::world_warp`). Nor is it after the made
//! frames had no video memory, until the window's surface is configured again.

use std::sync::OnceLock;

/// The most frames a mod can have shown for one real frame.
pub const MAX_MADE_FRAMES: u32 = 5;

/// Asks a frame generator, at the start of a frame, how many frames it will make before it
/// (`native_frame_generation_request`).
#[non_exhaustive]
pub struct FrameGenerationRequest<'a> {
    pub device: &'a wgpu::Device,
    /// The size of the frames, the window's.
    pub size: [u32; 2],
    /// The format of every frame's view (gamma-encoded, never an `Srgb` one).
    pub format: wgpu::TextureFormat,
    made: u32,
}

impl<'a> FrameGenerationRequest<'a> {
    pub(crate) fn new(
        device: &'a wgpu::Device,
        size: [u32; 2],
        format: wgpu::TextureFormat,
    ) -> Self {
        Self {
            device,
            size,
            format,
            made: 0,
        }
    }

    /// Make `frames` frames before this one, at most [`MAX_MADE_FRAMES`]. The number may change
    /// from a frame to the next; with none the window gets its frame directly, at no cost.
    pub fn make(&mut self, frames: u32) {
        self.made = frames.min(MAX_MADE_FRAMES);
    }

    pub fn made(&self) -> u32 {
        self.made
    }
}

/// A finished frame, and the frames to make between the last one and it
/// (`native_frame_generation`).
///
/// Every colour here is what the window shows, 8 bits and gamma-encoded. Listeners must encode
/// commands into [`Self::encoder`], or hand over buffers of their own with [`Self::insert`],
/// without calling `queue.submit`. The views stay alive until the graphics card is done with
/// the frame, so raw backend commands may use them.
#[non_exhaustive]
pub struct NativeFrameGeneration<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    head: &'a mut Vec<wgpu::CommandBuffer>,
    /// The frame, whole.
    pub frame: &'a wgpu::TextureView,
    /// The same frame before the hand, the screen effects and the HUD were drawn on it.
    pub world: &'a wgpu::TextureView,
    /// The world's depth (`render_size`, `Depth32Float`, reversed-Z: `1.0` near, `0.0` far).
    pub depth: &'a wgpu::TextureView,
    /// Per-pixel motion (`render_size`), as [`super::NativeUpscale::motion`].
    pub motion: &'a wgpu::TextureView,
    /// Where to write the frames, in the order they are shown: as many as were asked for.
    /// They can be drawn to, and written as storage textures where the device can
    /// (`TextureUsages::STORAGE_BINDING` in their usage).
    pub made: &'a [wgpu::TextureView],
    pub size: [u32; 2],
    pub render_size: [u32; 2],
    /// The world's projection, without jitter.
    pub projection: [[f32; 4]; 4],
    /// The same with the view, from positions relative to `camera`.
    pub view_proj: [[f32; 4]; 4],
    /// The camera's position in the world.
    pub camera: [f64; 3],
    /// Unjittered current clip space to previous clip space.
    pub reproject: [[f32; 4]; 4],
    /// Sub-pixel jitter applied to this frame's projection, in clip space.
    pub jitter_clip: [f32; 2],
    pub near: f32,
    pub far: f32,
    /// Vertical, in radians.
    pub fov_y: f32,
    /// Nothing links this frame to the last one (the first, a camera cut). It is handed over for
    /// the mod to start from, and what is made before it is not shown.
    pub reset: bool,
    handled: bool,
}

/// What the renderer knows of the frame's world, for [`NativeFrameGeneration`].
pub(crate) struct World {
    pub depth: wgpu::TextureView,
    pub motion: wgpu::TextureView,
    pub render_size: [u32; 2],
    pub projection: glam::Mat4,
    pub view_proj: glam::Mat4,
    pub camera: glam::DVec3,
    /// `None` without a last frame.
    pub reproject: Option<glam::Mat4>,
    pub jitter_clip: [f32; 2],
    pub near: f32,
    pub far: f32,
    pub fov_y: f32,
}

impl<'a> NativeFrameGeneration<'a> {
    pub(crate) fn new(
        (device, queue): (&'a wgpu::Device, &'a wgpu::Queue),
        encoder: &'a mut wgpu::CommandEncoder,
        head: &'a mut Vec<wgpu::CommandBuffer>,
        (frame, world): (&'a wgpu::TextureView, &'a wgpu::TextureView),
        made: &'a [wgpu::TextureView],
        drawn: &'a World,
    ) -> Self {
        let size = frame.texture().size();
        Self {
            device,
            queue,
            encoder,
            head,
            frame,
            world,
            depth: &drawn.depth,
            motion: &drawn.motion,
            made,
            size: [size.width, size.height],
            render_size: drawn.render_size,
            projection: drawn.projection.to_cols_array_2d(),
            view_proj: drawn.view_proj.to_cols_array_2d(),
            camera: drawn.camera.to_array(),
            reproject: drawn.reproject.unwrap_or_default().to_cols_array_2d(),
            jitter_clip: drawn.jitter_clip,
            near: drawn.near,
            far: drawn.far,
            fov_y: drawn.fov_y,
            reset: drawn.reproject.is_none(),
            handled: false,
        }
    }

    /// Run command buffers of the mod's own here, as [`super::NativeUpscale::insert`].
    pub fn insert(&mut self, buffers: impl IntoIterator<Item = wgpu::CommandBuffer>) {
        super::insert(self.device, self.encoder, self.head, buffers);
    }

    /// Every one of [`Self::made`] is written. If not called, the frame is shown alone.
    pub fn mark_handled(&mut self) {
        self.handled = true;
    }

    /// Whether the mod made the frames ([`Self::mark_handled`]).
    pub fn is_handled(&self) -> bool {
        self.handled
    }
}

/// What the native provider installs: the question, then the work.
#[derive(Clone, Copy)]
pub struct Generator {
    pub request: for<'a> fn(&mut FrameGenerationRequest<'a>),
    pub generate: for<'a> fn(&mut NativeFrameGeneration<'a>),
}

static SELECT: OnceLock<fn() -> Option<Generator>> = OnceLock::new();

/// Install the native frame generator's selector before constructing the renderer.
pub fn install(select: fn() -> Option<Generator>) {
    let _ = SELECT.set(select);
}

/// The frame generator, if a native mod hooked both functions.
pub(crate) fn listener() -> Option<Generator> {
    SELECT.get().and_then(|select| select())
}

/// Whether a frame generator is currently hooked.
pub fn is_installed() -> bool {
    listener().is_some()
}
