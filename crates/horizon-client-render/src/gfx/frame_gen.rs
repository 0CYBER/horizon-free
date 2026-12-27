//! Frame generation (a Horizon setting, off by default): FSR 3.1's frame interpolation
//! makes a frame halfway between each two real ones. The world, without the hand and
//! HUD, is kept at the screen's size each frame; optical flow and the interpolation run
//! on it, the hand and HUD are drawn over the made frame as over the real one, and a
//! present thread shows the made frame, then the real one half a real frame later.
//!
//! A native mod can make the frames instead, several for each real one
//! (`render_slots::frame_generation`). None of the above then runs or is allocated: the frame is
//! drawn as without frame generation, the mod gets it whole (`Renderer::generate_by_mod`), and
//! the present thread shows what it made.
//!
//! The renderer draws into frames of its own while this is on; the present thread
//! copies each to the swapchain, which it alone acquires and presents.
//!
//! With HDR output (the float frame with the HUD's layer) the world kept is light, as the
//! frame holds it before the tone curve; the made frame's light goes through the frame's
//! own passes, the tone curve, the HUD's layer and `Hdr::present`, as the real frame's
//! does (`Renderer::draw_generated`).

#[cfg(test)]
mod hdr_tests;
mod interpolation;
pub(in crate::gfx) mod motion;
mod optical_flow;

use super::external;
use crate::render_slots::frame_generation as slot;
use glam::{DMat4, DVec3, Mat4};

use super::world_warp::{WarpedMotion, WorldWarp};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Sets of frames to draw into: one being drawn, one waiting and one being shown.
const SETS: usize = 3;

// Allow for a slow surface acquire and pacing (up to 250 ms per set). A present
// may itself need the window loop, so no wait on the worker can be indefinite.
const PRESENT_TIMEOUT: Duration = Duration::from_secs(2);

/// `HORIZON_FRAMEGEN_DEBUG=generated`: show only made frames (AMD's debug view), so a
/// screenshot or an offscreen frame is the made one; `motion`: the same, each made frame
/// showing what moved on its own in blue (its motion vectors in red and green).
pub(super) fn generated_only() -> bool {
    debug().is_some()
}

fn debug() -> Option<&'static str> {
    static DEBUG: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DEBUG
        .get_or_init(|| {
            std::env::var("HORIZON_FRAMEGEN_DEBUG")
                .ok()
                .filter(|v| v == "generated" || v == "motion")
        })
        .as_deref()
}

/// Frame generation with a native shader pack, unless `HORIZON_FRAMEGEN_NATIVE_PACK=0`.
/// Read once: the frame's gate asks every frame.
pub(super) fn native_pack_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED
        .get_or_init(|| std::env::var("HORIZON_FRAMEGEN_NATIVE_PACK").map_or(true, |v| v != "0"))
}

pub struct FrameGen {
    pub on: bool,
    pub supported: bool,
    /// The refusal reason last logged, so a standing one logs once, not per frame.
    pub logged_refusal: Option<String>,
    /// The present thread failed to show a frame (or died): until the renderer has
    /// acquired a frame itself, the normal path runs and handles the surface.
    pub paused: bool,
    /// The surface refused its last configuration (HDR's colour space, once the window is on
    /// a display without it) and kept its old swapchain, while wgpu describes its frames by
    /// the new size: the present thread's copy would overrun, a validation error that is
    /// fatal there. Frame generation stays off until the next attempt (`stop_to_configure`).
    pub refused: bool,
    /// Horizon's own frames or targets had no room (#13624): off until the surface is
    /// configured again (`stop_to_configure`).
    pub no_room: bool,
    /// The same of a mod's frames: it is not asked for any, and Horizon's own may be made.
    pub mod_no_room: bool,
    gpu: Option<Gpu>,
    presenter: Option<Presenter>,
    /// Kept even after it exits: a timeout disables generation for this session.
    stalled: Option<thread::JoinHandle<()>>,
    /// How many frames a mod makes before this one; 0 where Horizon makes its own, or none.
    by_mod: u32,
    /// A mod's frames: this frame before the hand and the HUD, and what the mod is told of it.
    mod_world: Option<Picture>,
    pub mod_input: Option<slot::World>,
    /// The last frame's unjittered `view_proj` and camera.
    previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    /// The last frame's hand vertices and the bob and view they were drawn with.
    hand: Vec<crate::mesher::Vertex>,
    hand_view: Mat4,
    /// Offscreen, the last frame's, to draw into again.
    offscreen: Option<Frames>,
    /// Motion vectors for what moves on its own, made on the first frame.
    motion: Option<motion::ObjectMotion>,
    /// Real frames and made ones handed to the screen since `shown_since`, and the share
    /// of real frames that had a made frame over the last half second (the F3 screen's),
    /// `None` while off.
    real: u32,
    made: u32,
    shown_since: Instant,
    pub made_share: Option<f32>,
}

/// What runs on the GPU for one screen size.
struct Gpu {
    /// The interpolated world goes onto HDR's float frame before tone mapping.
    /// In SDR it goes straight to the surface, even for a pack with a float world.
    present: super::world_post::Post,
    present_world: wgpu::BindGroup,
    present_output: wgpu::BindGroup,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    present_format: wgpu::TextureFormat,
    flow: optical_flow::OpticalFlow,
    interpolation: interpolation::Interpolation,
    /// This frame's world at the screen's size, and bindings that copy it or the
    /// interpolation's output (`Post::finish_with`).
    world: wgpu::TextureView,
    /// The next interpolation has no previous frame.
    reset: bool,
}

/// This frame's camera, for the interpolation.
pub struct Camera {
    /// The world's projection this frame (with TAA's jitter) and without the jitter.
    pub jittered: Mat4,
    pub view_proj: Mat4,
    pub depth: wgpu::TextureView,
    pub render_size: [u32; 2],
    pub jitter: [f32; 2],
    /// This frame's unjittered clip space to the previous frame's, `None` without one, and the
    /// same through a world warp when either frame is bent (`camera_motion`).
    pub reproject: Option<(Mat4, WarpedMotion)>,
    pub near: f32,
    pub far: f32,
    pub fov_y: f32,
    /// `WorldWarp::uniform` of the frame's warp, which moving things are drawn with.
    pub world_warp: super::world_warp::WarpUniform,
}

impl FrameGen {
    pub fn supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
        let info = adapter.get_info();
        if info.backend == wgpu::Backend::Gl {
            return false;
        }
        let flags = adapter.get_downlevel_capabilities().flags;
        if !flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
            return false;
        }
        let limits = device.limits();
        if limits.max_compute_invocations_per_workgroup < 256
            || limits.max_storage_textures_per_shader_stage < 2
        {
            return false;
        }
        let has_storage = |fmt: wgpu::TextureFormat| {
            adapter
                .get_texture_format_features(fmt)
                .allowed_usages
                .contains(wgpu::TextureUsages::STORAGE_BINDING)
        };
        has_storage(wgpu::TextureFormat::Rgba16Float) && has_storage(wgpu::TextureFormat::R32Float)
    }

    pub fn new(supported: bool) -> Self {
        Self {
            on: false,
            supported,
            logged_refusal: None,
            paused: false,
            refused: false,
            no_room: false,
            mod_no_room: false,
            gpu: None,
            presenter: None,
            stalled: None,
            by_mod: 0,
            mod_world: None,
            mod_input: None,
            previous: None,
            hand: Vec::new(),
            hand_view: Mat4::IDENTITY,
            offscreen: None,
            motion: None,
            real: 0,
            made: 0,
            shown_since: Instant::now(),
            made_share: None,
        }
    }

    /// `stop`, before the surface is configured again: what it `refused` no longer counts.
    pub fn stop_to_configure(&mut self) {
        self.refused = false;
        self.no_room = false;
        self.mod_no_room = false;
        self.stop();
    }

    /// There was no room for its frames or targets: stopped, nothing it made is kept, and
    /// whoever was making them, a mod or Horizon, is off until the surface is configured again.
    pub(super) fn out_of_room(&mut self) {
        if self.by_mod() {
            self.mod_no_room = true;
        } else {
            self.no_room = true;
        }
        self.stop();
        self.gpu = None;
        self.offscreen = None;
        self.mod_world = None;
        self.motion = None;
    }

    /// Ends frame generation's frames and present thread: before the surface is
    /// reconfigured or the renderer acquires from it itself.
    pub fn stop(&mut self) {
        self.stop_presenter();
        self.made_share = None;
        (self.real, self.made) = (0, 0);
        self.by_mod = 0;
        self.mod_input = None;
        self.previous = None;
        self.hand.clear();
        if let Some(motion) = &mut self.motion {
            motion.reset();
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.reset = true;
        }
    }

    pub(super) fn stalled(&self) -> bool {
        self.stalled.is_some()
    }

    /// Return to the window loop until the old worker has released the swapchain.
    pub(super) fn surface_busy(&self) -> bool {
        self.stalled
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    fn stop_presenter(&mut self) {
        let Some(presenter) = &mut self.presenter else {
            return;
        };
        presenter.send = None;
        // The worker is the sole sender. Drain the returned sets until it releases
        // the surface and disconnects. Never join a thread stuck in the driver.
        let deadline = Instant::now() + PRESENT_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match presenter.free.recv_timeout(left) {
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => self.presenter = None,
                Err(mpsc::RecvTimeoutError::Timeout) => self.presenter_timed_out(),
            }
            break;
        }
    }

    fn presenter_timed_out(&mut self) {
        if let Some(mut presenter) = self.presenter.take() {
            self.stalled = presenter.thread.take();
            log::warn!(
                "Horizon renderer: frame generation presenter stopped responding, disabling frame generation for this session"
            );
        }
    }

    /// The hand for the made frame, appended to `out`: each vertex halfway between where
    /// it was on screen last frame and where it is now (the hand swings and bobs on its
    /// own, so the world's interpolation can't move it), in this frame's space
    /// (`view`: this frame's bob and view). This frame's hand where the two differ in
    /// shape (another item, the first frame).
    pub fn halfway_hand(
        &mut self,
        hand: &[crate::mesher::Vertex],
        view: Mat4,
        out: &mut Vec<crate::mesher::Vertex>,
    ) {
        let same = self.hand.len() == hand.len()
            && self
                .hand
                .iter()
                .zip(hand)
                .all(|(a, b)| a.layer == b.layer && a.uv == b.uv);
        if same {
            let back = view.inverse();
            out.extend(self.hand.iter().zip(hand).map(|(before, now)| {
                let then = self.hand_view.transform_point3(before.pos.into());
                let mid = (then + view.transform_point3(now.pos.into())) * 0.5;
                crate::mesher::Vertex {
                    pos: back.transform_point3(mid).into(),
                    ..*now
                }
            }));
        } else {
            out.extend_from_slice(hand);
        }
        self.hand.clear();
        self.hand.extend_from_slice(hand);
        self.hand_view = view;
    }

    /// This frame's entity vertices (relative to `camera`) and the entity ids of their
    /// spans (`Frame::entity_motion`), for their own motion vectors; `atlas`: the
    /// entities' textures. Before `generate`, every frame.
    pub fn track_entities(
        &mut self,
        device: &wgpu::Device,
        atlas: &wgpu::TextureView,
        entities: &[crate::mesher::Vertex],
        spans: &[(u32, u64)],
        camera: DVec3,
    ) {
        self.motion
            .get_or_insert_with(|| motion::ObjectMotion::new(device, Some(atlas.clone()), false))
            .track(entities, spans, camera);
    }

    /// This frame's unjittered clip space to the last frame's, from their `view_proj`s
    /// (relative to `camera`); `None` on the first frame.
    pub fn camera_motion(
        &mut self,
        view_proj: Mat4,
        camera: DVec3,
        warp: Option<WorldWarp>,
    ) -> Option<(Mat4, WarpedMotion)> {
        let current = view_proj.as_dmat4();
        let warp = warp.filter(WorldWarp::is_valid);
        let previous = self.previous.replace((current, camera, warp));
        previous.map(|(p, pc, pw)| {
            (
                super::world_post::reprojection(p, pc, current, camera).as_mat4(),
                WarpedMotion::new((p, pc, pw), (current, camera, warp)),
            )
        })
    }

    /// Asks the hooked generator, if any, how many frames it makes before this one, at the
    /// start of a frame where it may make some (`can`).
    pub fn ask_mod(
        &mut self,
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
        can: bool,
    ) -> u32 {
        let before = self.by_mod();
        self.by_mod = match slot::listener().filter(|_| can && !self.mod_no_room) {
            Some(generator) => {
                let size = [config.width, config.height];
                let format = config.format.remove_srgb_suffix();
                let mut ask = slot::FrameGenerationRequest::new(device, size, format);
                (generator.request)(&mut ask);
                ask.made()
            }
            None => 0,
        };
        if self.by_mod() != before {
            self.previous = None; // Whoever makes them now has not seen the last frame.
            if self.by_mod() {
                self.gpu = None;
                self.motion = None;
            }
        }
        self.by_mod
    }

    /// Whether a mod makes frames before this one: it reads the motion per pixel.
    pub fn by_mod(&self) -> bool {
        self.by_mod > 0
    }

    /// Frames to draw into, from the present thread's (started for this `config`'s surface) or,
    /// offscreen, the offscreen target and some of its own. `None` once the present thread
    /// failed or died: it is stopped and frame generation `paused`.
    pub fn frames(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: Option<&Arc<wgpu::Surface<'static>>>,
        offscreen: Option<&wgpu::Texture>,
        window: &Arc<winit::window::Window>,
        config: &wgpu::SurfaceConfiguration,
    ) -> Option<Frames> {
        let by_mod = self.by_mod();
        let made = self.by_mod.max(1) as usize;
        let frames = if let Some(surface) = surface {
            let same = |p: &Presenter| p.config == *config && p.by_mod == by_mod;
            if !self.presenter.as_ref().is_some_and(same) {
                self.stop_presenter();
                if self.stalled() {
                    self.stop();
                    return None;
                }
            }
            let presenter = self.presenter.get_or_insert_with(|| {
                Presenter::start(
                    device,
                    queue,
                    surface.clone(),
                    window.clone(),
                    config,
                    by_mod,
                )
            });
            if presenter.failed() {
                None
            } else {
                match presenter.free.recv_timeout(PRESENT_TIMEOUT) {
                    Ok(frames) => Some(frames),
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.presenter_timed_out();
                        None
                    }
                }
            }
        } else {
            let size = frame_size(config);
            let format = config.format.remove_srgb_suffix();
            let mut frames = (self.offscreen.take())
                .filter(|f| f.by_mod == by_mod)
                .filter(|f| {
                    (f.made.iter()).all(|p| {
                        p.texture.size() == size
                            && p.texture.format().remove_srgb_suffix() == format
                    })
                })
                .unwrap_or_else(|| Frames::new(device, config, by_mod));
            if let Some(real) = offscreen {
                frames.real = real.clone().into();
            }
            Some(frames)
        };
        let Some(mut frames) = frames else {
            self.stop();
            self.paused = true;
            return None;
        };
        frames.room_for(made, device, queue, config);
        if by_mod
            && (self.mod_world.as_ref()).is_none_or(|w| {
                w.texture.size() != frame_size(config)
                    || w.texture.format() != config.format.remove_srgb_suffix()
            })
        {
            self.mod_world = Some(mod_frame(device, queue, config));
        }
        Some(frames)
    }

    /// Keeps `real` as it is, before the hand and the HUD, for the mod that makes frames.
    pub fn keep_world(&self, encoder: &mut wgpu::CommandEncoder, real: &wgpu::Texture) {
        if let Some(world) = &self.mod_world {
            encoder.copy_texture_to_texture(
                real.as_image_copy(),
                world.texture.as_image_copy(),
                real.size(),
            );
        }
    }

    /// The world's target at the screen's size this frame, where `Post::finish` draws, in
    /// the frame's `format`.
    pub fn world(
        &mut self,
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
        format: wgpu::TextureFormat,
        hdr: bool,
    ) -> wgpu::TextureView {
        let size = [config.width, config.height];
        // Match the attachment selected by draw_generated for both the reset
        // copy and the interpolated frame. The PQ surface is a later pass.
        let present_format = if hdr {
            format
        } else {
            config.format.remove_srgb_suffix()
        };
        if self.gpu.as_ref().is_none_or(|g| {
            g.size != size || g.format != format || g.present_format != present_format
        }) {
            let world = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Frame generation world"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    // COPY_SRC: the interpolation keeps it as the previous frame.
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default());
            let interpolation = interpolation::Interpolation::new(device, size);
            let present = super::world_post::Post::new(device, present_format);
            let present_world = present.bind(device, &world);
            let present_output = present.bind(device, interpolation.output());
            self.gpu = Some(Gpu {
                size,
                format,
                present_format,
                flow: optical_flow::OpticalFlow::new(device, size),
                present,
                present_world,
                present_output,
                interpolation,
                world,
                reset: true,
            });
        }
        self.gpu.as_ref().expect("made above").world.clone()
    }

    /// Copy this frame's world onto `screen` for the real frame, or the made frame's
    /// (`made`, after `generate`).
    pub fn show_world(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        made: bool,
    ) {
        let gpu = self.gpu.as_ref().expect("world() ran this frame");
        let group = if made {
            &gpu.present_output
        } else {
            &gpu.present_world
        };
        gpu.present.finish_with(encoder, screen, group, None);
    }

    /// Draw the made frame's world onto `generated`. `peak`: on the float frame, the
    /// display's peak in paper whites (`OpticalFlow::dispatch`). Returns false when there is
    /// no made frame (the first after a reset): `generated` then holds this frame's world.
    pub fn generate(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        generated: &wgpu::TextureView,
        camera: &Camera,
        peak: Option<f32>,
    ) -> bool {
        let gpu = self.gpu.as_mut().expect("world() ran this frame");
        let reset = gpu.reset || camera.reproject.is_none();
        let (reproject, warped) = camera
            .reproject
            .unwrap_or((Mat4::IDENTITY, bytemuck::Zeroable::zeroed()));
        let motion = self
            .motion
            .as_mut()
            .expect("track_entities() ran this frame");
        motion.prepare(
            device,
            queue,
            camera.render_size,
            camera.jittered,
            camera.view_proj,
            reproject * camera.view_proj,
            camera.world_warp,
            warped,
        );
        let object_motion = motion.draw(device, encoder, &camera.depth);
        gpu.flow
            .dispatch(device, queue, encoder, &gpu.world, peak, reset);
        gpu.interpolation.dispatch(
            device,
            queue,
            encoder,
            &interpolation::Inputs {
                color: &gpu.world,
                depth: &camera.depth,
                render_size: camera.render_size,
                jitter: camera.jitter,
                reproject,
                motion: warped,
                object_motion: &object_motion,
                near: camera.near,
                far: camera.far,
                fov_y: camera.fov_y,
                reset,
                flow_vectors: gpu.flow.vectors(),
                scene_change: gpu.flow.scene_change(),
            },
        );
        gpu.reset = false;
        if debug() == Some("motion") {
            let group = gpu.present.bind(device, &object_motion);
            gpu.present.finish_with(encoder, generated, &group, None);
            return true;
        }
        if reset {
            gpu.present
                .finish_with(encoder, generated, &gpu.present_world, None);
        } else {
            gpu.present
                .finish_with(encoder, generated, &gpu.present_output, None);
        }
        !reset
    }

    /// The present thread presented a frame.
    pub fn shown(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|p| p.shown.load(Ordering::Relaxed))
    }

    /// Hand this frame's frames to the present thread, after its submission (`drawn`): the
    /// first `made` made ones go first.
    pub fn present(&mut self, frames: Frames, made: usize, drawn: Option<wgpu::SubmissionIndex>) {
        let now = Instant::now();
        self.real += 1;
        self.made += if generated_only() { 0 } else { made as u32 };
        if now - self.shown_since >= Duration::from_millis(500) {
            self.made_share = Some(self.made as f32 / self.real as f32);
            (self.real, self.made, self.shown_since) = (0, 0, now);
        }
        let Some(presenter) = &self.presenter else {
            self.offscreen = Some(frames);
            return;
        };
        if let Some(send) = &presenter.send {
            // Wait for the one queue slot here, just as a capacity-one send
            // would. With three sets this can block before the free list does.
            if let Err(error) = presenter.slot.recv_timeout(PRESENT_TIMEOUT) {
                if error == mpsc::RecvTimeoutError::Timeout {
                    self.presenter_timed_out();
                }
                self.stop();
                self.paused = true;
                return;
            }
            // A mod's work comes after the frame's own and is shown first: not before it is done.
            let drawn = drawn.filter(|_| frames.by_mod);
            let _ = send.send(Shown {
                frames,
                made,
                drawn,
            });
        }
    }
}

impl super::Renderer {
    /// A native pack's post chain on the world just drawn, with and without frame generation. Under
    /// `[frame] antialiasing = "engine"` TAA, while it is on, resolves the picture the last pass
    /// drew; else that pass draws the picture as without the key.
    pub(super) fn run_native_post(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: (&wgpu::TextureView, &wgpu::TextureView),
        window: [u32; 2],
        camera: glam::DVec3,
        motion: Option<&wgpu::TextureView>,
    ) {
        let Some(native) = &mut self.external else {
            return;
        };
        let taa = (self.executor.is_some_and(|c| c.chain_resolve))
            .then(|| self.world_post.taa_output())
            .flatten();
        native.run_post(external::WorldPost {
            device: &self.device,
            encoder,
            world,
            size: self.world_post.size().unwrap_or([1, 1]),
            display: self.world_post.resolved_size().unwrap_or([1, 1]),
            window,
            scene: self.ray_scene.as_ref().map(|s| (s, camera)),
            motion,
            taa,
        });
        if let Some((drawn, picture)) = taa.and_then(|_| native.taa_source()) {
            self.world_post.set_taa_source(&self.device, &drawn);
            self.world_post.resolve_taa_onto(
                &self.device,
                &self.queue,
                &mut self.uploads,
                encoder,
                picture.texture(),
                self.own_timing.as_mut(),
            );
        } else if taa.is_some() {
            // No video memory for the pack's targets: the history skips this frame, so it starts again.
            self.world_post.forget_history();
        }
    }

    /// Frame generation's part of a frame once the world is drawn (`scaled`): the world at the
    /// screen's size becomes the real frame's on `view_target` (`target`'s), and the made
    /// frame is drawn onto `generated`, the hand and HUD over it (`overlay`) as over the real
    /// one. Returns whether there is a made frame.
    ///
    /// With HDR output the made frame's world is light, as the real one's: it takes the frame
    /// first and goes through the same passes, the tone curve, the HUD's layer and the last
    /// pass into `generated`, so the two match in brightness, tone curve and HUD; then this
    /// frame's world takes the frame. Under `HORIZON_FRAMEGEN_DEBUG` it is the made frame's
    /// world again, so screenshots, drawn from HDR's targets, show the made frame too.
    pub(super) fn draw_generated(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &super::Frame,
        camera: &Camera,
        overlay: &super::Overlay,
        (view_target, target, generated): (&mut wgpu::TextureView, &mut wgpu::Texture, &Picture),
    ) -> bool {
        let format = self.output.frame.format;
        let world = self
            .frame_gen
            .world(&self.device, &self.config, format, self.hdr.is_some());
        // A native pack composes the picture itself: its post chain ran in the
        // frame (`run_post` on the scaled world), and its output pass replaces
        // the engine's resolve wherever the picture lands — the frame's world
        // (what optical flow and the interpolation see, at the frame's format)
        // and the real frame — so no vanilla picture leaks into the made ones.
        let native_tonemap = self.executor.is_some() && self.external.is_some() && !frame.title;
        // A pack without post passes reads the engine's resolve of the world.
        let engine_resolve = self.executor.as_ref().is_some_and(|c| c.engine_resolve);
        let resolved = (native_tonemap && engine_resolve)
            .then(|| {
                (self.world_post).resolve_taa_staged(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    encoder,
                    self.own_timing.as_mut(),
                )
            })
            .flatten()
            .or_else(|| {
                let fxaa = (native_tonemap && engine_resolve && self.world_post.antialias)
                    .then(|| self.world_post.resolved(&self.device))
                    .flatten()?;
                self.world_post.finish(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    encoder,
                    &fxaa,
                    self.own_timing.as_mut(),
                );
                Some(fxaa)
            });
        if !native_tonemap {
            let timing = self.own_timing.as_mut();
            self.world_post.finish(
                &self.device,
                &self.queue,
                &mut self.uploads,
                encoder,
                &world,
                timing,
            );
        } else {
            let native = self.external.as_mut().expect("checked above");
            native.run_output(external::WorldOutput {
                device: &self.device,
                encoder,
                screen: &world,
                resolved: resolved.as_ref(),
            });
        }
        let peak = self
            .hdr
            .as_ref()
            .map(|h| (h.peak / h.paper_white.max(1.0)).max(1.0));
        let mut gen_onto = peak.is_none().then(|| {
            if native_tonemap {
                let native = self.external.as_mut().expect("checked above");
                native.run_output(external::WorldOutput {
                    device: &self.device,
                    encoder,
                    screen: view_target,
                    resolved: resolved.as_ref(),
                });
            } else {
                self.frame_gen.show_world(encoder, view_target, false);
            }
            (generated.view.clone(), generated.texture.clone())
        });
        let (device, queue) = (&self.device, &self.queue);
        let made = {
            let made_view = gen_onto.as_ref().map_or(&*view_target, |(v, _)| v);
            self.frame_gen
                .generate(device, queue, encoder, made_view, camera, peak)
        };
        // With HDR output, a reset's world too under the debug view, which shows `generated`.
        if made || peak.is_some() && generated_only() {
            match &mut gen_onto {
                Some((view, tex)) => self.draw_overlay(encoder, frame, view, tex, overlay),
                None => self.draw_overlay(encoder, frame, view_target, target, overlay),
            };
            if let Some(hdr) = &self.hdr {
                hdr.present_staged(&mut self.uploads, encoder, &generated.texture, None);
            }
        }
        if peak.is_some() {
            let debug = made && generated_only();
            if native_tonemap && !debug {
                let native = self.external.as_mut().expect("checked above");
                native.run_output(external::WorldOutput {
                    device: &self.device,
                    encoder,
                    screen: view_target,
                    resolved: None,
                });
            } else {
                self.frame_gen.show_world(encoder, view_target, debug);
            }
        }
        made
    }

    /// Has the hooked generator make the frames before this one, once it is drawn whole; how
    /// many there are to show.
    pub(super) fn generate_by_mod(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frames: &Frames,
    ) -> usize {
        let made = self.frame_gen.by_mod as usize;
        let (Some(generator), Some(world), Some(drawn)) = (
            slot::listener(),
            &self.frame_gen.mod_world,
            &self.frame_gen.mod_input,
        ) else {
            self.frame_gen.previous = None; // The mod has not seen this frame.
            return 0;
        };
        let views: Vec<_> = (frames.made[..made].iter())
            .map(|p| p.view.clone())
            .collect();
        let mut frame = slot::NativeFrameGeneration::new(
            (&self.device, &self.queue),
            encoder,
            self.world_post.head(),
            (&frames.real.view, &world.view),
            &views,
            drawn,
        );
        (generator.generate)(&mut frame);
        if frame.is_handled() && !frame.reset {
            made
        } else {
            0
        }
    }

    /// Hands this frame's frames to the present thread (`FrameGen::present`); once it has
    /// presented, HDR output has shown a frame (`hdr_start`).
    pub(super) fn present_generated(
        &mut self,
        frames: Frames,
        made: usize,
        drawn: Option<wgpu::SubmissionIndex>,
    ) {
        // wgpu keeps the textures its own commands use, not the views a mod's raw ones do.
        if let Some(input) = self.frame_gen.mod_input.take() {
            let world = self.frame_gen.mod_world.clone();
            let pictures: Vec<_> = frames.made.iter().chain([&frames.real]).cloned().collect();
            self.queue
                .on_submitted_work_done(move || drop((input, world, pictures)));
        }
        self.frame_gen.present(frames, made, drawn);
        if self.frame_gen.shown() {
            self.drop_hdr_marker();
        }
    }
}

/// A texture frames are drawn into, and its view without sRGB conversion, as every pass sees it.
#[derive(Clone)]
pub(in crate::gfx) struct Picture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl From<wgpu::Texture> for Picture {
    fn from(texture: wgpu::Texture) -> Self {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(texture.format().remove_srgb_suffix()),
            ..Default::default()
        });
        Self { texture, view }
    }
}

/// What one real frame is drawn into, and those made before it.
pub(in crate::gfx) struct Frames {
    pub real: Picture,
    /// Horizon's one, or a mod's: as many as it asked for, and what is left of when it asked
    /// for more.
    pub made: Vec<Picture>,
    /// A mod makes them (`render_slots::frame_generation`).
    pub by_mod: bool,
}

impl Frames {
    fn new(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration, by_mod: bool) -> Self {
        Self {
            real: frame(device, config).into(),
            made: Vec::new(),
            by_mod,
        }
    }

    /// Has at least `count` made frames to draw into.
    fn room_for(
        &mut self,
        count: usize,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &wgpu::SurfaceConfiguration,
    ) {
        while self.made.len() < count {
            self.made.push(if self.by_mod {
                mod_frame(device, queue, config)
            } else {
                frame(device, config).into()
            });
        }
    }
}

/// A frame to present in the swapchain's format. With HDR this receives
/// the last pass, after the world and overlays have been drawn.
fn frame(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Frame generation frame"),
        size: frame_size(config),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: FRAME_USES,
        view_formats: &config.view_formats,
        texture_binding_view_dimension: None,
    })
}

const FRAME_USES: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);

fn frame_size(config: &wgpu::SurfaceConfiguration) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: config.width,
        height: config.height,
        depth_or_array_layers: 1,
    }
}

/// A frame for a mod to make: copied to the swapchain as it is, and written from compute where
/// the device can, which no `Srgb` texture can be.
fn mod_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    config: &wgpu::SurfaceConfiguration,
) -> Picture {
    let format = config.format.remove_srgb_suffix();
    let storage = match format {
        wgpu::TextureFormat::Bgra8Unorm => device
            .features()
            .contains(wgpu::Features::BGRA8UNORM_STORAGE),
        format => format == wgpu::TextureFormat::Rgba8Unorm,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Frame generation frame of a mod"),
        size: frame_size(config),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: match storage {
            true => FRAME_USES | wgpu::TextureUsages::STORAGE_BINDING,
            false => FRAME_USES,
        },
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    // wgpu clears a texture it saw nothing write before it reads it, and it sees none of a
    // mod's raw commands: written once here, it is left alone.
    let picture = Picture::from(texture);
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Frame generation frame of a mod"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &picture.view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    queue.submit([encoder.finish()]);
    picture
}

/// One real frame for the present thread: the first `made` of its made frames, then itself.
struct Shown {
    frames: Frames,
    made: usize,
    /// The graphics card's last work on them, where showing them waits for it.
    drawn: Option<wgpu::SubmissionIndex>,
}

/// When each frame is shown, so that they follow each other evenly whatever their number.
struct Pace {
    /// The next one's time.
    due: Instant,
    /// When the last real frame's first one was due.
    first: Option<Instant>,
    /// The time between two real frames, zero until it is known.
    period: Duration,
}

impl Pace {
    fn new(now: Instant) -> Self {
        Self {
            due: now,
            first: None,
            period: Duration::ZERO,
        }
    }

    /// `count` frames to show are `ready`: the time between two of them. The first one shows
    /// `at_once`, or waits for its time.
    fn begin(&mut self, ready: Instant, count: usize, at_once: bool) -> Duration {
        if at_once {
            self.due = ready;
        }
        // Ready before their time, they waited for this thread: go faster. Late, they tell
        // the real pace. One long frame counts for little: too long a period holds the next
        // frames back, and only shrinks slowly.
        self.period = match self.first {
            None => Duration::ZERO,
            Some(first) if self.period.is_zero() => (ready - first).min(Duration::from_millis(16)),
            Some(_) if ready < self.due => self.period.mul_f32(0.97),
            Some(first) => {
                self.period.mul_f32(0.8) + (ready - first).min(self.period * 2).mul_f32(0.2)
            }
        }
        .min(Duration::from_millis(250));
        self.first = Some(self.due.max(ready));
        self.period / count as u32
    }

    /// How long to wait at `now` for the next frame's time; the one after comes a `step` later.
    fn wait(&mut self, now: Instant, step: Duration) -> Duration {
        let wait = self.due.saturating_duration_since(now);
        self.due = self.due.max(now) + step;
        wait
    }
}

/// Whether the present thread may call `Window::pre_present_notify`.
///
/// On macOS winit implements that call as `dispatch_sync` onto the main queue,
/// and the callback it runs there is empty. This thread is not the main thread.
/// The main thread is blocked in the pair channel until `show` returns, so the
/// sync never runs and the window stops (spinning cursor). Wayland is the
/// platform that uses the notify.
fn notify_before_present(vsync: bool) -> bool {
    vsync && cfg!(not(target_os = "macos"))
}

/// The thread that copies frames to the swapchain and presents them on time.
struct Presenter {
    config: wgpu::SurfaceConfiguration,
    by_mod: bool,
    send: Option<mpsc::Sender<Shown>>,
    slot: mpsc::Receiver<()>,
    free: mpsc::Receiver<Frames>,
    /// The surface gave something other than a frame: the renderer takes it back.
    failed: Arc<AtomicBool>,
    /// A frame was presented.
    shown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Presenter {
    fn start(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: Arc<wgpu::Surface<'static>>,
        window: Arc<winit::window::Window>,
        config: &wgpu::SurfaceConfiguration,
        by_mod: bool,
    ) -> Self {
        // One set waiting at most: the renderer then waits as for a swapchain image.
        let (send, receive) = mpsc::channel::<Shown>();
        let (available, slot) = mpsc::channel();
        let _ = available.send(());
        let (give, free) = mpsc::channel();
        for _ in 0..SETS {
            let _ = give.send(Frames::new(device, config, by_mod));
        }
        let (device, queue) = (device.clone(), queue.clone());
        let vsync = config.present_mode == wgpu::PresentMode::Fifo;
        let failed = Arc::new(AtomicBool::new(false));
        let failed_here = failed.clone();
        let shown = Arc::new(AtomicBool::new(false));
        let shown_here = shown.clone();
        let thread = thread::Builder::new()
            .name("Frame generation present".into())
            .spawn(move || {
                let show = |texture: &wgpu::Texture| {
                    if failed_here.load(Ordering::Relaxed) {
                        return;
                    }
                    // Anything but a frame (outdated, lost, occluded...): the renderer
                    // stops this thread and acquires itself, handling it as it does
                    // without frame generation. A suboptimal frame still shows.
                    // This runs off the main thread. On macOS the Metal acquire must
                    // not call into AppKit here, and `nextDrawable` must be able to
                    // time out: the main thread waits on this thread for targets.
                    let target = match surface.get_current_texture() {
                        wgpu::CurrentSurfaceTexture::Success(t) => t,
                        wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                            failed_here.store(true, Ordering::Relaxed);
                            t
                        }
                        _ => {
                            failed_here.store(true, Ordering::Relaxed);
                            return;
                        }
                    };
                    let mut encoder = device.create_command_encoder(&Default::default());
                    encoder.copy_texture_to_texture(
                        texture.as_image_copy(),
                        target.texture.as_image_copy(),
                        target.texture.size(),
                    );
                    queue.submit([encoder.finish()]);
                    if notify_before_present(vsync) {
                        window.pre_present_notify();
                    }
                    queue.present(target);
                    shown_here.store(true, Ordering::Relaxed);
                };
                let mut pace = Pace::new(Instant::now());
                while let Ok(Shown {
                    frames,
                    made,
                    drawn,
                }) = receive.recv()
                {
                    if available.send(()).is_err() {
                        break;
                    }
                    // Spaced by when they are drawn: handed over earlier, they would all come
                    // out at once.
                    if let Some(index) = drawn {
                        let _ = device.poll(wgpu::PollType::Wait {
                            submission_index: Some(index),
                            timeout: Some(Duration::from_millis(100)),
                        });
                    }
                    let made = &frames.made[..made];
                    let pictures: Vec<_> = if generated_only() && !made.is_empty() {
                        made.iter().collect()
                    } else {
                        made.iter().chain([&frames.real]).collect()
                    };
                    let step = pace.begin(Instant::now(), pictures.len(), !by_mod);
                    for picture in pictures {
                        // ponytail: sleep pacing; a spin for the last half millisecond
                        // if it shows uneven on some systems.
                        thread::sleep(pace.wait(Instant::now(), step));
                        show(&picture.texture);
                    }
                    if give.send(frames).is_err() {
                        break;
                    }
                }
                drop(surface);
                drop(give);
            })
            .expect("spawn the frame generation present thread");
        Self {
            config: config.clone(),
            by_mod,
            send: Some(send),
            slot,
            free,
            failed,
            shown,
            thread: Some(thread),
        }
    }

    /// The surface failed it or the thread died (a panic).
    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed) || self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.failed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::Vertex;
    use glam::Vec3;

    fn vertex(pos: Vec3) -> Vertex {
        Vertex {
            pos: pos.into(),
            ..bytemuck::Zeroable::zeroed()
        }
    }

    #[test]
    fn stopping_a_stuck_presenter_returns_to_the_window_loop() {
        // Model a present that needs the window thread to process a message.
        // The watchdog releases it even if stop waits forever for the worker.
        let (resume, blocked) = mpsc::channel();
        let (give, free) = mpsc::channel();
        let worker = thread::spawn(move || {
            let resumed = blocked.recv_timeout(Duration::from_secs(5)).is_ok();
            drop(give);
            assert!(resumed);
        });
        let mut fg = FrameGen::new(true);
        fg.presenter = Some(Presenter {
            config: wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                format: wgpu::TextureFormat::Rgb10a2Unorm,
                width: 1,
                height: 1,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats: vec![],
                color_space: wgpu::SurfaceColorSpace::default(),
            },
            by_mod: false,
            send: None,
            slot: mpsc::channel().1,
            free,
            failed: Arc::new(AtomicBool::new(false)),
            shown: Arc::new(AtomicBool::new(false)),
            thread: Some(worker),
        });
        fg.stop();
        assert!(fg.surface_busy());
        assert!(
            resume.send(()).is_ok(),
            "stop waited for the blocked worker"
        );
        fg.stop_to_configure();
        assert!(fg.stalled());
        fg.stalled.take().unwrap().join().unwrap();
    }

    /// A mod whose frames had no room leaves Horizon's own free to be made, and the other way
    /// round; both may try again once the surface is configured.
    #[test]
    fn no_room_stops_only_who_was_making_frames() {
        for by_mod in [2, 0] {
            let mut frame_gen = FrameGen::new(true);
            frame_gen.by_mod = by_mod;
            frame_gen.out_of_room();
            assert_eq!(frame_gen.mod_no_room, by_mod > 0);
            assert_eq!(frame_gen.no_room, by_mod == 0);
            assert!(!frame_gen.by_mod());
            frame_gen.stop_to_configure();
            assert!(!frame_gen.mod_no_room && !frame_gen.no_room);
        }
    }

    /// Frames ready on time come out evenly, however many are made; a set that was ready
    /// before its time makes the pace faster.
    #[test]
    fn frames_are_shown_evenly_spaced() {
        for count in [2, 4, 6] {
            let start = Instant::now();
            let mut pace = Pace::new(start);
            let real = Duration::from_millis(12);
            let mut shown = Vec::new();
            for i in 1..200 {
                let mut now = start + real * i;
                let step = pace.begin(now, count, false);
                for _ in 0..count {
                    now += pace.wait(now, step);
                    shown.push(now);
                }
            }
            for pair in shown[shown.len() - 60..].windows(2) {
                let gap = (pair[1] - pair[0]).as_secs_f32() * count as f32 / real.as_secs_f32();
                assert!((0.9..1.1).contains(&gap), "x{count}: {gap}");
            }
            let before = pace.period;
            let early = pace.due - Duration::from_millis(1);
            pace.begin(early, count, false);
            assert!(pace.period < before);
        }
    }

    /// Evenly spaced from the second set on. A long frame, the first one or a later one, does
    /// not hold back those after it: they only come faster for a while, to catch up.
    #[test]
    fn a_long_frame_does_not_slow_the_next_ones() {
        let real = Duration::from_millis(12);
        let long = Duration::from_millis(200);
        for long_at in [None, Some(1), Some(50)] {
            let mut now = Instant::now();
            let mut pace = Pace::new(now);
            for i in 0..100 {
                now += if long_at == Some(i) { long } else { real };
                let step = pace.begin(now, 2, false);
                if i > 0 {
                    let gap = step.as_secs_f32() * 2.0 / real.as_secs_f32();
                    assert!(gap < 1.4, "{long_at:?}, set {i}: {gap}");
                    assert!(long_at.is_some() || gap > 0.9, "set {i}: {gap}");
                }
                pace.wait(now, step);
                pace.wait(now, step);
            }
        }
    }

    /// Horizon's own made frame never waits; the real one comes half a real frame later.
    #[test]
    fn horizon_s_made_frame_shows_at_once() {
        let mut now = Instant::now();
        let mut pace = Pace::new(now);
        pace.begin(now, 2, true);
        for real in [12, 12, 5, 12].map(Duration::from_millis) {
            now += real;
            let step = pace.begin(now, 2, true);
            assert_eq!(pace.wait(now, step), Duration::ZERO);
            assert_eq!(pace.wait(now, step), step);
        }
    }

    /// macOS must not hop to the main queue from the present thread. That hop is
    /// what froze the window with upscaling and frame generation on.
    #[test]
    fn the_present_thread_does_not_wait_on_the_main_queue() {
        assert!(!notify_before_present(false));
        assert_eq!(notify_before_present(true), cfg!(not(target_os = "macos")));
    }

    /// A swing lands halfway; a hand still on screen while the camera turns stays still;
    /// another item shows as it is.
    #[test]
    fn the_made_frame_s_hand_is_halfway_on_screen() {
        let mut fg = FrameGen::new(true);
        let mut out = Vec::new();
        fg.halfway_hand(
            &[vertex(Vec3::new(0.0, 0.0, -1.0))],
            Mat4::IDENTITY,
            &mut out,
        );
        fg.halfway_hand(
            &[vertex(Vec3::new(0.4, 0.0, -1.0))],
            Mat4::IDENTITY,
            &mut out,
        );
        assert!((Vec3::from(out[1].pos) - Vec3::new(0.2, 0.0, -1.0)).length() < 1e-6);
        // The camera turned: the vertex turned with it, the same on screen.
        let turned = Mat4::from_rotation_y(0.3);
        let on_screen = Vec3::new(0.4, 0.0, -1.0);
        let pos = turned.inverse().transform_point3(on_screen);
        fg.halfway_hand(&[vertex(pos)], turned, &mut out);
        assert!((Vec3::from(out[2].pos) - pos).length() < 1e-6);
        let mut other = vertex(Vec3::ZERO);
        other.uv = [0.5, 0.5];
        fg.halfway_hand(&[other], turned, &mut out);
        assert_eq!(out[3].pos, [0.0; 3]);
    }
}
