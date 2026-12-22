//! Frame generation (a Horizon setting, off by default): FSR 3.1's frame interpolation
//! makes a frame halfway between each two real ones. The world, without the hand and
//! HUD, is kept at the screen's size each frame; optical flow and the interpolation run
//! on it, the hand and HUD are drawn over the made frame as over the real one, and a
//! present thread shows the made frame, then the real one half a real frame later.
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

/// Frames to draw into: a pair being drawn, a pair waiting and a pair being shown.
const FRAMES: usize = 6;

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
    /// Its frames or targets had no room (#13624): off until the surface is configured again
    /// (`stop_to_configure`).
    pub no_room: bool,
    gpu: Option<Gpu>,
    presenter: Option<Presenter>,
    /// When the last real frame was handed over, and the time between real frames.
    last: Option<Instant>,
    interval: Duration,
    /// The last frame's unjittered `view_proj` and camera.
    previous: Option<(DMat4, DVec3, Option<WorldWarp>)>,
    /// The last frame's hand vertices and the bob and view they were drawn with.
    hand: Vec<crate::mesher::Vertex>,
    hand_view: Mat4,
    /// Offscreen, the frame the made frame is drawn into.
    offscreen_generated: Option<wgpu::Texture>,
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
            gpu: None,
            presenter: None,
            last: None,
            interval: Duration::from_millis(16),
            previous: None,
            hand: Vec::new(),
            hand_view: Mat4::IDENTITY,
            offscreen_generated: None,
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
        self.stop();
    }

    /// There was no room for its frames or targets: stopped, nothing it made is kept, and it
    /// is off until the surface is configured again.
    pub(super) fn out_of_room(&mut self) {
        self.stop();
        self.gpu = None;
        self.offscreen_generated = None;
        self.motion = None;
        self.no_room = true;
    }

    /// Ends frame generation's frames and present thread: before the surface is
    /// reconfigured or the renderer acquires from it itself.
    pub fn stop(&mut self) {
        self.presenter = None;
        self.made_share = None;
        (self.real, self.made) = (0, 0);
        self.last = None;
        self.previous = None;
        self.hand.clear();
        if let Some(motion) = &mut self.motion {
            motion.reset();
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.reset = true;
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

    /// Frames to draw the real and the made frame into, from the present thread's
    /// (started for this `config`'s surface) or, offscreen, the offscreen target and
    /// one of its own. `None` once the present thread failed or died: it is stopped and
    /// frame generation `paused`.
    pub fn frames(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: Option<&Arc<wgpu::Surface<'static>>>,
        offscreen: Option<&wgpu::Texture>,
        window: &Arc<winit::window::Window>,
        config: &wgpu::SurfaceConfiguration,
    ) -> Option<(wgpu::Texture, wgpu::Texture)> {
        let Some(surface) = surface else {
            let real = offscreen.cloned().unwrap_or_else(|| frame(device, config));
            if self
                .offscreen_generated
                .as_ref()
                .is_none_or(|t| t.size() != real.size() || t.format() != config.format)
            {
                self.offscreen_generated = Some(frame(device, config));
            }
            let generated = self.offscreen_generated.clone().expect("made above");
            return Some((real, generated));
        };
        if self.presenter.as_ref().is_some_and(|p| p.config != *config) {
            self.presenter = None;
        }
        let presenter = self.presenter.get_or_insert_with(|| {
            Presenter::start(device, queue, surface.clone(), window.clone(), config)
        });
        // A closed channel: the thread died.
        let pair = if presenter.failed() {
            None
        } else {
            presenter.free.recv().ok().zip(presenter.free.recv().ok())
        };
        if pair.is_none() {
            self.stop();
            self.paused = true;
        }
        pair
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

    /// Hand this frame's pair to the present thread, after the frame's submission: the
    /// made frame (when `made`) goes first.
    pub fn present(&mut self, real: wgpu::Texture, generated: wgpu::Texture, made: bool) {
        let now = Instant::now();
        if let Some(last) = self.last {
            // A real frame's time, smoothed: the made frame shows for half of it.
            let dt = (now - last).min(Duration::from_millis(250));
            self.interval = self.interval.mul_f32(0.9) + dt.mul_f32(0.1);
        }
        self.last = Some(now);
        self.real += 1;
        self.made += u32::from(made && !generated_only());
        if now - self.shown_since >= Duration::from_millis(500) {
            self.made_share = Some(self.made as f32 / self.real as f32);
            (self.real, self.made, self.shown_since) = (0, 0, now);
        }
        let Some(send) = self.presenter.as_ref().and_then(|p| p.send.as_ref()) else {
            return;
        };
        let pair = if generated_only() {
            Pair {
                first: None,
                second: generated,
                spare: Some(real),
                interval: self.interval,
            }
        } else if made {
            Pair {
                first: Some(generated),
                second: real,
                spare: None,
                interval: self.interval,
            }
        } else {
            Pair {
                first: None,
                second: real,
                spare: Some(generated),
                interval: self.interval,
            }
        };
        let _ = send.send(pair);
    }
}

impl super::Renderer {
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
        (view_target, target, generated): (&wgpu::TextureView, &wgpu::Texture, &wgpu::Texture),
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
        let generated_view = generated.create_view(&wgpu::TextureViewDescriptor {
            format: Some(generated.format().remove_srgb_suffix()),
            ..Default::default()
        });
        let made_onto = match peak {
            Some(_) => (view_target, target),
            None => {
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
                (&generated_view, generated)
            }
        };
        let (device, queue) = (&self.device, &self.queue);
        let made = self
            .frame_gen
            .generate(device, queue, encoder, made_onto.0, camera, peak);
        // With HDR output, a reset's world too under the debug view, which shows `generated`.
        if made || peak.is_some() && generated_only() {
            self.draw_overlay(encoder, frame, made_onto.0, made_onto.1, overlay);
            if let Some(hdr) = &self.hdr {
                hdr.present_staged(&mut self.uploads, encoder, generated, None);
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

    /// Hands this frame's pair to the present thread (`FrameGen::present`); once it has
    /// presented, HDR output has shown a frame (`hdr_start`).
    pub(super) fn present_generated(
        &mut self,
        real: wgpu::Texture,
        generated: wgpu::Texture,
        made: bool,
    ) {
        self.frame_gen.present(real, generated, made);
        if self.frame_gen.shown() {
            self.drop_hdr_marker();
        }
    }
}

/// A frame to present in the swapchain's format. With HDR this receives
/// the last pass, after the world and overlays have been drawn.
fn frame(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Frame generation frame"),
        size: wgpu::Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &config.view_formats,
        texture_binding_view_dimension: None,
    })
}

/// One real frame's frames for the present thread: `first` (the made frame) now,
/// `second` (the real one) half an `interval` later; `spare` goes straight back.
struct Pair {
    first: Option<wgpu::Texture>,
    second: wgpu::Texture,
    spare: Option<wgpu::Texture>,
    interval: Duration,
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
    send: Option<mpsc::SyncSender<Pair>>,
    free: mpsc::Receiver<wgpu::Texture>,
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
    ) -> Self {
        // One pair waiting at most: the renderer then waits as for a swapchain image.
        let (send, receive) = mpsc::sync_channel::<Pair>(1);
        let (give, free) = mpsc::channel();
        for _ in 0..FRAMES {
            let _ = give.send(frame(device, config));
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
                while let Ok(pair) = receive.recv() {
                    if let Some(first) = pair.first {
                        let shown = Instant::now();
                        show(&first);
                        let _ = give.send(first);
                        // ponytail: sleep pacing; a spin for the last half millisecond
                        // if it shows uneven on some systems.
                        let due = shown + pair.interval / 2;
                        if let Some(wait) = due.checked_duration_since(Instant::now()) {
                            thread::sleep(wait);
                        }
                    }
                    show(&pair.second);
                    let _ = give.send(pair.second);
                    if let Some(spare) = pair.spare {
                        let _ = give.send(spare);
                    }
                }
            })
            .expect("spawn the frame generation present thread");
        Self {
            config: config.clone(),
            send: Some(send),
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
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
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
