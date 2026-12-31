//! Per-frame inputs, uniform structs, lightmap keys, animation tick cache, and sky deferral.

use super::*;

pub(super) fn sky_open(frame: &Frame) -> bool {
    !frame.sky_blocked
}

/// The Overworld-style sky (disc, sunset, stars, void) draws this frame.
pub(super) fn sky_visible(frame: &Frame) -> bool {
    !frame.title && frame.skybox && sky_open(frame)
}

/// The End during the dragon fight, whose world fog leaves out vanilla's sky: a shader pack's
/// `gbuffers_skybasic` still draws a fan around the horizon (`pack_sky`), as our probe packs read
/// it in Iris 1.11.7.
pub(super) fn end_fog_sky(frame: &Frame) -> bool {
    !frame.title && frame.end_sky && frame.boss_world_fog
}

/// The vanilla-equivalent celestial parts the renderer leaves out for a mod-owned dimension.
/// A shader pack's own replacement sky remains responsible for its custom output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CelestialVisibility {
    pub hide_sun: bool,
    pub hide_moon: bool,
    pub hide_sunrise: bool,
}

/// The world pass's part that draws a shader pack's solid terrain: the world's colour and
/// depth loaded, and its `surface` target, cleared on the first of these passes, with its
/// `albedo` target where the pack has one (`[material] surface_albedo`). The translucent terrain's
/// pass is the same with the translucent surface as `surface` (`[material] translucent_surface`).
pub(super) fn surface_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    surface: &wgpu::TextureView,
    albedo: Option<&wgpu::TextureView>,
    depth: &wgpu::TextureView,
    clear_surface: bool,
    clear_albedo: bool,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    let keep = |load| wgpu::Operations {
        load,
        store: wgpu::StoreOp::Store,
    };
    let pack_load = |clear| {
        if clear {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        }
    };
    let mut targets = vec![
        Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: keep(wgpu::LoadOp::Load),
        }),
        Some(wgpu::RenderPassColorAttachment {
            view: surface,
            resolve_target: None,
            depth_slice: None,
            ops: keep(pack_load(clear_surface)),
        }),
    ];
    if let Some(albedo) = albedo {
        targets.push(Some(wgpu::RenderPassColorAttachment {
            view: albedo,
            resolve_target: None,
            depth_slice: None,
            ops: keep(pack_load(clear_albedo)),
        }));
    }
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Horizon world, pack terrain"),
        timestamp_writes,
        color_attachments: &targets,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}
/// The point a `shaders/` pack's terrain is drawn relative to: the camera with the fraction of
/// each coordinate rounded to the nearest 1/65536 block. Read back with a probe pack of ours,
/// Iris 1.11.7's terrain `gl_Vertex` is the block's position minus this, for cameras from 13
/// to 40000 blocks out (#8464); `cameraPosition` and the matrices keep the exact camera. Off by
/// up to 2^-17 blocks, a fragment on a texel boundary of the shadow map reads the other texel.
pub(super) fn pack_terrain_camera(camera: DVec3) -> DVec3 {
    let whole = camera.floor();
    whole + ((camera - whole) * 65536.0).round() / 65536.0
}
/// Which terrain a shader pack draws this frame, solid and translucent apart: `ready` when the
/// pack takes terrain and the frame's vertices are laid out as its programs read them, `has` what
/// it has programs for. The game draws the rest.
pub(super) fn pack_terrain_draws(ready: bool, has: (bool, bool)) -> (bool, bool) {
    (ready && has.0, ready && has.1)
}

/// Vanilla's `GlobalSettingsUniform.update` uses signed remainder. GUI packs
/// such as GameUI encode screen state in negative `GameTime` values.
pub fn shader_game_time(game_time: i64, partial: f32) -> f32 {
    ((game_time % 24_000) as f32 + partial) / 24_000.0
}

/// One frame of the world border wall (`WorldBorderRenderer.render`).
#[derive(Clone, Debug)]
pub struct BorderDraw {
    /// The cached wall buffer; uploaded only when `rebuilt`.
    pub vertices: [crate::border_render::BorderVertex; 16],
    pub rebuilt: bool,
    pub transforms: crate::border_render::BorderTransforms,
    /// Walls to draw (indices of four-vertex quads), nearest first.
    pub sides: Vec<usize>,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct BorderUniform {
    pub(super) color: [f32; 4],
    pub(super) offset: [f32; 4],
    /// `WorldWarp::uniform` of the frame's warp.
    pub(super) warp: world_warp::WarpUniform,
}
/// A frame to save as a PNG: F2's screenshot, an agent's `game_screenshot`,
/// or the icon the Select World list shows.
pub struct ScreenshotRequest {
    pub path: PathBuf,
    /// `GameRenderer.takeAutoScreenshot`: centre-crop the frame to a square
    /// and average it down to this size. `None` saves the frame as drawn.
    pub size: Option<[u32; 2]>,
    /// F2's: drawn at the game's resolution (Resolution Scale above 100%) times
    /// `Renderer::screenshot_quality`, not the window's.
    pub scaled: bool,
    /// Read back on a worker (F2 and world icons); CPU pixels arrive in
    /// `Renderer::screenshot_result` for the owning thread's hook before encoding.
    pub background: bool,
}
/// A solid terrain pipeline without HDR output's lighting (terrain.wgsl's `HDR_LIGHTING`),
/// for the frames HDR is off, and with it where the display offers HDR output: the
/// lighting's code, even never run, slows the shader on Apple GPUs (~15% of the solid
/// pass at Retina sizes).
pub struct SolidPipeline {
    pub(super) plain: wgpu::RenderPipeline,
    pub(super) hdr: Option<wgpu::RenderPipeline>,
    /// Its four-sample variant (`msaa::Msaa::built`).
    pub(super) msaa: Option<Box<SolidPipeline>>,
}

impl SolidPipeline {
    /// The pipeline for a frame with HDR output on (`hdr`) or off.
    pub fn get(&self, hdr: bool) -> &wgpu::RenderPipeline {
        match &self.hdr {
            Some(lit) if hdr => lit,
            _ => &self.plain,
        }
    }
}

/// The final steps of `lightmap.fsh` apply equally to vanilla and pack light sources.
pub(super) fn lightmap_table(
    darkness: f32,
    gamma: f32,
    boss_darken: f32,
    source: impl Fn(usize, usize) -> Vec3,
) -> [u8; 16 * 16 * 4] {
    let mut pixels = [0u8; 16 * 16 * 4];
    for s in 0..16 {
        for b in 0..16 {
            let mut color = source(s, b);
            // A boss bar mixes the light toward 70/60/60%.
            color = color.lerp(color * Vec3::new(0.7, 0.6, 0.6), boss_darken);
            color -= Vec3::splat(darkness);
            color = color.clamp(Vec3::ZERO, Vec3::ONE);
            let max = color.max_element().max(1e-6);
            let inverted = 1.0 - max;
            let scaled = 1.0 - inverted.powi(4);
            let not_gamma = color * (scaled / max);
            color = color.lerp(not_gamma, gamma);
            let i = (s * 16 + b) * 4;
            pixels[i] = (color.x * 255.0) as u8;
            pixels[i + 1] = (color.y * 255.0) as u8;
            pixels[i + 2] = (color.z * 255.0) as u8;
            pixels[i + 3] = 255;
        }
    }
    pixels
}

/// Exact bit-pattern key for `Renderer::update_lightmap`'s inputs. Skipping
/// the 256-texel recompute on unchanged frames keeps high-FPS frames free of
/// redundant lightmap math (fullbright still invalidates via its own bool).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LightmapKey {
    pub(super) sky_light_factor: u32,
    pub(super) ambient_light_color: [u32; 3],
    pub(super) sky_light_color: [u32; 3],
    pub(super) block_light_tint: [u32; 3],
    pub(super) darkness: u32,
    pub(super) gamma: u32,
    pub(super) night_vision: u32,
    pub(super) flicker: u32,
    pub(super) boss_darken: u32,
    pub(super) fullbright: bool,
    pub(super) palette: Option<(i32, u32, u32, bool)>,
}

impl LightmapKey {
    pub(super) fn new(
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
        fullbright: bool,
    ) -> Self {
        if fullbright {
            return Self {
                sky_light_factor: 0,
                ambient_light_color: [0; 3],
                sky_light_color: [0; 3],
                block_light_tint: [0; 3],
                darkness: 0,
                gamma: 0,
                night_vision: 0,
                flicker: 0,
                boss_darken: 0,
                fullbright: true,
                palette: None,
            };
        }
        Self {
            sky_light_factor: sky.sky_light_factor.to_bits(),
            ambient_light_color: sky.ambient_light_color.map(f32::to_bits),
            sky_light_color: sky.sky_light_color.map(f32::to_bits),
            block_light_tint: sky.block_light_tint.map(f32::to_bits),
            darkness: darkness.to_bits(),
            gamma: gamma.to_bits(),
            night_vision: night_vision.to_bits(),
            flicker: flicker.to_bits(),
            boss_darken: boss_darken.to_bits(),
            fullbright: false,
            palette: None,
        }
    }
}

/// Tracks which animated sprite layers have already been processed on the
/// current game tick so repeated renders of the same tick skip redundant
/// animation walks and dispatches while still updating newly visible sprites
/// immediately on CPU-culled frames.
pub(super) struct AnimatedTickCache {
    /// Last game tick whose animated layers were processed (`None` initially or after OOM forget).
    pub(super) tick: Option<u64>,
    /// True once an unculled pass (`!cull_inactive`, e.g. GPU-culled or title frame)
    /// has processed every animated sprite for `tick`.
    pub(super) all_layers: bool,
    /// Bitset of sprite layers already processed for `tick` when `!all_layers`.
    pub(super) layers: Vec<u64>,
}

impl AnimatedTickCache {
    pub(super) fn new(words: usize) -> Self {
        Self {
            tick: None,
            all_layers: false,
            layers: vec![0; words],
        }
    }

    /// Drops cached tick state when a frame is abandoned before submission (#13624).
    pub(super) fn forget(&mut self) {
        self.tick = None;
        self.all_layers = false;
        self.layers.fill(0);
    }

    /// Whether every animated layer has already been processed for `tick`.
    pub(super) fn all_done_for(&self, tick: u64) -> bool {
        self.tick == Some(tick) && self.all_layers
    }

    /// Records that an unculled pass processed every animated layer for `tick`.
    pub(super) fn mark_all(&mut self, tick: u64) {
        self.tick = Some(tick);
        self.all_layers = true;
    }

    /// Returns whether `active` contains any animated layer not yet processed
    /// for `tick`, updating cached state to mark every bit in `active` as
    /// processed for `tick`.
    pub(super) fn needs_culled_pass(&mut self, tick: u64, active: &[u64]) -> bool {
        if self.all_done_for(tick) {
            return false;
        }
        if self.tick != Some(tick) {
            self.tick = Some(tick);
            self.all_layers = false;
            self.layers.clear();
            self.layers.extend_from_slice(active);
            return active.iter().any(|&word| word != 0);
        }
        if self.layers.len() < active.len() {
            self.layers.resize(active.len(), 0);
        }
        let mut newly_visible = false;
        for (done, &word) in self.layers.iter_mut().zip(active) {
            newly_visible |= (word & !*done) != 0;
            *done |= word;
        }
        newly_visible
    }
}

/// Whether `hand_in_world` clears the depth with a render pass of the hand's own instead of
/// drawing in the world pass. A desktop GPU clears a depth attachment for next to nothing.
/// A tile-based GPU (phones, Apple) loads and stores the colour for each pass, so there
/// the draw stays.
pub(super) const HAND_DEPTH_CLEARS_IN_A_PASS: bool = cfg!(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    not(target_os = "android"),
    not(target_vendor = "apple"),
));

/// `HAND_DEPTH_CLEARS_IN_A_PASS` for this adapter: the draw stays on Intel's integrated GPUs
/// under Vulkan too. On a UHD Graphics 620 the extra pass made the whole frame about 0.2 ms
/// slower.
pub(super) fn hand_depth_clears_in_a_pass(info: &wgpu::AdapterInfo) -> bool {
    HAND_DEPTH_CLEARS_IN_A_PASS && !intel_integrated_vulkan(info)
}

/// Bounds the pixels the built-in hand vertex shader can reach. With positive clip W, a
/// triangle (including any part clipped at the sides) stays inside its projected vertices.
/// `None` keeps the full-target reset for uncertain or unhelpful bounds.
pub(super) fn hand_depth_scissor(
    hand: &[Vertex],
    view_proj: Mat4,
    size: [u32; 2],
) -> Option<[u32; 4]> {
    use glam::Vec2;

    let longest = size[0].max(size[1]);
    // Cap the per-frame CPU scan for elaborate item models, and keep viewport rounding
    // comfortably below a pixel.
    if hand.is_empty()
        || hand.len() > 1024
        || size.contains(&0)
        || longest > u32::from(u16::MAX)
        || !view_proj.is_finite()
    {
        return None;
    }
    let matrix_max = view_proj
        .x_axis
        .abs()
        .max(view_proj.y_axis.abs())
        .max(view_proj.z_axis.abs())
        .max(view_proj.w_axis.abs())
        .max_element();
    let half_pixel = 1.0 / longest as f32;
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = Vec2::splat(f32::NEG_INFINITY);
    for vertex in hand {
        let pos = Vec3::from_array(vertex.pos);
        let position_max = pos.abs().max_element().max(1.0);
        let term = matrix_max * position_max;
        if !pos.is_finite() || term > f32::MAX / 8.0 {
            return None;
        }
        // Bound CPU/GPU differences in a four-term dot product, including different
        // summation orders, fused operations, and flushing subnormals to zero.
        let error = term * (32.0 * f32::EPSILON)
            + matrix_max.max(position_max) * (32.0 * f32::MIN_POSITIVE);
        let clip = view_proj * pos.extend(1.0);
        if clip.z <= error || clip.w - clip.z <= 2.0 * error {
            return None;
        }
        let ndc = Vec2::new(clip.x, -clip.y) / clip.w;
        // Bound the change in X/W and Y/W if either input moves by `error`.
        if error * (1.0 + ndc.abs().max_element()) >= half_pixel * (clip.w - error) {
            return None;
        }
        lo = lo.min(ndc);
        hi = hi.max(ndc);
    }
    let to_pixels = |ndc: Vec2| {
        (ndc.clamp(Vec2::splat(-1.0), Vec2::ONE) + Vec2::ONE)
            * Vec2::new(size[0] as f32 * 0.5, size[1] as f32 * 0.5)
    };
    // Round outwards and allow for transform rounding and rasterizer subpixel snapping.
    let lo = to_pixels(lo).floor() - Vec2::splat(2.0);
    let hi = to_pixels(hi).ceil() + Vec2::splat(2.0);
    let [x, y] = lo.to_array().map(|value| value as u32);
    let right = (hi.x as u32).min(size[0]);
    let bottom = (hi.y as u32).min(size[1]);
    if right <= x || bottom <= y || (x == 0 && y == 0 && [right, bottom] == size) {
        return None;
    }
    Some([x, y, right - x, bottom - y])
}

/// Pins a clip-space projection matrix to reversed-Z `z = 0.0` (the cleared
/// far plane) while keeping `x`, `y` and `w` bit-identical so sky geometry
/// drawn after solid terrain passes `CompareFunction::Equal` only on pixels
/// untouched by opaque terrain.
pub(super) fn zero_z_row(m: Mat4) -> [[f32; 4]; 4] {
    let mut cols = m.to_cols_array_2d();
    for col in &mut cols {
        col[2] = 0.0;
    }
    cols
}

/// Inputs that decide whether the world sky can be deferred until after solid
/// and cutout terrain at reversed-Z `z = 0.0` with `CompareFunction::Equal`.
#[derive(Clone, Copy)]
pub(super) struct SkyDeferral {
    pub(super) title: bool,
    pub(super) msaa_on: bool,
    pub(super) sky_visible: bool,
    pub(super) skybox: bool,
    pub(super) end_sky: bool,
    pub(super) custom_sky_drawing: bool,
    /// A mod's `celestial_sky` draw is installed and this is an Overworld-style sky, the only
    /// sky it draws in. Its triangles go in the main sky pass's order (over the disc and
    /// sunrise, under the sun, moon and stars), which only the undeferred route draws.
    pub(super) mod_celestial: bool,
    /// `!pack_post` already gates `pack_draws_sky`, `pack_draws_celestial`, and
    /// non-default `pack_sky_visibility`; loosening this check must also gate
    /// all three so the sky and celestial bodies are never drawn twice or when
    /// hidden by `shaders.properties`.
    pub(super) pack_post: bool,
    pub(super) external_pack: bool,
    pub(super) executor_active: bool,
    pub(super) visbuf_active: bool,
    pub(super) world_primitives: bool,
    pub(super) gl_backend: bool,
    pub(super) has_stars: bool,
    pub(super) core_sky_draws_disc: bool,
    pub(super) core_sky_draws_stars: bool,
    pub(super) core_sky_draws_sunrise: bool,
}

/// Whether the vanilla sky pass can run after solid and cutout terrain so
/// early-Z skips shading every sky pixel occluded by opaque terrain.
pub(super) fn should_defer_sky(s: SkyDeferral) -> bool {
    !s.title
        && !s.msaa_on
        && s.sky_visible
        && (s.skybox || s.end_sky)
        && !s.custom_sky_drawing
        && !s.mod_celestial
        && !s.pack_post
        && !s.external_pack
        && !s.executor_active
        && !s.visbuf_active
        && !s.world_primitives
        && !s.gl_backend
        && !s.core_sky_draws_disc
        && !(s.has_stars && s.core_sky_draws_stars)
        && !s.core_sky_draws_sunrise
}
