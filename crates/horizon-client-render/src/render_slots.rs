//! Engine-owned frame data and load-time render dispatch slots.
use crate::render_geometry::{EntitySpan, Vertex};
pub use crate::render_views::{
    WorldView, WorldViewDrawn, WorldViewRefusal, WorldViewRefusalReason, WorldViews,
};
use glam::{DVec3, Mat4, Vec3};
use std::sync::OnceLock;

pub mod celestial_sky;
pub mod frame_generation;
pub use frame_generation::{FrameGenerationRequest, NativeFrameGeneration};
pub mod upscale;
pub use upscale::NativeUpscale;
pub mod vulkan_device;
pub use vulkan_device::{
    PickAdapterFn, VulkanDeviceHandles, VulkanDeviceRequest, VulkanGranted, VulkanTextureHandle,
};

/// Runs a mod's command buffers after what `encoder` recorded so far, and before what follows,
/// which goes into a new one: `head` is what runs ahead of it.
fn insert(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    head: &mut Vec<wgpu::CommandBuffer>,
    buffers: impl IntoIterator<Item = wgpu::CommandBuffer>,
) {
    let rest = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Horizon frame after a mod's commands"),
    });
    head.push(std::mem::replace(encoder, rest).finish());
    head.extend(buffers);
}

pub struct WorldDrawn<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub color: &'a wgpu::Texture,
    pub color_view: &'a wgpu::TextureView,
    pub color_format: wgpu::TextureFormat,
    pub size: [u32; 2],
    pub depth: &'a wgpu::TextureView,
    pub depth_size: [u32; 2],
    pub view_proj: Mat4,
    pub jittered: Mat4,
    pub camera: DVec3,
    pub entities: &'a [Vertex],
    pub spans: &'a [EntitySpan],
    pub motion: &'a [(u32, u64)],
    pub atlas: Option<&'a wgpu::Texture>,
    pub quad_indices: &'a wgpu::Buffer,
    pub block_sprites: BlockSpriteArrays<'a>,
    pub look: WorldLook,
    pub shader_pack_active: bool,
}
/// The sky, fog, light and water the frame was drawn under: the environment values the world's
/// shaders (and a shader pack's uniforms) are built from, for a mod pass that should match them.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldLook {
    /// The sky's and the fog's colours, 0 to 1 as vanilla gives them (sRGB-encoded, not linear),
    /// alpha 1 (`Globals::fog_color` for
    /// `fog_color`: water's or lava's fog when the camera is in it).
    pub sky_color: [f32; 4],
    pub fog_color: [f32; 4],
    /// The fog's distances in blocks: the environment's start and end, the render distance's
    /// start and end (`Globals::fog`, what terrain.wgsl's `apply_fog` mixes).
    pub fog: [f32; 4],
    /// Unit world directions toward the sun, the moon, and the body that lights the frame (the
    /// sun by day, the moon by night), turned by the shader pack's `sunPathRotation` when one is
    /// on.
    pub sun_direction: Vec3,
    pub moon_direction: Vec3,
    pub light_direction: Vec3,
    /// The sun's place in the day, as packs' `sunAngle`: 0 at sunrise, 0.25 at noon, 0.5 at
    /// sunset.
    pub sun_angle: f32,
    /// How much sky light the frame has (0 to 1) and its colour; the ambient light's colour and
    /// the block light's tint.
    pub sky_light_factor: f32,
    pub sky_light_color: [f32; 3],
    pub ambient_light_color: [f32; 3],
    pub block_light_tint: [f32; 3],
    /// The sunrise or sunset glow (alpha 0 when none) and how bright the stars are.
    pub sunrise_color: [f32; 4],
    pub star_brightness: f32,
    /// The camera is under water, and water's fog colour.
    pub underwater: bool,
    pub water_fog_color: [f32; 3],
    /// Night vision's strength, 0 to 1.
    pub night_vision: f32,
    /// A shader pack drew the frame: its own sky, fog, lighting and tonemap are in `color`, and
    /// the values above are what its uniforms were built from.
    pub shader_pack: bool,
}
pub struct BlockSpriteArrays<'a> {
    pub views: &'a [wgpu::TextureView],
    pub split: u32,
    pub size: u32,
    pub nearest: &'a wgpu::Sampler,
    pub filtered: &'a wgpu::Sampler,
}
pub struct HandDrawn<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub color: &'a wgpu::Texture,
    pub color_view: &'a wgpu::TextureView,
    pub color_format: wgpu::TextureFormat,
    pub size: [u32; 2],
    pub hand: &'a [Vertex],
    pub view_proj: Mat4,
    pub camera: DVec3,
    pub atlas: Option<&'a wgpu::Texture>,
    pub quad_indices: &'a wgpu::Buffer,
}
/// What a mod draws its clouds with (`world_clouds`): the open world pass it draws into,
/// at the place the vanilla clouds would draw.
pub struct WorldClouds<'a, 'p> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    /// The world's open pass, on the frame's colour target (`color_format`, `size`) and its
    /// reversed depth (Depth32Float, 0 is the sky), after translucent terrain and before
    /// weather. Draw into it; the renderer restores its state after the call.
    pub pass: &'a mut wgpu::RenderPass<'p>,
    pub color_format: wgpu::TextureFormat,
    /// Whether the pass colour holds linear light (`[frame] blend = "linear"` on a float
    /// frame) rather than vanilla's gamma: encode what you write to match.
    pub linear_light: bool,
    /// The pass attachments' size in pixels (smaller than the window when the world draws
    /// at a lower resolution).
    pub size: [u32; 2],
    /// Camera-relative world to clip space, without TAA's jitter, and with it (what the
    /// world is drawn with).
    pub view_proj: Mat4,
    pub jittered: Mat4,
    /// The camera's position in the world.
    pub camera: DVec3,
    /// The sky, fog, sun, light and water the frame is drawn under (`WorldLook`).
    pub look: WorldLook,
    /// The vanilla cloud layer's height in the world (`visual/cloud_height`).
    pub height: f32,
    /// The level's game time, and the interpolation about to be drawn.
    pub time: i64,
    pub partial_tick: f64,
    /// The vanilla cloud colour (sRGB-encoded, as the frame's sky gives it).
    pub color: [f32; 4],
}
#[derive(Default)]
pub struct RenderNeeds {
    pub entity_spans: bool,
    pub world_depth: bool,
}
/// Installed once by the rendering provider before startup. Dispatch never allocates.
pub struct Slots {
    pub world_views: fn(&mut WorldViews),
    pub world_views_hooked: fn() -> bool,
    pub world_view_drawn: for<'a> fn(&mut WorldViewDrawn<'a>),
    pub world_drawn: for<'a> fn(&mut WorldDrawn<'a>),
    pub hand_drawn: for<'a> fn(&mut HandDrawn<'a>),
    pub render_needs: fn(&mut RenderNeeds),
    pub world_drawn_hooked: fn() -> bool,
    pub hand_drawn_hooked: fn() -> bool,
    pub world_clouds: for<'a, 'p> fn(&mut WorldClouds<'a, 'p>),
    pub world_clouds_hooked: fn() -> bool,
}
static SLOTS: OnceLock<Slots> = OnceLock::new();
pub fn install(slots: Slots) {
    let _ = SLOTS.set(slots);
}
pub fn world_drawn(world: &mut WorldDrawn<'_>) {
    if let Some(s) = SLOTS.get() {
        (s.world_drawn)(world);
    }
}
pub fn hand_drawn(hand: &mut HandDrawn<'_>) {
    if let Some(s) = SLOTS.get() {
        (s.hand_drawn)(hand);
    }
}
pub fn needs() -> RenderNeeds {
    let mut n = RenderNeeds::default();
    if let Some(s) = SLOTS.get() {
        (s.render_needs)(&mut n);
    }
    n
}
pub fn world_drawn_hooked() -> bool {
    SLOTS.get().is_some_and(|s| (s.world_drawn_hooked)())
}
pub fn hand_drawn_hooked() -> bool {
    SLOTS.get().is_some_and(|s| (s.hand_drawn_hooked)())
}

/// Gather the provider's requested views, each taken or refused as it is pushed.
pub fn world_views(views: &mut WorldViews) {
    if let Some(s) = SLOTS.get() {
        (s.world_views)(views);
    }
}
pub fn world_views_hooked() -> bool {
    SLOTS.get().is_some_and(|s| (s.world_views_hooked)())
}
pub fn world_view_drawn(view: &mut WorldViewDrawn<'_>) {
    if let Some(s) = SLOTS.get() {
        (s.world_view_drawn)(view);
    }
}
pub fn world_clouds(clouds: &mut WorldClouds<'_, '_>) {
    if let Some(s) = SLOTS.get() {
        (s.world_clouds)(clouds);
    }
}
/// Whether a mixin replaced the cloud draw: while none has, the renderer prepares and
/// draws the vanilla clouds as always, and never asks.
pub fn world_clouds_hooked() -> bool {
    SLOTS.get().is_some_and(|s| (s.world_clouds_hooked)())
}
