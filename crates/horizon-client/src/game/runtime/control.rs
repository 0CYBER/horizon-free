//! Commands from the control socket (`horizon-ctl`), run on the game thread.
use super::event_loop::EventLoopCtl;
use super::{Game, Screen, editor_overlay::EditorOverlay};
use horizon_client::clipboard::{self, EditShortcut};
use horizon_client::gfx::pack_timing;
use horizon_client::held::Source;
use horizon_client::{
    Result,
    items::ItemStack,
    studio::{CameraKeyframe, CameraTrack, EvaluatedPose},
};
use horizon_core::geometry::Vec3;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};
use winit::{
    event::MouseButton,
    keyboard::{Key, KeyCode, NativeKey, PhysicalKey},
};

/// The control protocol's version (`docs/api/stability.md`): before 1.0 an
/// addition makes the next patch and a breaking change the next line.
const PROTOCOL: &str = "0.1.5";

/// The command groups the game serves, as `help` chains them: what `hello` reports as its features.
const FEATURES: &[&str] = &[
    "game", "station", "blocks", "lan", "friends", "render", "sculk", "agent", "ui", "options",
    "events", "saves", "pad", "studio", "export", "audio",
];

/// One capture's snapshot as a JSON object (the `audio record` replies and
/// `audio status`'s `capture`): format and counters beside the timing counts
/// `started_stream_frame`, `ended_stream_frame`, `started_unix_ms` and
/// `started_tick` a video alignment needs.
fn capture_json(s: &horizon_client::audio::CaptureSnapshot) -> Value {
    json!({
        "active": s.active,
        "finalizing": s.finalizing,
        "failed": s.failed,
        "error": s.error,
        "path": s.path,
        "sample_rate": s.sample_rate,
        "channels": s.channels,
        "frames_written": s.frames_written,
        "frames_pushed": s.frames_pushed,
        "bytes_written": s.bytes_written,
        "started_stream_frame": s.started_stream_frame,
        "ended_stream_frame": s.ended_stream_frame,
        "started_unix_ms": s.started_unix_ms,
        "started_tick": s.started_tick,
        "duration_seconds": s.duration_seconds,
    })
}

/// `audio status`: the listener, the live output and the capture state.
fn record_status_json(snapshot: &horizon_client::audio::CaptureSnapshot) -> Value {
    let mut value = capture_json(snapshot);
    let capture_error = value
        .as_object_mut()
        .expect("capture object")
        .remove("error");
    value["capture_error"] = capture_error.unwrap_or(Value::Null);
    value["ok"] = true.into();
    value
}

fn audio_status_json(st: &horizon_client::audio::AudioStatus) -> Value {
    json!({
        "ok": true,
        "listener": { "position": st.listener, "yaw": st.listener_yaw, "pitch": st.listener_pitch },
        "live": st.live,
        "output": st.output.as_ref().map(|o| json!({
            "device": o.device_name,
            "sample_rate": o.sample_rate,
            "channels": o.channels,
            "sample_format": o.sample_format,
        })),
        "capture": capture_json(&st.capture),
    })
}

/// `hello`: the protocol the socket speaks, the game's release and the command groups it serves.
fn hello() -> Value {
    json!({
        "protocol": PROTOCOL,
        "release": horizon_core::release::VERSION,
        "features": FEATURES,
    })
}

const HELP: &[&str] = &[
    "hello                          the control protocol's version, the game's release and the command groups it serves",
    "status                         game, player, streaming and renderer state",
    "simulation                     authoritative projectiles in the owner's level",
    "server-hold on|off             hold simulation and player packets at a control-fixture barrier",
    "stall MILLISECONDS             stall the window thread (0..5000), leaving transport alive",
    "key KEY down|up|tap|repeat     press, release or auto-repeat a key (w a s d space shift ctrl e q esc f3 1-9 arrows ...)",
    "release                        release every key and mouse button",
    "mouse left|right|middle down|up|click",
    "look YAW PITCH                 set the view direction in degrees",
    "turn DYAW DPITCH               rotate the view",
    "tp X Y Z                       teleport the player",
    "hotbar 1-9                     select a hotbar slot",
    "give ITEM [COUNT]              add items to the inventory",
    "render-distance N              chunks, 2..128",
    "lod-distance N                 far surface chunks, 0 disables, up to1024",
    "time TICKS                     set the time of day",
    "summon KIND [X Y Z] [baby]     spawn a mob (in front of the player without a position)",
    "mobs [RADIUS]                  list mobs near the player with their AI state",
    "hurtlog                        the hurts taken and melee attacks made since the last call, per player (host and guests)",
    "fill X1 Y1 Z1 X2 Y2 Z2 BLOCK   set a box of loaded blocks",
    "resume                         leave the pause menu",
    "screenshot PATH                write the next frame as PNG",
    "panorama PATH [--size N] [--format cube|equirect]  360-degree capture of the world (no HUD) over six frames, as PNG(s)",
    "export start|step|stop|status  capture offscreen on a fixed clock (horizon-ctl export --help)",
    "audio status                  listener, live output format and capture state",
    "audio record start PATH       record the final output mix to a float WAV (explicit only; needs a live output stream)",
    "audio record stop             stop the recording, finalizing the WAV with its final stats",
    "audio record status           the active or last capture: counters, error, timing metadata",
    "screenshot-sequence FRAMES STEP_MS PATH|cancel  a shader pack's first frames on a set clock (HORIZON_STILL), the last as PNG",
    "chat TEXT                      send a chat line or /command as if typed",
    "type TEXT                      type into the open chat box (key enter tap sends)",
    "chat-log [N]                   the newest N chat messages (default 10)",
    "options [PAGE]                 open the options (video sound controls keybinds mouse chat accessibility language font packs mods graphics graphics-advanced graphics-hdr video-vanilla)",
    "stats [reset] [raw]            frame-time summary since the last reset (raw: every frame time too)",
    "profile [client|server] start|stop|status|mark NAME  capture the performance of the window and, in single player, its server thread to reports/ (horizon-ctl profile --help)",
    "narration                      the narrator's status and the last messages it was asked to say",
    "bench SECONDS [raw]            reset stats, wait, then reply with the summary (raw: every frame time too)",
    "fly X1 Y1 Z1 X2 Y2 Z2 SECONDS [PITCH [raw]]  fly the camera along a line at constant speed, then reply with the frame summary (raw: every frame time too)",
    "camera pose X Y Z YAW PITCH [--roll ROLL] [--fov FOV] | camera path add TIME_MS X Y Z YAW PITCH [--roll ROLL] [--fov FOV] | camera path play | camera path clear | camera off | camera status  control a view-only camera without moving the player",
    "open WORLD [SEED] [creative]   open or create a world from the title screen",
    "save                           save the world",
    "save-all                       save the world, rewriting every resident chunk",
    "connect HOST[:PORT] [NAME]     join a multiplayer server (offline mode) from the title screen",
    "chat MESSAGE                   send chat or a /command to the server",
    "disconnect                     leave the server for the server list",
    "respawn                        respawn after death on a server",
    "credits [poem] [SCROLL]        roll the credits (with the end poem), or hold them SCROLL pixels in",
    "quit                           save and exit",
];

/// A running `bench SECONDS [raw]` command.
pub struct PendingBench {
    deadline: Instant,
    reply: Sender<String>,
    raw: bool,
    cancelled: Arc<AtomicBool>,
}

/// A view-only camera pose from the control socket (`camera pose`). The player, their input,
/// movement packets and where chunks stream from stay unchanged; only the rendered view follows it.
#[derive(Clone, Copy, Debug)]
pub struct ControlCamera {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// The camera's own roll, or the game's ordinary one with `None`.
    pub roll: Option<f32>,
    /// The camera's own field of view, or the game's ordinary one with `None`.
    pub fov: Option<f32>,
}

fn parse_roll_fov_flags(
    words: &[&str],
    mut at: usize,
    usage: &str,
    command: &str,
) -> Result<(Option<f32>, Option<f32>)> {
    let mut roll = None;
    let mut fov = None;
    while at < words.len() {
        let slot = match words[at] {
            "--roll" => &mut roll,
            "--fov" => &mut fov,
            _ => return Err(usage.into()),
        };
        if slot.is_some() {
            return Err(format!("{command} repeats {}", words[at]).into());
        }
        let Some(value) = words.get(at + 1) else {
            return Err(usage.into());
        };
        *slot = Some(value.parse::<f64>()? as f32);
        at += 2;
    }
    Ok((roll, fov))
}

fn parse_control_camera(words: &[&str]) -> Result<ControlCamera> {
    const USAGE: &str = "usage: camera pose X Y Z YAW PITCH [--roll ROLL] [--fov FOV]";
    if words.len() < 7 {
        return Err(USAGE.into());
    }
    let number = |i: usize| words[i].parse::<f64>();
    let x = number(2)?;
    let y = number(3)?;
    let z = number(4)?;
    let yaw = number(5)? as f32;
    let pitch = number(6)? as f32;
    let (roll, fov) = parse_roll_fov_flags(words, 7, USAGE, "camera pose")?;
    if ![x, y, z].iter().all(|v| v.is_finite())
        || !yaw.is_finite()
        || !pitch.is_finite()
        || roll.is_some_and(|roll| !roll.is_finite())
        || fov.is_some_and(|fov| !fov.is_finite())
    {
        return Err("camera pose values must be finite".into());
    }
    Ok(ControlCamera {
        position: Vec3::new(x, y, z),
        yaw,
        pitch: pitch.clamp(-90.0, 90.0),
        roll,
        fov: fov.map(|fov| fov.clamp(1.0, 179.0)),
    })
}

/// The live view-only camera path built by `camera path` control commands. Times are
/// milliseconds after `camera path play`; interpolation reuses Studio's spline track.
#[derive(Default)]
pub struct ControlCameraPath {
    pub track: CameraTrack,
    started: Option<Instant>,
    /// Includes only fixed-clock frame time during export.
    elapsed: Duration,
    reply: Option<Sender<String>>,
}

impl ControlCameraPath {
    fn duration_ms(&self) -> Option<u32> {
        self.track.keyframes.last().map(|keyframe| keyframe.time_ms)
    }

    fn elapsed_ms(&self) -> u32 {
        self.elapsed.as_millis().min(u32::MAX as u128) as u32
    }

    fn stop(&mut self) {
        self.started = None;
        self.elapsed = Duration::ZERO;
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(json!({ "error": "camera path stopped" }).to_string());
        }
    }
}

fn parse_control_camera_keyframe(
    words: &[&str],
    previous_track_roll: f32,
    default_fov: f32,
) -> Result<CameraKeyframe> {
    const USAGE: &str = "usage: camera path add TIME_MS X Y Z YAW PITCH [--roll ROLL] [--fov FOV]";
    if words.len() < 9 {
        return Err(USAGE.into());
    }
    let time_ms = words[3].parse::<u32>()?;
    let number = |i: usize| words[i].parse::<f64>();
    let x = number(4)?;
    let y = number(5)?;
    let z = number(6)?;
    let yaw = number(7)? as f32;
    let pitch = number(8)? as f32;
    let (roll, fov) = parse_roll_fov_flags(words, 9, USAGE, "camera path add")?;
    if ![x, y, z].iter().all(|v| v.is_finite())
        || !yaw.is_finite()
        || !pitch.is_finite()
        || roll.is_some_and(|roll| !roll.is_finite())
        || fov.is_some_and(|fov| !fov.is_finite())
    {
        return Err("camera path values must be finite".into());
    }
    Ok(CameraKeyframe {
        time_ms,
        position: [x, y, z],
        yaw,
        pitch: pitch.clamp(-90.0, 90.0),
        // Studio stores the Z rotation. Camera.setRotation renders -roll.
        // An inherited value is already in the track's convention.
        roll: roll.map_or(previous_track_roll, |degrees| -degrees),
        fov: fov.unwrap_or(default_fov).clamp(1.0, 179.0),
    })
}

fn control_camera_from_pose(pose: EvaluatedPose) -> ControlCamera {
    ControlCamera {
        position: Vec3::new(pose.position.x, pose.position.y, pose.position.z),
        yaw: pose.yaw,
        pitch: pose.pitch,
        roll: Some(-pose.roll),
        fov: Some(pose.fov.clamp(1.0, 179.0)),
    }
}

fn control_camera_path_json(path: &ControlCameraPath) -> Value {
    let Some(duration_ms) = path.duration_ms() else {
        return Value::Null;
    };
    json!({
        "keyframes": path.track.len(),
        "duration_ms": duration_ms,
        "playing": path.started.is_some(),
        "time_ms": path.started.map(|_| path.elapsed_ms().min(duration_ms)),
    })
}

fn control_camera_json(camera: Option<ControlCamera>, path: &ControlCameraPath) -> Value {
    json!({
        "active": camera.is_some(),
        "position": camera.map(|c| [c.position.x, c.position.y, c.position.z]),
        "yaw": camera.map(|c| c.yaw),
        "pitch": camera.map(|c| c.pitch),
        "roll": camera.and_then(|c| c.roll),
        "fov": camera.and_then(|c| c.fov),
        "path": control_camera_path_json(path),
    })
}

/// A straight camera path at constant speed, for repeatable benchmarks: the
/// player is placed on it every frame, facing along it.
pub struct Flight {
    from: Vec3,
    to: Vec3,
    pitch: f32,
    started: Instant,
    /// Includes only fixed-clock frame time during export.
    elapsed: Duration,
    seconds: f64,
    /// Reply with every frame time too (`fly ... PITCH raw`).
    raw: bool,
    reply: Sender<String>,
    cancelled: Arc<AtomicBool>,
    /// The world's smoothed tick time each frame (the F3 server line): the
    /// server thread's when single player runs on one.
    tick_ms: Vec<f32>,
}

impl Game<'_> {
    /// Move the view-only camera along its control path; reply when playback ends.
    pub(super) fn advance_control_camera_path(&mut self) {
        let export_frame = self.export.as_ref().map(|session| session.frame_elapsed());
        let Some((pose, elapsed_ms, duration_ms, finished)) = (|| {
            let path = &mut self.control_camera_path;
            let started = path.started?;
            path.elapsed =
                export_frame.map_or_else(|| started.elapsed(), |frame| path.elapsed + frame);
            let elapsed_ms = path.elapsed_ms();
            let duration_ms = path.duration_ms()?;
            let pose = path.track.evaluate(elapsed_ms)?;
            Some((pose, elapsed_ms, duration_ms, elapsed_ms >= duration_ms))
        })() else {
            return;
        };
        self.control_camera = Some(control_camera_from_pose(pose));
        if finished {
            let path = &mut self.control_camera_path;
            path.started = None;
            path.elapsed = Duration::ZERO;
            if let Some(reply) = path.reply.take() {
                let _ = reply.send(
                    json!({
                        "ok": true,
                        "keyframes": path.track.len(),
                        "duration_ms": duration_ms,
                        "time_ms": elapsed_ms.min(duration_ms),
                    })
                    .to_string(),
                );
            }
        }
    }

    /// Move the camera along the running flight; reply when it ends.
    pub(super) fn advance_flight(&mut self) {
        if self
            .flight
            .as_ref()
            .is_some_and(|f| f.cancelled.load(Ordering::Relaxed))
        {
            self.flight = None;
            return;
        }
        let tick_ms = self
            .integrated
            .as_ref()
            .map_or(self.debug_charts.smoothed_tick_ms, |s| s.smoothed_tick_ms());
        let Some(flight) = self.flight.as_mut() else {
            return;
        };
        flight.tick_ms.push(tick_ms);
        flight.elapsed = self.export.as_ref().map_or_else(
            || flight.started.elapsed(),
            |session| flight.elapsed + session.frame_elapsed(),
        );
        let t = (flight.elapsed.as_secs_f64() / flight.seconds).min(1.0);
        let (a, b) = (flight.from, flight.to);
        let d = [b.x - a.x, b.y - a.y, b.z - a.z];
        let at = Vec3::new(a.x + d[0] * t, a.y + d[1] * t, a.z + d[2] * t);
        // Minecraft yaw: 0 faces +Z, 90 faces -X.
        let yaw = (-d[0]).atan2(d[2]).to_degrees() as f32;
        self.pitch = flight.pitch;
        if let Some(player) = self.player.as_mut() {
            player.position = at;
            player.velocity = Vec3::new(0.0, 0.0, 0.0);
            player.fall_distance = 0.0;
            // Stay where the flight ends (creative flight).
            player.flying = true;
            self.previous_position = at;
        }
        self.face_yaw(yaw);
        self.notify_export_view_move(at);
        if t >= 1.0
            && let Some(flight) = self.flight.take()
        {
            let mut summary = self.frame_stats.summary();
            self.add_async_occlusion_stats(&mut summary);
            let n = flight.tick_ms.len().max(1) as f32;
            summary["tick_ms"] = (flight.tick_ms.iter().sum::<f32>() / n).into();
            summary["tick_ms_max"] = flight.tick_ms.iter().copied().fold(0.0, f32::max).into();
            if flight.raw {
                self.add_raw_series(&mut summary);
            }
            let _ = flight.reply.send(summary.to_string());
        }
    }
    fn notify_export_view_move(&mut self, at: Vec3) {
        // The next simulation tick waits while the live server sends the new view.
        if self.export.is_some() && super::player_chunk(at) != self.streaming.center {
            self.send_export_view_position();
        }
    }

    pub(super) fn resume_flight_clock(&mut self) {
        let now = Instant::now();
        if let Some(flight) = &mut self.flight {
            flight.started = now.checked_sub(flight.elapsed).unwrap_or(now);
        }
        if let Some(started) = &mut self.control_camera_path.started {
            *started = now
                .checked_sub(self.control_camera_path.elapsed)
                .unwrap_or(now);
        }
    }

    /// The game's settings a render capture records beside the renderer's own state.
    fn render_capture_settings(&self) -> horizon_client::gfx::capture::Settings {
        let s = &self.settings;
        horizon_client::gfx::capture::Settings {
            graphics_api: format!("{:?}", s.horizon.api),
            texture_filtering: s.file.int("textureFiltering"),
            anisotropy_bit: s.file.int("maxAnisotropyBit"),
            mipmap_levels: s.mipmap_levels.max(0) as u32,
            resolution_scale: s.horizon.resolution_scale as f32 / 100.0,
            fxaa: s.horizon.fxaa,
            taa: s.horizon.taa,
            upscale: s.horizon.upscaling.ratio(),
            render_distance: self.streaming.radius,
            lod_distance: self.far_terrain_choice().0,
            resources: self.options.resources.clone(),
            atlas: horizon_client::gfx::capture::AtlasCheck::of(&self.pack.render),
        }
    }
    /// The frame summary, with the median GPU times of Horizon's own passes and of the shader
    /// pack's while they are timed.
    fn summary_with_passes(&self) -> Value {
        let mut summary = self.frame_stats.summary();
        if let Some(r) = self.renderer.as_ref() {
            add_pass_times(&mut summary, r.own_pass_times(), r.shader_pass_times());
        }
        if let Some(r) = self.renderer.as_ref().filter(|r| r.pass_detail())
            && let Some(support) = r.pass_detail_support()
            && let Value::Object(detail) =
                pack_timing::detail_json(&r.own_pass_parts(), &r.own_pass_counters(), support)
            && let Some(summary) = summary.as_object_mut()
        {
            summary.extend(detail);
        }
        self.add_async_occlusion_stats(&mut summary);
        summary
    }

    fn add_async_occlusion_stats(&self, summary: &mut Value) {
        if let Some(culler) = self.occlusion.asynchronous() {
            summary["async_occlusion_culling"] = culler.stats_value();
        }
    }

    /// Adds the allocations since the last rendered frame to the frame stats; the first frame has no mark.
    pub(super) fn record_frame_allocs(&mut self) {
        use horizon_threads::alloc_count::{here, process};
        let now = (here(), process());
        if let Some((window, all)) = self.alloc_mark.replace(now) {
            self.frame_stats
                .record_allocs(now.0.since(window), now.1.since(all), Instant::now());
        }
    }
    /// Every frame's times, and its allocations in builds that count (`raw`).
    fn add_raw_series(&self, summary: &mut Value) {
        self.frame_stats.add_series(summary);
        if horizon_threads::alloc_count::ON {
            summary["alloc_count"] = self.frame_stats.alloc_counts().into();
            summary["alloc_bytes"] = self.frame_stats.alloc_bytes().into();
        }
    }
    fn reset_frame_stats(&mut self) {
        self.frame_stats.reset();
        if let Some(r) = self.renderer.as_mut() {
            r.reset_pass_times();
        }
        if let Some(culler) = self.occlusion.asynchronous() {
            culler.reset_stats();
        }
    }
    fn drop_cancelled_benchmarks(&mut self) {
        if self
            .pending_bench
            .as_ref()
            .is_some_and(|b| b.cancelled.load(Ordering::Relaxed))
        {
            self.pending_bench = None;
        }
        if self
            .flight
            .as_ref()
            .is_some_and(|f| f.cancelled.load(Ordering::Relaxed))
        {
            self.flight = None;
        }
    }
    pub(super) fn poll_control(&mut self, event_loop: &dyn EventLoopCtl) {
        self.drop_cancelled_benchmarks();
        if let Some(bench) = self.pending_bench.take() {
            if Instant::now() >= bench.deadline {
                let mut summary = self.summary_with_passes();
                if bench.raw {
                    self.add_raw_series(&mut summary);
                }
                let _ = bench.reply.send(summary.to_string());
            } else {
                self.pending_bench = Some(bench);
            }
        }
        // Without frames too: a screenshot no frame takes fails rather than waiting for good.
        // A result still to be answered (a rebuilt renderer carries it over) is left to the
        // next frame, which answers it whether or not it is drawn.
        let renderer = self.renderer.as_mut();
        if renderer
            .as_ref()
            .is_none_or(|r| r.screenshot_result.is_none())
        {
            let not_drawn = renderer.as_ref().and_then(|r| r.not_drawn());
            super::pending_screenshot::expire(
                &mut self.pending_screenshot,
                renderer.map(|r| &mut r.screenshot),
                not_drawn,
                Instant::now(),
            );
        }
        if self.hud_throttle.ends_widgets() {
            horizon_client::widgets::end_frame(self.frames);
        }
        self.narrate_screen();
        self.poll_repro(event_loop);
        self.poll_profile();
        self.advance_agent();
        for request in self.ui_wait.ready() {
            self.answer(request, event_loop);
        }
        self.poll_control_requests(event_loop);
        // A recording made from the F3 keys or the Settings page has no socket,
        // and still wants its events.
        if self.control.is_some() || self.repro.recording_active() {
            self.watch_events();
        }
        if self.screen == Screen::Options
            && self.ui.options.page() == horizon_client::options_ui::Page::Agent
        {
            self.ui
                .options
                .set_agent_status(self.agent_status_lines(), self.repro.recording_active());
        }
    }

    pub(super) fn poll_control_requests(&mut self, event_loop: &dyn EventLoopCtl) {
        // Reply to a deferred audio stop even when no new command is queued.
        self.audio.poll_capture();
        while let Some(request) = self.control.as_ref().and_then(|c| c.try_recv()) {
            // Once per line received, not once per handler: a deferred `ui`
            // comes back through `ui_wait` and must not be traced twice.
            self.note_socket_line(&request.line);
            self.agent_command_seen();
            self.answer(request, event_loop);
            if self.pending_save.is_some() {
                break;
            }
        }
    }

    fn answer(&mut self, request: horizon_client::control::Request, event_loop: &dyn EventLoopCtl) {
        if request.cancelled.load(Ordering::Relaxed) {
            return;
        }
        let mut reply = match self.control_command_with_cancel(
            &request.line,
            &request.reply,
            &request.cancelled,
            event_loop,
        ) {
            Ok(Some(value)) => value,
            // Deferred: the command keeps its own reply channel.
            Ok(None) => return,
            Err(e) => json!({ "error": e.to_string() }),
        };
        if self.options.agent_session.is_some() && reply.get("ok").is_some() {
            reply["action"] = self.action_stamp();
        }
        let _ = request.reply.send(reply.to_string());
    }

    /// Text typed at the open screen's text box by the control socket's
    /// `type`: its `\b` is a backspace sentinel for the boxes that have always
    /// taken one, not the characters `\` and `b`. `Err` when no text box of
    /// the screen takes it.
    pub(super) fn type_into_screen(&mut self, text: &str) -> Result<()> {
        if text == "\\b" {
            match self.screen {
                Screen::WorldOptions => {
                    self.world_options_text(None);
                    return Ok(());
                }
                Screen::Inventory | Screen::Creative if self.mod_browser_typing() => {
                    self.mod_browser_text(None, true);
                    return Ok(());
                }
                Screen::Social => {
                    self.social_backspace();
                    return Ok(());
                }
                _ => {}
            }
        }
        self.type_chars_into_screen(text)
    }

    /// Characters the open screen's focused text box takes: the control
    /// socket's `type` and a key press's surviving characters (`charTyped`).
    /// Nothing here is a key — the caller drops control characters. `Err` when
    /// no text box of the screen takes them.
    pub(super) fn type_chars_into_screen(&mut self, text: &str) -> Result<()> {
        if let Some(editor) = self.active_editor_overlay() {
            match editor {
                EditorOverlay::Book => self.book_type(text),
                EditorOverlay::Sign => self.sign_input(None, Some(text)),
            }
            return Ok(());
        }
        // The title's screens: the world name, the seed, a server's address.
        // A screen opened over the title (Options, say) keeps its own text.
        if title_owns_text(&self.screen, self.title.is_some())
            && let Some(title) = &mut self.title
        {
            title.type_text(text);
            return Ok(());
        }
        match self.screen {
            Screen::Chat => self.chat_type(text),
            Screen::CommandBlock => self.command_block_type(text),
            Screen::Social => self.social_type(text),
            Screen::BlockEditor => self.block_editor_type(text),
            Screen::DebugOptions => self.debug_options_type(text),
            Screen::Options => self.options_type_text(text),
            // The port, or the game rules' search and number boxes.
            Screen::WorldOptions => self.world_options_text(Some(text)),
            Screen::Inventory | Screen::Creative if self.mod_browser_typing() => {
                self.mod_browser_text(Some(text), false)
            }
            Screen::Inventory if self.recipe_search_focused() => {
                self.recipe_text(Some(text), false)
            }
            // The anvil's rename box, while it has an input to name.
            Screen::Inventory if self.station_typing() => self.station_text(Some(text), false),
            Screen::Creative if self.creative_screen.tab().search => {
                // CreativeModeInventoryScreen.charTyped: the chat key that
                // opened the tab does not type its letter.
                if std::mem::take(&mut self.creative_ignore_text) {
                    return Ok(());
                }
                // As typed: replaces a selected query, keeps the length limit.
                self.creative_search_edit(Some(text))
            }
            _ => {
                return Err(
                    "type needs the chat screen (key t tap), a sign or book, the language search, the creative search, the anvil or World Options".into(),
                );
            }
        }
        Ok(())
    }

    pub(super) fn control_command(
        &mut self,
        line: &str,
        reply: &Sender<String>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Option<Value>> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.control_command_with_cancel(line, reply, &cancelled, event_loop)
    }

    pub(super) fn control_command_with_cancel(
        &mut self,
        line: &str,
        reply: &Sender<String>,
        cancelled: &Arc<AtomicBool>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Option<Value>> {
        // A tap's or an up's release must run even when a dialog, the sign
        // editor or a screen consumes the key, there is no world, or a
        // command handler returns an error: a lost release keeps Shift down.
        let released = released_modifier(line);
        // The socket's own key, mouse and typing commands are input, as the window's events are.
        let input = matches!(
            line.split_whitespace().next(),
            Some("key" | "mouse" | "type")
        );
        let result = self.with_user_input(input, |game| {
            game.control_command_inner(line, reply, cancelled, event_loop)
        });
        self.settle_title_mode();
        // After handling, as the window's: the mods' mappings and `input_key` hear the key.
        if let Some((key, action)) = socket_key(line) {
            self.with_user_input(true, |game| game.socket_key_input(key, action));
        }
        if let Some(key) = released {
            self.press_modifier_key(key, false);
        }
        result
    }

    /// A recorded control line fed back by a replay: not new input, so the
    /// trace does not see it, and its reply has no one waiting.
    pub(super) fn replay_line(&mut self, line: &str, event_loop: &dyn EventLoopCtl) {
        let (reply, _) = std::sync::mpsc::channel();
        if let Err(e) = self.control_command(line, &reply, event_loop) {
            log::warn!("Horizon: replay: {line}: {e}");
        }
    }

    /// Capture control: only stop defers the reply until the WAV is finalized.
    fn audio_command(
        &mut self,
        words: &[&str],
        line: &str,
        reply: &Sender<String>,
    ) -> Result<Option<Value>> {
        const USAGE: &str =
            "audio status|audio record start PATH|audio record stop|audio record status";
        match words {
            ["audio", "status"] => Ok(Some(audio_status_json(&self.audio.audio_status()))),
            ["audio", "record", "start", ..] => {
                let path = audio_record_path(line).ok_or(USAGE)?;
                let snapshot = self.audio.start_capture(path, self.ticks)?;
                let mut value = capture_json(&snapshot);
                value["ok"] = true.into();
                Ok(Some(value))
            }
            ["audio", "record", "stop"] => {
                let reply = reply.clone();
                self.audio.stop_capture(move |snapshot| {
                    let mut value = capture_json(&snapshot);
                    value["ok"] = (!snapshot.failed).into();
                    let _ = reply.send(value.to_string());
                })?;
                Ok(None)
            }
            ["audio", "record", "status"] => {
                Ok(Some(record_status_json(&self.audio.capture_snapshot())))
            }
            _ => Err(USAGE.into()),
        }
    }

    fn control_command_inner(
        &mut self,
        line: &str,
        reply: &Sender<String>,
        cancelled: &Arc<AtomicBool>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Option<Value>> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(&command) = words.first() else {
            return Err("empty command".into());
        };
        if let Some(reason) = self.session_restriction(&words)? {
            return Ok(Some(json!({"kind":"unsupported","error":reason})));
        }
        self.export_gate(&words)?;
        self.screenshot_sequence_gate(words.first().copied())?;
        if words.first() == Some(&"screenshot-sequence") {
            return self.screenshot_sequence_command(line, reply);
        }
        if words.first() == Some(&"export") {
            return self.frame_export_command(&words[1..]).map(Some);
        }
        if self.pending_save.is_some() && words.first() != Some(&"quit") {
            return Err("a world save is in progress".into());
        }
        if let Some(&command) = words.first() {
            if self.remote.is_some()
                && self.integrated.is_none()
                && (matches!(
                    command,
                    "tp" | "give" | "xp" | "enchant" | "potion" | "effect" | "time" | "summon"
                ) || command == "container" && words.len() > 4)
            {
                return Err(format!(
                    "{command} requires the world's host; use command for server commands"
                )
                .into());
            }
            if matches!(command, "xp" | "enchant" | "potion" | "effect")
                && let Some(server) = &self.integrated
            {
                let line = line.to_owned();
                let selected = self.selected;
                return server
                    .call(move |game| {
                        let words: Vec<&str> = line.split_whitespace().collect();
                        game.owner_station_command(&words, selected)
                            .map_err(|e| e.to_string())
                    })
                    .ok_or(super::integrated::NO_ANSWER)?
                    .map_err(Into::into);
            }
        }
        let arg = |i: usize| {
            words
                .get(i)
                .copied()
                .ok_or_else(|| format!("missing argument {i} for {}", words[0]))
        };
        let ok = || Ok(Some(json!({ "ok": true })));
        // Another server's world changes only through its own commands, typed as the
        // player's; `getblock` and `container` read what this client has of it.
        if self.integrated.is_none()
            && self.remote.is_some()
            && matches!(command, "setblock" | "fill")
        {
            let command = format!("/{}", words.join(" "));
            self.chat_as_typed(
                command,
                json!({ "ok": true, "sent": true }),
                true,
                reply,
                cancelled,
            );
            return Ok(None);
        }
        match command {
            "observe" => return self.observe(&words[1..]).map(Some),
            "viewport" => return self.resize_viewport(&words[1..], event_loop).map(Some),
            _ => {}
        }
        if let Some(value) = self.block_command(&words)? {
            return Ok(Some(value));
        }
        match self.ui_command(&words, line, reply, cancelled, event_loop)? {
            super::agent::Handled::Reply(value) => return Ok(Some(value)),
            super::agent::Handled::Deferred => return Ok(None),
            super::agent::Handled::No => {}
        }
        if let Some(value) = self.events_command(&words, reply, cancelled)? {
            return Ok(value);
        }
        if let Some(value) = self.input_trace.command(&words)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.repro_command(&words, line, reply)? {
            return Ok(value);
        }
        if words[0] == "profile" {
            return self.profile_command(&words[1..], reply);
        }
        if words[0] == "audio" {
            return self.audio_command(&words, line, reply);
        }
        if words[0] == "trace" {
            return self.trace_command(&words[1..], reply);
        }
        if let Some(value) = self.saves_control(&words, line, reply)? {
            return Ok(value);
        }
        if let Some(value) = self.options_control(&words, line)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.lan_op_control(&words)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.lan_control(&words)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.friends_control(&words)? {
            return Ok(Some(value));
        }
        if let Some(value) = self.studio_control(&words)? {
            return Ok(Some(value));
        }
        match self.agent_command(&words, line, reply, cancelled, event_loop)? {
            super::agent::Handled::Reply(value) => return Ok(Some(value)),
            super::agent::Handled::Deferred => return Ok(None),
            super::agent::Handled::No => {}
        }
        match words[0] {
            "help" => Ok(Some(json!({ "commands": HELP
                .iter()
                .chain(super::station_control::HELP)
                .chain(super::blockctl::HELP)
                .chain(super::lan::HELP)
                .chain(super::friends::HELP)
                .chain(super::render_control::HELP)
                .chain(super::sculk::HELP)
                .chain(super::agent::HELP)
                .chain(super::ui_control::HELP)
                .chain(super::options::CONTROL_HELP)
                .chain(super::events::HELP)
                .chain(super::saves_control::HELP)
                .chain(super::pad::HELP)
                .chain(super::input_trace::HELP)
                .chain(super::repro::HELP)
                .chain(super::replay::HELP)
                .collect::<Vec<_>>() }))),
            "setblock" | "fill" | "particle" | "signedit" => self.render_command(&words, reply),
            "benchmark-fixture"
                if matches!(
                    self.options.benchmark.as_deref(),
                    Some("autotune-quick" | "autotune-thorough")
                ) =>
            {
                match words.get(1).copied() {
                    Some("weather") => Ok(Some(
                        json!({ "rain_level": self.world.weather.rain_level.1 }),
                    )),
                    Some("particle") if words.get(2) == Some(&"campfire_signal_smoke") => {
                        // The render command's live count excludes the pending queue until
                        // the next particle tick. For campfire smoke every successful
                        // creation enters that queue, so count just this burst.
                        let made = |game: &Self| {
                            game.particles
                                .made()
                                .get("campfire_signal_smoke")
                                .copied()
                                .unwrap_or(0)
                        };
                        let before = made(self);
                        let _ = self.render_command(&words[1..], reply)?;
                        Ok(Some(json!({ "queued": made(self) - before })))
                    }
                    _ => {
                        Err("benchmark-fixture weather|particle campfire_signal_smoke".into())
                    }
                }
            }
            "section-draws" => {
                let r = self.renderer.as_mut().ok_or("no renderer")?;
                match words.get(1).copied() {
                    None => {}
                    Some("flat") => r.set_flat_draws(true)?,
                    Some("indirect") => r.set_flat_draws(false)?,
                    Some(other) => return Err(format!("unknown section draw mode {other}").into()),
                }
                Ok(Some(json!({ "ok": true, "flat": r.flat_draws() })))
            }
            "section-layout" => {
                let r = self.renderer.as_mut().ok_or("no renderer")?;
                let compact = match words.get(1).copied() {
                    Some("compact") => r.set_packed_layout(true),
                    Some("wide") => r.set_packed_layout(false),
                    _ => return Err("section-layout compact|wide".into()),
                };
                Ok(Some(json!({ "ok": true, "compact": compact })))
            }
            "section-cull" => {
                let r = self.renderer.as_mut().ok_or("no renderer")?;
                match words.get(1).copied() {
                    None => {}
                    Some("on") => r.set_section_cull(true)?,
                    Some("off") => r.set_section_cull(false)?,
                    Some(other) => return Err(format!("unknown section cull mode {other}").into()),
                }
                Ok(Some(json!({ "ok": true, "cull": r.section_cull() })))
            }
            "gpu-passes" => {
                (self.gpu_passes, self.gpu_pass_detail) = gpu_pass_switches(
                    words.get(1).copied(),
                    (self.gpu_passes, self.gpu_pass_detail),
                )?;
                let support = self.renderer.as_ref().and_then(|r| r.pass_detail_support());
                Ok(Some(gpu_passes_reply(
                    self.gpu_passes,
                    self.gpu_pass_detail,
                    support,
                )))
            }
            "render-capture" => match words.get(1).copied() {
                None => {
                    let r = self.renderer.as_ref().ok_or("no renderer")?;
                    Ok(Some(
                        json!({ "ok": true, "keeping": r.keeps_capture_copies() }),
                    ))
                }
                Some("on") => {
                    let r = self.renderer.as_mut().ok_or("no renderer")?;
                    if !r.keeps_capture_copies() {
                        r.keep_capture_copies(true);
                        // The copies start empty: every section and far tile is meshed
                        // again, as after a relayout.
                        self.clear_lod();
                        self.all_sections_changed();
                    }
                    Ok(Some(json!({ "ok": true, "keeping": true })))
                }
                Some("off") => {
                    let r = self.renderer.as_mut().ok_or("no renderer")?;
                    r.keep_capture_copies(false);
                    Ok(Some(json!({ "ok": true, "keeping": false })))
                }
                Some(_) => {
                    if self.pending_render_capture.is_some() {
                        return Err("a render capture is already pending".into());
                    }
                    // The rest of the line: a path may hold spaces.
                    let dir = line
                        .trim_start()
                        .strip_prefix("render-capture")
                        .unwrap_or("");
                    let settings = self.render_capture_settings();
                    let r = self.renderer.as_mut().ok_or("no renderer")?;
                    if !r.keeps_capture_copies() {
                        return Err("no mesh copies kept: run render-capture on (or start with \
                            HORIZON_RENDER_CAPTURE=1) and let the terrain settle first"
                            .into());
                    }
                    r.capture = Some(horizon_client::gfx::capture::Request {
                        dir: dir.trim().into(),
                        settings,
                    });
                    self.pending_render_capture = Some(reply.clone());
                    Ok(None)
                }
            },
            "section-sides" => {
                let r = self.renderer.as_mut().ok_or("no renderer")?;
                match words.get(1).copied() {
                    None => {}
                    Some("on") => r.set_section_sides(true),
                    Some("off") => r.set_section_sides(false),
                    Some(other) => return Err(format!("unknown section sides mode {other}").into()),
                }
                Ok(Some(json!({ "ok": true, "sides": r.section_sides() })))
            }
            "parallel-tick" => {
                use horizon_client::graphics::ParallelTickMode as Mode;
                match words.get(1).copied() {
                    None => {}
                    Some(mode @ ("off" | "auto" | "on")) => {
                        // The setting, as its switch sets it; not saved here (as `gpu-culling`).
                        self.settings.horizon.parallel_tick = match mode {
                            "on" => Mode::On,
                            "auto" => Mode::Auto,
                            _ => Mode::Off,
                        };
                        horizon_client::parallel::set_setting(self.settings.horizon.parallel_tick);
                    }
                    Some(other) => return Err(format!("unknown parallel tick mode {other}").into()),
                }
                let (setting, on, auto) = horizon_client::parallel::status();
                Ok(Some(
                    json!({ "ok": true, "setting": setting, "on": on, "auto": auto }),
                ))
            }
            "gpu-culling" => {
                let r = self.renderer.as_mut().ok_or("no renderer")?;
                match words.get(1).copied() {
                    None => {}
                    Some(mode @ ("on" | "off" | "auto")) => {
                        // Refused, with the reason, where it isn't offered.
                        if let Some(why) = r.gpu_culling_offer().reason() {
                            return Err(why.into());
                        }
                        // Auto starts from off and decides from the frames that follow.
                        self.gpu_culling_auto.reset();
                        r.set_gpu_culling(mode == "on")?;
                        // The setting, as its switch sets it; not saved here (as
                        // `lod-distance`): settings changes and new renderers keep it.
                        self.settings.horizon.gpu_culling = match mode {
                            "on" => horizon_client::graphics::GpuCullingMode::On,
                            "auto" => horizon_client::graphics::GpuCullingMode::Auto,
                            _ => horizon_client::graphics::GpuCullingMode::Off,
                        };
                    }
                    Some(other) => return Err(format!("unknown GPU culling mode {other}").into()),
                }
                Ok(Some(json!({
                    "ok": true,
                    "gpu_culling": r.gpu_culling(),
                    "mode": self.settings.horizon.gpu_culling.name(),
                    "auto": self.gpu_culling_auto.state(),
                })))
            }
            "sculk" => Ok(Some(self.sculk_command(&words)?)),
            "hello" => Ok(Some(self.session_hello(hello()))),
            "status" => Ok(Some(self.control_status())),
            "memory" => Ok(Some(self.memory_value())),
            "stall" => {
                let millis: u64 = arg(1)?.parse()?;
                if millis > 5000 {
                    return Err("stall is limited to 5000 milliseconds".into());
                }
                std::thread::sleep(Duration::from_millis(millis));
                ok()
            }
            "simulation" => {
                self.require_world()?;
                // `simulation blocks X1 Y1 Z1 X2 Y2 Z2`: the server's own blocks in a box. `blocks` reads this
                // window's copy, which the server's changes reach in the next tick's broadcast.
                if words.get(1) == Some(&"blocks") {
                    let mut corners = [[0; 3]; 2];
                    for (i, v) in corners.iter_mut().flatten().enumerate() {
                        *v = arg(i + 2)?.parse()?;
                    }
                    let (lo, hi) = super::agent::block_box(corners[0], corners[1])?;
                    return Ok(Some(if let Some(server) = &self.integrated {
                        server
                            .call(move |g| g.in_owner_level(move |g| g.server_blocks_json(lo, hi)))
                            .ok_or(super::integrated::NO_ANSWER)?
                    } else {
                        self.server_blocks_json(lo, hi)
                    }));
                }
                let value = if let Some(server) = &self.integrated {
                    server
                        .call(|g| {
                            g.in_owner_level(|g| {
                                json!({ "game_time": g.world.game_time, "projectiles": g.projectiles_status() })
                            })
                        })
                        .ok_or(super::integrated::NO_ANSWER)?
                } else {
                    json!({ "game_time": self.world.game_time, "projectiles": self.projectiles_status() })
                };
                Ok(Some(value))
            }
            "server-hold" => {
                self.require_world()?;
                let held = match arg(1)? {
                    "on" => true,
                    "off" => false,
                    _ => return Err("server-hold on|off".into()),
                };
                if let Some(server) = &self.integrated {
                    if self.export_server_calls_blocked()
                        || self
                            .export
                            .as_ref()
                            .is_some_and(|session| session.server_clock)
                    {
                        if !server.post(move |g| g.agent.hold_server = held) {
                            return Err("the integrated server stopped".into());
                        }
                    } else {
                        server
                            .call(move |g| g.agent.hold_server = held)
                            .ok_or(super::integrated::NO_ANSWER)?;
                    }
                } else if self.remote.is_some() {
                    return Err("server-hold requires the world's host".into());
                } else {
                    self.agent.hold_server = held;
                }
                ok()
            }
            // The real event, so focus loss reaches all that a window's does (the radial menu
            // cancels, held keys go).
            "pad" if words.get(1) == Some(&"focus") => {
                let focused = match arg(2)? {
                    "true" => true,
                    "false" => false,
                    _ => return Err("pad focus true|false".into()),
                };
                let id = self
                    .window
                    .as_ref()
                    .map_or_else(winit::window::WindowId::dummy, |w| w.id());
                self.handle_window_event(
                    event_loop,
                    id,
                    winit::event::WindowEvent::Focused(focused),
                    super::input_trace::InputOrigin::Agent,
                );
                ok()
            }
            "pad" => Ok(Some(self.pad_command(&words)?)),
            "key" => {
                let key = key_code(arg(1)?).ok_or_else(|| format!("unknown key {}", words[1]))?;
                let action = arg(2)?;
                if !matches!(action, "down" | "up" | "tap" | "repeat") {
                    return Err(format!(
                        "key action must be down, up, tap or repeat, not {action}"
                    )
                    .into());
                }
                if self.options.agent_rendered() {
                    // A key can also change a page without replacing the screen.
                    self.ui_wait.clicked();
                }
                if self.trackpad_shortcut(key, matches!(action, "down" | "tap")) {
                    return ok();
                }
                if arg(2)? != "up" {
                    self.input_keyboard_used();
                    // As a window's key press: the radial menu closes, and the key goes on.
                    self.pad_radial_cancel();
                }
                // The command confirmation takes the keys; none go past it.
                if self.command_prompt.is_some() {
                    if arg(2)? != "up" {
                        self.command_prompt_key(key);
                    }
                    return ok();
                }
                // A server's dialog takes the keys, in configuration too.
                if self.dialog_open() {
                    if arg(2)? != "up" {
                        self.dialog_key(key, self.control_shortcut(key), None)?;
                    }
                    return ok();
                }
                if self.options.agent_session.is_some() && action != "up" && self.screenshot_shortcut(key, action=="repeat") {
                    return ok();
                }
                if self.options.agent_session.is_some() && self.title_input_active() {
                    self.press_modifier_key(key, action != "up");
                    let result = if action != "up" && !self.screen_key_pressed(key, action == "repeat") {
                        self.dispatch_title_press(event_loop, winit::keyboard::PhysicalKey::Code(key), None)
                    } else {
                        Ok(())
                    };
                    if matches!(action, "up" | "tap") {
                        self.press_modifier_key(key, false);
                        self.screen_key_released(key);
                    }
                    result?;
                    return ok();
                }
                self.require_world()?;
                // KeyboardHandler.keyPress: the open screen's narration hears it.
                super::narrator::narrate_key(&mut self.narration, key, arg(2)? != "up");
                // KeyboardHandler.keyPress: the debug keys see the physical key first.
                let physical = key;
                {
                    use horizon_client::debug_keys::KeyAction;
                    let action = arg(2)?;
                    self.press_modifier_key(key, action != "up");
                    if action != "up" {
                        self.physical_keys.insert(key);
                        if self.debug_key(key, KeyAction::Press) {
                            if action == "tap" {
                                self.physical_keys.remove(&key);
                                self.debug_key(key, KeyAction::Release);
                            }
                            return ok();
                        }
                    }
                    if action == "up" {
                        self.physical_keys.remove(&key);
                        self.debug_key(key, KeyAction::Release);
                    }
                }
                let action = arg(2)?;
                if let Some(editor) = self.active_editor_overlay() {
                    if action == "up" {
                        self.screen_key_released(key);
                        return ok();
                    }
                    let screenshot = action != "repeat" && self.screenshot_shortcut(key, false);
                    if !screenshot && !self.screen_key_pressed(key, action == "repeat") {
                        // A held edit modifier and A/C/V/X on a book.
                        if let (EditorOverlay::Book, Some(shortcut)) =
                            (editor, self.control_shortcut(key))
                        {
                            self.book_shortcut(shortcut);
                        } else {
                            self.editor_input(editor, Some(key), None);
                        }
                    }
                    if action == "tap" {
                        self.physical_keys.remove(&key);
                        self.debug_key(key, horizon_client::debug_keys::KeyAction::Release);
                        if self.active_editor_overlay().is_some() {
                            self.screen_key_released(key);
                        }
                    }
                    return ok();
                }
                // ScreenEvent.KeyPressed.Pre: the open screen hears of the
                // press before it acts on it. A cancelled press goes no further.
                if action != "up" && self.screen_key_pressed(physical, action == "repeat") {
                    if action == "tap" {
                        self.physical_keys.remove(&physical);
                    }
                    return ok();
                }
                if self.options.agent_session.is_some() && !matches!(self.screen,
                    Screen::Chat | Screen::Options | Screen::CommandBlock | Screen::BlockEditor) {
                    // The common dispatch translates every binding and runs KeyMappingPre.
                    // Only the source of the physical events differs from a window.
                    use winit::{event::ElementState,keyboard::PhysicalKey};
                    let code = PhysicalKey::Code(physical);
                    if action != "up" {
                        self.dispatch_window_key(code, ElementState::Pressed, action == "repeat")?;
                    }
                    if matches!(action,"tap"|"up") {
                        self.physical_keys.remove(&physical);
                        if self.screen_key_released(physical) {
                            self.keys.remove(&physical);
                            self.mapped_key_event(physical,false,false)?;
                        } else {
                            self.dispatch_window_key(code,ElementState::Released,false)?;
                        }
                        if action == "tap" {
                            self.debug_key(physical, horizon_client::debug_keys::KeyAction::Release);
                        }
                    }
                    return ok();
                }
                self.native_panel_key_event(physical, action != "up", action == "repeat");
                // The merchant's focused offer and the recipe book's last
                // recipe take Enter and Space, as the window's.
                if action != "up"
                    && self.screen == Screen::Inventory
                    && (self.merchant_key(physical) || self.recipe_book_key(physical))
                {
                    return ok();
                }
                // Text screens consume raw presses; releases follow key binds.
                let typing = matches!(
                    self.screen,
                    Screen::Chat | Screen::Options | Screen::CommandBlock | Screen::BlockEditor
                );
                // ScreenEvent.KeyPressed.Post: no screen arm took the press; a
                // cancel keeps it from the key bindings.
                if !typing
                    && arg(2)? != "up"
                    && self.screen_key_post(physical, true, arg(2)? == "repeat")
                {
                    if arg(2)? == "tap" {
                        self.physical_keys.remove(&physical);
                    }
                    return ok();
                }
                let key = if typing && arg(2)? != "up" {
                    key
                } else {
                    match self.settings.keys.translate(key) {
                        Some(Ok(k)) => k,
                        Some(Err(button)) => {
                            let action = arg(2)?;
                            if self.screen == Screen::Playing
                                && self.shared_default_acts(
                                    button,
                                    horizon_client::keybinds::key_name(physical),
                                )
                            {
                                if action != "up" {
                                    self.mouse_mapping(button, true, Source::Agent)?;
                                }
                                // A repeat keeps the key held, as the window's.
                                if action == "up" || action == "tap" {
                                    self.mouse_mapping(button, false, Source::Agent)?;
                                }
                            }
                            if action == "tap" {
                                self.physical_keys.remove(&physical);
                            }
                            return ok();
                        }
                        None => return ok(),
                    }
                };
                match arg(2)? {
                    "down" => self.control_key_down(key, physical)?,
                    "up" => {
                        self.control_key_up(key);
                        self.physical_keys.remove(&key);
                    }
                    // The system's auto-repeat while the key is held.
                    "repeat" => {
                        self.physical_keys.insert(physical);
                        self.mapped_key(key, true, true, key, Source::Agent)?;
                    }
                    "tap" => {
                        self.control_key_down(key, physical)?;
                        self.control_key_up(key);
                        self.physical_keys.remove(&physical);
                        self.debug_key(physical, horizon_client::debug_keys::KeyAction::Release);
                    }
                    _ => unreachable!("checked above"),
                }
                ok()
            }
            "release" => {
                self.release_control_input();
                ok()
            }
            "mouse" => {
                let button = match arg(1)? {
                    "left" => MouseButton::Left,
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    other => return Err(format!("unknown mouse button {other}").into()),
                };
                self.require_world()?;
                if self.screen != Screen::Playing {
                    return Err(format!(
                        "mouse needs the playing screen, not {}",
                        self.screen_name()
                    )
                    .into());
                }
                // As a window's click: the radial menu closes, and the click goes on.
                if arg(2)? != "up" {
                    self.pad_radial_cancel();
                }
                let action = arg(2)?;
                if self.options.agent_session.is_some() {
                    self.agent_mouse_event(event_loop, button, action)?;
                    return ok();
                }
                if matches!(action, "down" | "click") {
                    self.mod_mappings_button(button, true);
                }
                if matches!(action, "up" | "click") {
                    self.mod_mappings_button(button, false);
                }
                match action {
                    "down" => {
                        self.extras_mouse(button, true);
                        self.mouse_mapping(button, true, Source::Agent)?
                    }
                    "up" => {
                        self.extras_mouse(button, false);
                        self.mouse_mapping(button, false, Source::Agent)?
                    }
                    "click" => {
                        self.extras_mouse(button, true);
                        self.extras_mouse(button, false);
                        self.mouse_mapping(button, true, Source::Agent)?;
                        self.mouse_mapping(button, false, Source::Agent)?;
                    }
                    other => {
                        return Err(
                            format!("mouse action must be down, up or click, not {other}").into(),
                        );
                    }
                }
                ok()
            }
            "look" => {
                let yaw: f32 = arg(1)?.parse()?;
                let pitch: f32 = arg(2)?.parse()?;
                if !yaw.is_finite() || !pitch.is_finite() {
                    return Err("look needs a finite yaw and pitch".into());
                }
                self.face_yaw(yaw);
                self.pitch = pitch.clamp(-90.0, 90.0);
                ok()
            }
            "turn" => {
                let yaw = arg(1)?.parse::<f32>()?;
                let pitch = arg(2)?.parse::<f32>()?;
                // Degrees, as `Entity.turn` degrees.
                self.turn_player(f64::from(yaw / 0.15), f64::from(pitch / 0.15));
                ok()
            }
            "tp" => {
                let to = Vec3::new(arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?);
                let player = self.player.as_mut().ok_or("no player yet")?;
                player.position = to;
                player.velocity = Vec3::new(0.0, 0.0, 0.0);
                player.fall_distance = 0.0;
                self.previous_position = to;
                self.notify_export_view_move(to);
                ok()
            }
            "emote" => match words.get(1).copied() {
                None => {
                    let owned: Vec<String> =
                        self.owned_emotes().iter().map(|i| i.id.clone()).collect();
                    Ok(Some(
                        json!({ "owned": owned, "playing": self.emote_playing() }),
                    ))
                }
                Some("stop") => {
                    self.stop_emote();
                    ok()
                }
                Some(id) if self.play_emote(id) => ok(),
                Some(id) => {
                    Err(format!("can't play emote {id} now (not owned, or not standing)").into())
                }
            },
            "hotbar" => {
                let slot: usize = arg(1)?.parse()?;
                if !(1..=9).contains(&slot) {
                    return Err("hotbar slot must be 1..9".into());
                }
                self.selected = slot - 1;
                ok()
            }
            "give" => {
                self.require_world()?;
                let name = arg(1)?;
                let item = if name.contains(':') {
                    name.to_owned()
                } else {
                    format!("minecraft:{name}")
                };
                let info = self
                    .res
                    .items()
                    .get(&item)
                    .ok_or_else(|| format!("unknown item {item}"))?;
                let count: u32 = words.get(2).map_or(Ok(1), |c| c.parse())?;
                // Single player's inventory is its server thread's player's.
                if let Some(server) = &self.integrated {
                    let command = format!("give @s {item} {count}");
                    server
                        .call(move |g| g.owner_console_command(&command))
                        .ok_or(super::integrated::NO_ANSWER)?;
                    return Ok(Some(json!({ "ok": true, "given": count })));
                }
                let max = info.max_stack;
                let mut given = 0;
                // Stop once the inventory is full.
                while given < count {
                    let n = (count - given).min(max);
                    let rest = self
                        .add_stack_to_inventory(ItemStack::new(item.as_str(), n))
                        .map_or(0, |r| r.count);
                    given += n - rest;
                    if rest > 0 {
                        break;
                    }
                }
                Ok(Some(json!({ "ok": true, "given": given })))
            }
            "render-distance" => {
                let n: i32 = arg(1)?.parse()?;
                let max = horizon_client::options_file::MAX_RENDER_DISTANCE;
                if !(2..=max).contains(&n) {
                    return Err(format!("render distance must be 2..{max}").into());
                }
                self.settings.render_distance = n;
                self.apply_settings();
                ok()
            }
            "lod-distance" => {
                let n: u32 = arg(1)?.parse()?;
                if n > horizon_client::lod::MAX_CHUNKS {
                    return Err(format!(
                        "LOD distance must be 0..{}",
                        horizon_client::lod::MAX_CHUNKS
                    )
                    .into());
                }
                self.settings.horizon.lod_distance = n;
                self.apply_settings();
                ok()
            }
            "time" => {
                let time: i64 = arg(1)?.parse()?;
                self.world.day_time = time;
                // Single player's clock is its server thread's.
                if let Some(server) = &self.integrated {
                    server
                        .call(move |g| g.world.day_time = time)
                        .ok_or(super::integrated::NO_ANSWER)?;
                }
                ok()
            }
            "summon" => {
                self.require_world()?;
                let baby = words.contains(&"baby");
                let nums: Vec<f64> = words[2..].iter().filter_map(|w| w.parse().ok()).collect();
                let at = (nums.len() >= 3).then(|| [nums[0], nums[1], nums[2]]);
                let kind = arg(1)?.to_owned();
                // Single player on its server thread: spawn in the owner's level
                // so the mob enters the server tick loop and is tracked to clients.
                if let Some(server) = &self.integrated {
                    let at = match at {
                        Some(a) => a,
                        None => self.default_summon_position()?,
                    };
                    let id = server
                        .call(move |g| {
                            g.in_owner_level(|g| {
                                g.summon_command_mob(&kind, Some(at), baby)
                                    .map_err(|e| e.to_string())
                            })
                        })
                        .ok_or(super::integrated::NO_ANSWER)??;
                    return Ok(Some(json!({ "ok": true, "id": id })));
                }
                let id = self.summon_command_mob(&kind, at, baby)?;
                Ok(Some(json!({ "ok": true, "id": id })))
            }
            "mobs" => {
                self.require_world()?;
                let radius: f64 = words.get(1).map_or(Ok(64.0), |r| r.parse())?;
                if let Some(server) = &self.integrated {
                    let center = self.player.as_ref().map_or(Vec3::ZERO, |p| p.position);
                    let value = server
                        .call(move |g| g.in_owner_level(|g| g.control_mobs_at(radius, center)))
                        .ok_or(super::integrated::NO_ANSWER)?;
                    return Ok(Some(value));
                }
                Ok(Some(self.control_mobs(radius)))
            }
            "hurtlog" => {
                self.require_world()?;
                if let Some(server) = &self.integrated {
                    let value = server
                        .call(|g| g.control_hurt_log())
                        .ok_or(super::integrated::NO_ANSWER)?;
                    return Ok(Some(value));
                }
                Ok(Some(self.control_hurt_log()))
            }
            "resume" => {
                if self.screen == Screen::Paused {
                    self.set_screen(Screen::Playing);
                }
                ok()
            }
            "screenshot" => {
                // Reconcile any newly picked pack, saved options, or in-flight async native build
                // before arming the screenshot so the captured frame uses the requested pack.
                arg(1)?;
                let path = self.control_screenshot_path(line)?;
                self.settle_native_shader_pack();
                let renderer = self.renderer.as_mut().ok_or("no renderer yet")?;
                super::pending_screenshot::begin(
                    &mut self.pending_screenshot,
                    &mut renderer.screenshot,
                    path.trim().into(),
                    reply,
                    Instant::now(),
                )?;
                Ok(None)
            }
            "panorama" => {
                let args = line.trim_start().strip_prefix("panorama").unwrap_or("");
                self.panorama_command(args, reply)?;
                Ok(None)
            }
            "chat" => {
                let text = line.trim_start().strip_prefix("chat").unwrap_or("").trim();
                if self.remote.is_some() {
                    // As typed into the chat screen: history, then the client chat event.
                    self.chat_as_typed(text.to_owned(), json!({ "ok": true }), false, reply, cancelled);
                    return Ok(None);
                }
                self.require_world()?;
                // As if typed: a client mod's command runs before the line
                // reaches the server, and the Chat option's restrictions and
                // the recent list apply to a connected server too.
                self.handle_chat_input(text);
                Ok(Some(
                    json!({ "ok": true, "chat": self.ui.chat.recent_lines(5) }),
                ))
            }
            "type" => {
                let text = line
                    .trim_start()
                    .strip_prefix("type")
                    .unwrap_or("")
                    .strip_prefix(' ')
                    .unwrap_or("");
                // A server's dialog, in configuration too.
                if self.dialog_type(text) {
                    return ok();
                }
                self.require_world()?;
                // Typed keys: the open screen's narration hears them.
                self.narration.keyboard_action();
                // ScreenEvent.CharacterTyped.Pre: the open screen hears of
                // each character before a text box takes it, as the window's
                // key event fires it. A cancelled character is dropped, so
                // `type` types the survivors only.
                // `\b` is the socket's backspace sentinel, not two characters.
                if text == "\\b" {
                    self.type_into_screen(text)?;
                    return ok();
                }
                let mut typed = Ok(());
                self.screen_text_each(text, |game, c| {
                    if typed.is_ok() {
                        typed = game.type_into_screen(c);
                    }
                });
                typed?;
                ok()
            }
            "options" => {
                use horizon_client::options_ui::Page;
                let page = match words.get(1).copied().unwrap_or("main") {
                    "main" => Page::Main,
                    // What Video Settings... opens; vanilla's own layout, which no menu opens.
                    "video" => Page::Graphics,
                    "video-vanilla" => Page::Video,
                    "sound" => Page::Sound,
                    "controls" => Page::Controls,
                    "keybinds" => Page::KeyBinds,
                    "controller" => Page::Controller,
                    "controller-binds" => Page::PadBinds,
                    "controller-radial" => Page::ControllerRadial,
                    "mouse" => Page::Mouse,
                    "chat" => Page::Chat,
                    "accessibility" => Page::Accessibility,
                    "language" => Page::Language,
                    "font" => Page::Font,
                    "packs" => Page::Packs,
                    "mods" => Page::Mods,
                    "shader-packs" => Page::ShaderPacks,
                    "graphics" => Page::Graphics,
                    "graphics-advanced" => Page::GraphicsAdvanced,
                    "graphics-hdr" => Page::GraphicsHdr,
                    "extras" => Page::Extras,
                    "pvp" => Page::Pvp,
                    "credits" => Page::Credits,
                    "horizon" => Page::Horizon,
                    "agent" => Page::Agent,
                    other => return Err(format!("unknown options page {other}").into()),
                };
                if self.screen == Screen::Playing && self.title.is_none() {
                    self.capture(false);
                }
                self.open_options(self.title.is_some());
                self.ui.options.show(page);
                if page == Page::ShaderPacks {
                    self.settings.shader_packs =
                        horizon_client::shader_pack_list::list(&Self::shader_packs_dir());
                    self.open_shader_options();
                }
                ok()
            }
            "chat-log" => {
                let n = words.get(1).map_or(Ok(10), |n| n.parse())?;
                let lines = self
                    .remote_chat(n)
                    .unwrap_or_else(|| self.ui.chat.recent_lines(n));
                Ok(Some(json!({ "chat": lines })))
            }
            "narration" => {
                // NarratorStatus's options.txt names: off, all, chat, system.
                let status = horizon_narrator::status().key().rsplit('.').next();
                Ok(Some(json!({
                    "status": status,
                    "active": horizon_narrator::is_active(),
                    "recent": horizon_narrator::recent(),
                })))
            }
            "stats" => {
                let mut summary = self.summary_with_passes();
                if words[1..].contains(&"raw") {
                    self.add_raw_series(&mut summary);
                }
                if words[1..].contains(&"reset") {
                    self.reset_frame_stats();
                }
                Ok(Some(summary))
            }
            "bench" => {
                let seconds: f64 = arg(1)?.parse()?;
                // `Duration::from_secs_f64` panics on a negative, NaN or huge number.
                if !(seconds.is_finite() && (0.0..=86_400.0).contains(&seconds)) {
                    return Err("bench takes 0 to 86400 seconds".into());
                }
                self.drop_cancelled_benchmarks();
                if self.pending_bench.is_some() || self.flight.is_some() {
                    return Err("a benchmark is already running".into());
                }
                self.reset_frame_stats();
                self.pending_bench = Some(PendingBench {
                    deadline: Instant::now() + Duration::from_secs_f64(seconds),
                    reply: reply.clone(),
                    raw: words[2..].contains(&"raw"),
                    cancelled: cancelled.clone(),
                });
                Ok(None)
            }
            "camera" => match words.get(1).copied() {
                Some("pose") => {
                    let pose = parse_control_camera(&words)?;
                    self.control_camera_path.stop();
                    self.control_camera = Some(pose);
                    ok()
                }
                Some("path") => match words.get(2).copied() {
                    Some("add") => {
                        if self.control_camera_path.started.is_some() {
                            return Err("a camera path is already playing".into());
                        }
                        let (default_roll, default_fov) = self
                            .control_camera_path
                            .track
                            .keyframes
                            .last()
                            .map_or((0.0, self.settings.fov.clamp(1.0, 179.0)), |last| {
                                (last.roll, last.fov)
                            });
                        let keyframe =
                            parse_control_camera_keyframe(&words, default_roll, default_fov)?;
                        self.control_camera_path.track.insert(keyframe);
                        ok()
                    }
                    Some("play") if words.len() == 3 => {
                        if self.control_camera_path.started.is_some() {
                            return Err("a camera path is already playing".into());
                        }
                        if self.control_camera_path.track.len() < 2 {
                            return Err("camera path play needs at least two keyframes".into());
                        }
                        let pose = self
                            .control_camera_path
                            .track
                            .evaluate(0)
                            .expect("a two-keyframe camera path evaluates");
                        self.control_camera = Some(control_camera_from_pose(pose));
                        self.control_camera_path.started = Some(Instant::now());
                        self.control_camera_path.elapsed = Duration::ZERO;
                        self.control_camera_path.reply = Some(reply.clone());
                        Ok(None)
                    }
                    Some("clear") if words.len() == 3 => {
                        self.control_camera_path.stop();
                        self.control_camera_path.track.clear();
                        ok()
                    }
                    _ => Err(
                        "usage: camera path add TIME_MS X Y Z YAW PITCH [--roll ROLL] [--fov FOV] | camera path play | camera path clear"
                            .into(),
                    ),
                },
                Some("off") if words.len() == 2 => {
                    self.control_camera_path.stop();
                    self.control_camera = None;
                    ok()
                }
                Some("status") if words.len() == 2 => Ok(Some(control_camera_json(
                    self.control_camera,
                    &self.control_camera_path,
                ))),
                _ => Err(
                    "usage: camera pose X Y Z YAW PITCH [--roll ROLL] [--fov FOV] | camera path add TIME_MS X Y Z YAW PITCH [--roll ROLL] [--fov FOV] | camera path play | camera path clear | camera off | camera status"
                        .into(),
                ),
            },
            "fly" => {
                self.require_world()?;
                self.drop_cancelled_benchmarks();
                if self.flight.is_some() || self.pending_bench.is_some() {
                    return Err("a benchmark is already running".into());
                }
                let n = |i: usize| -> Result<f64> { Ok(arg(i)?.parse()?) };
                let pitch = words.get(8).map_or(Ok(10.0), |p| p.parse::<f32>())?;
                self.reset_frame_stats();
                self.flight = Some(Flight {
                    from: Vec3::new(n(1)?, n(2)?, n(3)?),
                    to: Vec3::new(n(4)?, n(5)?, n(6)?),
                    pitch,
                    started: Instant::now(),
                    elapsed: Duration::ZERO,
                    seconds: n(7)?.max(0.1),
                    raw: words.get(9) == Some(&"raw"),
                    reply: reply.clone(),
                    cancelled: cancelled.clone(),
                    tick_ms: Vec::new(),
                });
                Ok(None)
            }
            "open" => {
                if self.title.is_none() {
                    return Err("a world is already open".into());
                }
                let folder = arg(1)?;
                let seed = words.get(2).map(|s| s.parse::<i64>()).transpose()?;
                let creative = words.get(3) == Some(&"creative");
                let refusal = self.title.as_ref().and_then(|t| t.open_refusal(folder));
                // An earlier world's refusal is not this one's.
                self.world_refused = None;
                // The title shows the refusal too; the client hears it instead of `ok`.
                self.open_world(folder, Some(folder), seed, creative, None)?;
                match refusal.or_else(|| self.world_refused.take()) {
                    Some(why) => Err(why.into()),
                    None => ok(),
                }
            }
            "connect" => {
                if self.title.is_none() {
                    return Err("leave the current world first".into());
                }
                let name = words
                    .get(2)
                    .map_or_else(|| self.options.player_name(), |n| (*n).to_owned());
                self.connect_server(arg(1)?, &name)?;
                ok()
            }
            "credits" => {
                let poem = words.get(1) == Some(&"poem");
                let hold = words
                    .get(1 + usize::from(poem))
                    .map(|s| s.parse::<f32>())
                    .transpose()?;
                if self.screen != Screen::Win {
                    let finish = if self.screen == Screen::Options {
                        super::win::Finish::Options
                    } else {
                        super::win::Finish::Closed
                    };
                    self.open_win_screen(poem, finish);
                }
                if let Some(scroll) = hold {
                    self.hold_win_screen(scroll);
                }
                ok()
            }
            "respawn" => {
                if self.remote.is_none() || self.screen != Screen::Dead {
                    return Err("respawn needs the death screen on a server".into());
                }
                self.remote_respawn();
                ok()
            }
            "disconnect" => {
                if self.remote.is_none() {
                    return Err("not connected to a server".into());
                }
                self.leave_server(None)?;
                ok()
            }
            "save" | "save-all" => {
                self.require_world()?;
                // `save-all` is like `save-all flush`: it also rewrites chunks
                // that were not modified (the save round-trip harness compares
                // them with vanilla's files).
                let all = words[0] == "save-all";
                // Single player's world is its server thread's.
                if let Some(server) = &self.integrated {
                    server
                        .call(move |g| g.control_save(all).map_err(|e| e.to_string()))
                        .ok_or(super::integrated::NO_ANSWER)??;
                } else if self.remote.is_none() {
                    self.begin_control_save(all, reply.clone())?;
                    return Ok(None);
                } else {
                    self.control_save(all)?;
                }
                ok()
            }
            "dragon-hurt" => {
                // Test hook: damage the dragon's head as the player would.
                let amount: f32 = arg(1)?.parse()?;
                self.hit_special(
                    super::dragon::SPECIAL,
                    amount,
                    true,
                    horizon_client::mobs::DamageKind::PlayerAttack,
                    None,
                );
                ok()
            }
            // A splitscreen player leaves splitscreen; only P1's game ends the process.
            "quit" if self.options.split_guest => {
                if self.remote.is_some() {
                    self.leave_server(None)?;
                } else if let Some(title) = self.title.as_mut() {
                    title.escape();
                }
                ok()
            }
            "quit" => {
                self.begin_closing_save(true)?;
                ok()
            }
            other => match self.station_command(&words)? {
                Some(value) => Ok(Some(value)),
                None => Err(format!("unknown command {other}; try help").into()),
            },
        }
    }

    /// `horizon-ctl save` and `save-all`.
    fn control_save(&mut self, all: bool) -> Result<()> {
        if all {
            let keys: Vec<_> = self.world.chunks.keys().copied().collect();
            for key in keys {
                self.world.mark_dirty(key);
            }
        }
        self.save_game()
    }

    fn require_world(&self) -> Result<()> {
        if self.title.is_some() {
            return Err("no world open; use: open WORLD [SEED] [creative]".into());
        }
        Ok(())
    }

    /// The edit shortcut a scripted key makes with the edit modifier held. It
    /// has only a key code, so the letter is the US layout's.
    fn control_shortcut(&self, key: KeyCode) -> Option<EditShortcut> {
        self.held_shortcut(clipboard::shortcut_letter(
            &Key::Unidentified(NativeKey::Unidentified),
            PhysicalKey::Code(key),
        ))
    }

    pub(super) fn release_control_input(&mut self) {
        self.keys.clear();
        self.physical_keys.clear();
        self.native_input.mappings.set_all_up();
        self.modifiers = winit::keyboard::ModifiersState::empty();
        // Sneak and sprint pressed through `key` live in the toggle
        // mappings: release them as their key's release would (a
        // toggled one stays on), or the next sync puts them back. A
        // controller still holding one keeps it.
        let options = [self.settings.toggle_crouch, self.settings.toggle_sprint];
        for (slot, name) in [(0, "key.sneak"), (1, "key.sprint")] {
            if !self.input_holds(name) {
                self.toggles.key(
                    slot,
                    horizon_client::keymapping::KeyAction::Release,
                    false,
                    options[slot],
                );
            }
            self.sync_toggle(slot);
        }
        self.left = false;
        self.right = false;
        self.agent_mouse_holds = [false; 2];
        if self.options.agent_session.is_some() {
            self.physical_buttons.clear();
            self.raw_physical_buttons.clear();
            self.rejected_keys.clear();
            self.drag_button = None;
        }
    }

    fn control_key_down(&mut self, key: KeyCode, raw: KeyCode) -> Result<()> {
        self.physical_keys.insert(key);
        // The window's shortcuts come before any screen, here too.
        if self.screenshot_shortcut(key, false) {
            return Ok(());
        }
        let shortcut = self.control_shortcut(key);
        if self.screen == Screen::Chat {
            match shortcut {
                Some(shortcut) => self.chat_shortcut(shortcut),
                None => self.chat_key_code(key, None),
            }
            return Ok(());
        }
        if self.screen == Screen::Options {
            if let Some(shortcut) = shortcut
                && self.options_shortcut(shortcut)
            {
                return Ok(());
            }
            return self.options_key(key, None);
        }
        if self.screen == Screen::CommandBlock {
            self.command_block_key_code(key, shortcut, None);
            return Ok(());
        }
        if self.screen == Screen::BlockEditor {
            self.block_editor_key_code(key, shortcut, None);
            return Ok(());
        }
        if self.keys.press(key, Source::Agent) {
            self.key_pressed(key, raw)?;
        }
        Ok(())
    }

    /// `key ... up`: the script lets go. What it pressed as the keyboard's stand-in goes with it
    /// (a fixture's untagged press), and a controller's hold stays.
    fn control_key_up(&mut self, key: KeyCode) {
        self.keys.release(&key, Source::Agent);
        self.keys.release(&key, Source::Keyboard);
    }

    fn screen_name(&self) -> &'static str {
        if self.screen == Screen::Win {
            return "win";
        }
        if self.title.is_some() {
            return "title";
        }
        match self.screen {
            Screen::Playing => "playing",
            Screen::GameModeSwitcher => "gamemode-switcher",
            Screen::Paused => "paused",
            Screen::Options => "options",
            Screen::Inventory => "inventory",
            Screen::Creative => "creative",
            Screen::Dead => "dead",
            Screen::Chat => "chat",
            Screen::Stats => "stats",
            Screen::Advancements => "advancements",
            Screen::WorldOptions => "world-options",
            Screen::Friends => "friends",
            Screen::Social => "social",
            Screen::ServerLinks => "server-links",
            Screen::ConfirmLink => "confirm-link",
            Screen::DialogWarning => "dialog-warning",
            Screen::DemoIntro => "demo-intro",
            Screen::CommandBlock => "command-block",
            Screen::BlockEditor => "block-editor",
            Screen::Win => "win",
            Screen::DebugOptions => "debug-options",
            Screen::Mod => "mod",
            Screen::HudEditor => "hud-editor",
            Screen::Overlay(_) => self.overlay_control_name().unwrap_or("overlay"),
        }
    }

    /// The hurts and melee attacks each player logged since the last call
    /// (`PlayerMotion::hurt_log`, `attack_log`), taken out.
    fn control_hurt_log(&mut self) -> Value {
        fn drain(
            name: &str,
            hurt_log: &mut Vec<horizon_client::health::HurtRecord>,
            attack_log: &mut Vec<horizon_client::health::AttackRecord>,
        ) -> Value {
            let hurts: Vec<Value> = hurt_log
                .drain(..)
                .map(|r| {
                    json!({
                        "t": r.game_time, "source": r.source, "amount": r.amount,
                        "blocked": r.blocked, "taken": r.taken, "hurt": r.hurt,
                        "armor": r.armor, "toughness": r.toughness, "health": r.health,
                        "fire_ticks": r.fire_ticks, "knockback": r.knockback,
                    })
                })
                .collect();
            let attacks: Vec<Value> = attack_log
                .drain(..)
                .map(|r| {
                    json!({
                        "t": r.game_time, "target": r.target, "id": r.id, "killed": r.killed, "amount": r.amount,
                        "scale": r.scale, "crit": r.crit, "landed": r.landed, "dealt": r.dealt,
                    })
                })
                .collect();
            json!({ "name": name, "hurts": hurts, "attacks": attacks })
        }
        let mut players = Vec::new();
        if let Some(p) = self.player.as_mut() {
            players.push(drain("host", &mut p.hurt_log, &mut p.attack_log));
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.guests.update_all(|g| {
                let name = g.name.clone();
                if let Some(m) = g.motion.as_mut() {
                    players.push(drain(&name, &mut m.hurt_log, &mut m.attack_log));
                } else if let Some((mut hurts, mut attacks)) = g.logs_kept.take() {
                    // Dead, not yet respawned: what its last body logged.
                    players.push(drain(&name, &mut hurts, &mut attacks));
                }
            });
        }
        json!({ "ok": true, "players": players })
    }

    pub(super) fn control_status(&self) -> Value {
        let player = self.player.as_ref().map(|p| {
            json!({
                "position": [p.position.x, p.position.y, p.position.z],
                "velocity": [p.velocity.x, p.velocity.y, p.velocity.z],
                "on_ground": p.ground.on_ground,
                "health": p.health.health(),
                // The maximum the HUD's hearts last read (its cached value).
                "max_health": p
                    .attributes
                    .lookup(p.attributes.key("minecraft:max_health").as_ref())
                    .and_then(|h| p.attributes.instance(&h).ok())
                    .map(|i| i.cached_value()),
                "food": p.health.food.food,
            })
        });
        let target = self.pick().map(|hit| {
            let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
            json!({ "pos": hit.pos, "block": &*self.res.facts().get(state).name })
        });
        let renderer = self.renderer.as_ref().map(|r| {
            let [arena_bytes, section_vertex_bytes] = r.section_vertex_bytes();
            // Device memory by the backend's allocator (Vulkan; absent elsewhere).
            let memory = r.device.generate_allocator_report();
            json!({
                "gpu": r.info.name,
                "vendor": vendor_name(r.info.vendor),
                "driver": format!("{} {}", r.info.driver, r.info.driver_info).trim(),
                "device_type": match r.info.device_type {
                    wgpu::DeviceType::IntegratedGpu => "integrated",
                    wgpu::DeviceType::DiscreteGpu => "discrete",
                    wgpu::DeviceType::VirtualGpu => "virtual",
                    wgpu::DeviceType::Cpu => "cpu",
                    wgpu::DeviceType::Other => "other",
                },
                "backend": format!("{:?}", r.info.backend),
                "size": [r.config.width, r.config.height],
                "present_mode": format!("{:?}", r.config.present_mode),
                "msaa_requested": r.msaa_requested(),
                "msaa_samples": r.msaa_samples(),
                "drawn_sections": r.drawn_sections,
                "section_draws": r.section_draws,
                "section_draw_calls": r.section_draw_calls,
                "culled_sections": r.culled_sections(),
                "gpu_culling": r.gpu_culling(),
                "gpu_culling_mode": self.settings.horizon.gpu_culling.name(),
                "gpu_culling_auto": self.gpu_culling_auto.state(),
                // The world's resolution scale in percent, Dynamic Resolution's where it is on.
                "resolution_scale": super::frame_autotune::world_scale(
                    &self.settings.horizon,
                    &self.dynamic_resolution
                ),
                "dynamic_resolution": self.settings.horizon.dynamic_resolution,
                "gpu_frame": r.gpu_frame(),
                "gpu_fading": r.gpu_fading(),
                "gpu_culling_offer": format!("{:?}", r.gpu_culling_offer()),
                "gpu_occluding": r.gpu_occluding(),
                "stats_lag": r.stats_lag(),
                "uploaded_bytes": r.uploaded_bytes,
                "resident_sections": r.resident_sections(),
                "arena_bytes": arena_bytes,
                "section_vertex_bytes": section_vertex_bytes,
                "packed_layout": r.packed_layout(),
                "vertex_bytes_split": r.vertex_bytes_split(),
                "gpu_allocated_bytes": memory.as_ref().map(|m| m.total_allocated_bytes),
                "gpu_reserved_bytes": memory.as_ref().map(|m| m.total_reserved_bytes),
            })
        });
        // The keyboard as the OS reports it (screens read Shift and Ctrl here).
        let mut physical_keys: Vec<_> = self
            .physical_keys
            .iter()
            .map(|k| format!("{k:?}"))
            .collect();
        physical_keys.sort();
        let lod = json!({
            "distance": self.settings.horizon.lod_distance,
            "effective_distance": self.lod_distance(),
            "terrain_distance": self.terrain_distance(),
            "source": if self.lod.is_none() { "none" } else if self.integrated.is_some() { "integrated" } else if self.server_far_terrain().is_some() { "server" } else if self.remote.is_some() { "server-terrain" } else { "local" },
            "source_attempted": self.lod_source_attempted,
            "active_tiles": self.lod.as_ref().map_or(0, |lod| lod.stats().0),
            "cached_tiles": self.lod.as_ref().map_or(0, |lod| lod.stats().1),
            "far_detail": self.settings.horizon.far_detail.name(),
            "resident_quads": self.renderer.as_ref().map_or(0, |r| r.lod_quads()),
            "levels": self.renderer.as_ref().map_or_else(Vec::new, |r| r.lod_levels()),
            "pending_observations": self.lod_observe.len(),
            "refined_samples": self.lod.as_ref().map_or(0, |lod| lod.refined_samples()),
            "tile_samples_done": self.lod.as_ref().map_or(0, |lod| lod.counters().tile_samples),
            "detail_chunks_done": self.lod.as_ref().map_or(0, |lod| lod.counters().detail_chunks),
            "mesh_digest": self.lod.as_ref().and_then(|lod| lod.mesh_digest()),
            "mesh_jobs_queued": self.lod.as_ref().map_or(0, |lod| lod.counters().mesh_jobs),
        });
        // The other players' cracks this client draws (LevelRenderer.destroyingBlocks).
        let destroying: Vec<_> = self
            .destroying
            .iter()
            .map(|(id, (pos, stage, _))| json!({ "id": id, "pos": pos, "stage": stage }))
            .collect();
        // Its own `json!` object: the status macro is already at the crate's recursion limit.
        let display = self
            .window
            .as_deref()
            .and_then(horizon_client::monitor::of)
            .map(|m| {
                json!({
                    "width": m.size().width,
                    "height": m.size().height,
                    "scale": m.scale_factor(),
                    "refresh_hz": m.refresh_rate_millihertz().map(|r| r.div_ceil(1000)),
                })
            });
        let mut status = json!({
            "screen": self.screen_name(),
            "debug": {
                "overlay": self.debug,
                "hitboxes": self.debug_entry("entity_hitboxes"),
                "chunk_borders": self.debug_entry("chunk_borders"),
                "pause_menu": self.pause_menu,
                "advanced_tooltips": self.settings.file.bool("advancedItemTooltips"),
                "pause_on_lost_focus": self.settings.file.bool("pauseOnLostFocus"),
                "clipboard": self.clipboard.copied(),
            },
            "dimension": self.dim.id(),
            "creative": self.creative,
            "player": player,
            "yaw": self.yaw,
            "pitch": self.pitch,
            "target": target,
            "selected": self.selected + 1,
            "held": self.held().map(|s| json!({ "item": &*s.item, "count": s.count })),
            "offhand": self.offhand.as_ref().map(|s| json!({ "item": &*s.item, "count": s.count, "damage": s.damage })),
            "keys": self.keys.iter().map(|k| format!("{k:?}")).collect::<Vec<_>>(),
            // The keyboard as the OS reports it (Shift and Ctrl in screens).
            "fps": self.fps,
            "frames": self.frames,
            "ticks": self.ticks,
            "day_time": self.world.day_time,
            "weather": {
                "raining": self.world.weather.raining,
                "thundering": self.world.weather.thundering,
            },
            "music": self.music.current(&self.audio.engine),
            "sounds": self.audio.census(),
            "fishing": self.hook_status(),
            "tridents": self.tridents.len(),
            "rockets": self.rockets.len(),
            "fight": self.dragon_status(),
            // A client of a server (single player's server thread) knows the
            // carts it was sent.
            "carts": self.remote_carts().unwrap_or_else(|| self.carts.iter().map(|c| serde_json::json!({"kind": c.kind.id(), "position": [c.position.x, c.position.y, c.position.z], "velocity": [c.velocity.x, c.velocity.y, c.velocity.z]})).collect::<Vec<_>>()),
            "riding": self.riding,
            "using": self.using,
            "render_distance": self.effective_render_distance(),
            "chunks": self.world.chunks.len(),
            "mobs": self.mobs.len(),
            "block_entities": self.world.block_entities.len(),
            "pending_chunks": self.streaming.pending() + self.pending_uploads.len() + self.remote_backlog(),
            "terrain_loading": self.terrain_loading(),
            "generated_chunks": self.streaming.generated_total,
            "meshed_sections": self.streaming.meshed_total,
            "streaming": self.streaming.stages().into_iter().map(|(k, v)| (k.to_string(), v.into())).collect::<serde_json::Map<_, _>>(),
            "dirty_light": self.world.dirty_light.len(),
            "renderer": renderer,
            "display": display,
            "uptime_seconds": self.started.elapsed().as_secs_f64(),
            "server": self.remote_status(),
            // The names the name tags show now, seen from the eyes.
            "name_tags": self
                .eye_position()
                .map(|e| self.shown_name_tags(glam::DVec3::from_array(e))),
        });
        status["lod"] = lod;
        // Why `frames` stands still, if it does (#19436).
        let not_drawn = self.renderer.as_ref().and_then(|r| r.not_drawn());
        status["not_drawn"] = not_drawn.map(|n| n.as_str()).into();
        // Parallel Tick: the setting, whether the next tick shares its work, and Auto's state.
        let (setting, on, auto) = horizon_client::parallel::status();
        status["parallel_tick"] = json!({ "setting": setting, "on": on, "auto": auto });
        let (target, sampled) = self.lod.as_ref().map_or((0, 0), |lod| lod.progress());
        status["lod"]["target_tiles"] = target.into();
        status["lod"]["sampled_target_tiles"] = sampled.into();
        let (kept, kept_bytes) = self.lod.as_ref().map_or((0, 0), |lod| lod.kept());
        status["lod"]["kept_tiles"] = kept.into();
        status["lod"]["kept_mb"] = (kept_bytes >> 20).into();
        let (wanted, refined) = self
            .lod
            .as_ref()
            .map_or((0, 0), |lod| lod.detail_progress());
        status["lod"]["detail_target_columns"] = wanted.into();
        status["lod"]["refined_target_columns"] = refined.into();
        status["pending_uploads"] = self.pending_uploads.len().into();
        status["destroying"] = json!(destroying);
        status["physical_keys"] = json!(physical_keys);
        status["heard"] = json!(self.audio.heard);
        status["stopped_sounds"] = json!(self.audio.stopped);
        // Boats, minecarts, armor stands, item frames and paintings.
        status["objects"] = json!(self.objects_status());
        status["lightning"] = json!({"bolts": self.bolts.len(), "struck": self.lightning_seen[0],
            "flashes": self.lightning_seen[1], "flash": self.flash});
        // Primed TNT, falling blocks, projectiles, tridents and end crystals.
        status["projectiles"] = json!(self.projectiles_status());
        let mut fangs_vertices = Vec::new();
        {
            let mut draw = self.fangs_geometry(glam::DVec3::ZERO, 0.5, false);
            for fangs in &self.fangs.list {
                draw(fangs, &mut fangs_vertices);
            }
        }
        status["fangs_vertices"] = json!(fangs_vertices.len());
        status["maps"] = json!(self.maps_status());
        // The particles made so far, by type.
        status["particles"] = json!(self.particles.made());
        // The pickup particles made so far, by what was taken.
        status["pickups"] = json!(self.pickups.made());
        // The world border this side knows of.
        status["border"] = json!({ "center": self.border.center(), "size": self.border.size() });
        // The scoreboard sidebar the HUD shows.
        status["sidebar"] = self.sidebar_status();
        // Who caused the input, and whether a repro recording runs.
        let mut input = self.input_trace.summary();
        self.repro
            .fill_summary(&mut input, self.input_trace.events());
        status["input"] = input;
        status
    }
}

/// PCI vendor IDs of the GPU makers players have (Apple's is wgpu's Metal value).
fn vendor_name(id: u32) -> String {
    match id {
        0x10de => "nvidia".into(),
        0x1002 | 0x1022 => "amd".into(),
        0x8086 => "intel".into(),
        0x106b => "apple".into(),
        0x5143 => "qualcomm".into(),
        0x13b5 => "arm".into(),
        0x10005 => "mesa".into(),
        0 => String::new(),
        other => format!("{other:#06x}"),
    }
}

/// After three command words, consume just one delimiter before the path.
fn audio_record_path(mut line: &str) -> Option<&std::path::Path> {
    for word in ["audio", "record", "start"] {
        line = line.trim_start().strip_prefix(word)?;
        let delimiter = line.chars().next().filter(|c| c.is_whitespace())?;
        line = &line[delimiter.len_utf8()..];
    }
    (!line.is_empty()).then(|| std::path::Path::new(line))
}

/// A `key KEY down|up|tap|repeat` line's key and action.
fn socket_key(line: &str) -> Option<(KeyCode, &str)> {
    let mut words = line.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("key"), Some(key), Some(action @ ("down" | "up" | "tap" | "repeat"))) => {
            Some((key_code(key)?, action))
        }
        _ => None,
    }
}

/// The key a `key <name> tap|up` command releases, whatever its handler does.
fn released_modifier(line: &str) -> Option<KeyCode> {
    let mut words = line.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("key"), Some(key), Some("tap" | "up")) => key_code(key),
        _ => None,
    }
}

fn key_code(name: &str) -> Option<KeyCode> {
    let name = name.to_ascii_lowercase();
    // The game's own names (`key.keyboard.w`), which a recording writes.
    if let Some(code) = horizon_client::keybinds::key_code(&name) {
        return Some(code);
    }
    let letters = [
        KeyCode::KeyA,
        KeyCode::KeyB,
        KeyCode::KeyC,
        KeyCode::KeyD,
        KeyCode::KeyE,
        KeyCode::KeyF,
        KeyCode::KeyG,
        KeyCode::KeyH,
        KeyCode::KeyI,
        KeyCode::KeyJ,
        KeyCode::KeyK,
        KeyCode::KeyL,
        KeyCode::KeyM,
        KeyCode::KeyN,
        KeyCode::KeyO,
        KeyCode::KeyP,
        KeyCode::KeyQ,
        KeyCode::KeyR,
        KeyCode::KeyS,
        KeyCode::KeyT,
        KeyCode::KeyU,
        KeyCode::KeyV,
        KeyCode::KeyW,
        KeyCode::KeyX,
        KeyCode::KeyY,
        KeyCode::KeyZ,
    ];
    let digits = [
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    if let [c] = name.as_bytes() {
        return match c {
            b'a'..=b'z' => Some(letters[usize::from(c - b'a')]),
            b'0'..=b'9' => Some(digits[usize::from(c - b'0')]),
            _ => None,
        };
    }
    Some(match name.as_str() {
        "space" => KeyCode::Space,
        "shift" | "lshift" => KeyCode::ShiftLeft,
        "ctrl" | "control" | "lctrl" => KeyCode::ControlLeft,
        // The edit modifier on macOS (Cmd+A selects all there).
        "super" | "cmd" | "meta" => KeyCode::SuperLeft,
        "esc" | "escape" => KeyCode::Escape,
        "tab" => KeyCode::Tab,
        "enter" | "return" => KeyCode::Enter,
        "f1" => KeyCode::F1,
        "f2" => KeyCode::F2,
        "f3" => KeyCode::F3,
        "f4" => KeyCode::F4,
        "f5" => KeyCode::F5,
        "f6" => KeyCode::F6,
        "f11" => KeyCode::F11,
        "slash" | "/" => KeyCode::Slash,
        "backspace" => KeyCode::Backspace,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "insert" => KeyCode::Insert,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "left" => KeyCode::ArrowLeft,
        "right" => KeyCode::ArrowRight,
        "up" => KeyCode::ArrowUp,
        "down" => KeyCode::ArrowDown,
        _ => return None,
    })
}

/// The (times, detail) switches `gpu-passes [on|off|detail]` leaves, given the current ones.
fn gpu_pass_switches(word: Option<&str>, now: (bool, bool)) -> Result<(bool, bool)> {
    match word {
        None => Ok(now),
        Some("on") => Ok((true, false)),
        Some("detail") => Ok((true, true)),
        Some("off") => Ok((false, false)),
        Some(other) => Err(format!("unknown gpu pass mode {other}").into()),
    }
}

/// Adds the timed passes to a frame summary: Horizon's own under `gpu_passes`, the shader
/// pack's (its sky, shadow map, post passes and tone map, by the names its manifest gives
/// them) under `shader_passes`. Two keys, since a pack may name a pass as one of Horizon's
/// ("World"). An empty list adds nothing.
fn add_pass_times(summary: &mut Value, own: Vec<(String, f32)>, pack: Vec<(String, f32)>) {
    for (key, passes) in [("gpu_passes", own), ("shader_passes", pack)] {
        if !passes.is_empty() {
            summary[key] = Value::Object(
                passes
                    .into_iter()
                    .map(|(name, ms)| (name, json!(ms)))
                    .collect(),
            );
        }
    }
}

/// The `gpu-passes` reply: the switches and what detail can show on this device.
fn gpu_passes_reply(
    passes: bool,
    detail: bool,
    support: Option<pack_timing::DetailSupport>,
) -> Value {
    let shown = support.map(pack_timing::support_json);
    let field = |key: &str, none: Value| shown.as_ref().map_or(none, |s| s[key].clone());
    json!({
        "ok": true,
        "gpu_passes": passes,
        "detail": detail,
        "parts_mode": field("parts_mode", Value::Null),
        "counters": field("counters", json!(false)),
        "fragment_unit": field("fragment_unit", Value::Null),
    })
}

/// The title's own screens (not one opened over it, as Options is) take the
/// text: the world name, the seed, a server's address.
pub(super) fn title_owns_text(screen: &Screen, title_up: bool) -> bool {
    title_up && *screen == Screen::Playing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::event_loop::NoEventLoop;

    #[test]
    #[ignore = "daily"]
    fn benchmark_smoke_counts_each_burst_before_the_particle_tick() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.options.benchmark = Some("autotune-quick".into());
            game.particles.clear();
            let (reply, _) = std::sync::mpsc::channel();
            let command =
                "benchmark-fixture particle campfire_signal_smoke -1100.5 117 -373 3 1 4 96";
            for _ in 0..2 {
                let response = game.control_command(command, &reply, &NoEventLoop).unwrap();
                assert_eq!(response, Some(json!({ "queued": 96 })));
                assert!(game.particles.is_empty(), "nothing has drained the queue");
            }
        });
    }

    #[test]
    fn the_title_takes_text_only_on_its_own_screens() {
        assert!(title_owns_text(&Screen::Playing, true));
        assert!(!title_owns_text(&Screen::Playing, false));
        assert!(!title_owns_text(&Screen::Options, true));
        assert!(!title_owns_text(&Screen::Chat, true));
    }

    #[test]
    fn the_audio_record_path_preserves_adjacent_and_trailing_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let expected = dir.path().join("my  take.wav ");
        let line = format!("audio record start {}", expected.display());
        let path = audio_record_path(&line).unwrap();
        std::fs::File::create_new(path).unwrap();
        assert_eq!(path, expected);
        assert!(!dir.path().join("my take.wav").exists());
        assert!(audio_record_path("audio record start ").is_none());
    }

    #[test]
    fn a_failed_take_does_not_make_a_status_request_fail() {
        let snapshot = horizon_client::audio::CaptureSnapshot {
            error: Some("disk full".into()),
            failed: true,
            frames_written: 44,
            ..Default::default()
        };
        let reply = record_status_json(&snapshot);
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["failed"], true);
        assert_eq!(reply["capture_error"], "disk full");
        assert_eq!(reply["frames_written"], 44);
        assert!(reply.get("error").is_none());
    }

    #[test]
    fn audio_status_names_the_listener_the_output_and_the_capture() {
        let status = horizon_client::audio::AudioStatus {
            listener: [1.0, 64.0, -2.0],
            listener_yaw: 90.0,
            listener_pitch: -10.0,
            live: true,
            output: Some(horizon_client::audio::AudioOutput {
                device_name: "test device".into(),
                sample_rate: 48_000,
                channels: 2,
                sample_format: "f32".into(),
            }),
            capture: horizon_client::audio::CaptureSnapshot {
                active: true,
                finalizing: false,
                failed: false,
                error: None,
                path: Some("take.wav".into()),
                sample_rate: Some(48_000),
                channels: Some(2),
                frames_written: 480,
                frames_pushed: 480,
                bytes_written: 3840,
                started_stream_frame: Some(10_000),
                ended_stream_frame: None,
                started_unix_ms: Some(1_700_000_000_000),
                started_tick: Some(42),
                duration_seconds: Some(0.01),
            },
        };
        let reply = audio_status_json(&status);
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["listener"]["position"], json!([1.0, 64.0, -2.0]));
        assert_eq!(reply["listener"]["yaw"], 90.0);
        assert_eq!(reply["live"], true);
        assert_eq!(reply["output"]["device"], "test device");
        assert_eq!(reply["output"]["sample_rate"], 48_000);
        assert_eq!(reply["output"]["channels"], 2);
        let capture = capture_json(&status.capture);
        assert_eq!(capture["active"], true);
        assert_eq!(capture["path"], "take.wav");
        assert_eq!(capture["frames_written"], 480);
        assert_eq!(capture["started_stream_frame"], 10_000);
        assert_eq!(capture["started_unix_ms"], 1_700_000_000_000i64);
        assert_eq!(capture["started_tick"], 42);
        assert!(capture["error"].is_null());
        assert!(FEATURES.contains(&"audio"));
    }

    #[test]
    fn hello_names_the_protocol_the_release_and_the_command_groups() {
        let reply = hello();
        assert_eq!(reply["release"], horizon_core::release::VERSION);
        let protocol = reply["protocol"].as_str().unwrap();
        let parts: Vec<_> = protocol.split('.').collect();
        assert!(
            parts.len() == 3 && parts.iter().all(|p| p.parse::<u32>().is_ok()),
            "{protocol}"
        );
        let features = reply["features"].as_array().unwrap();
        assert!(!features.is_empty());
        let mut names: Vec<_> = features.iter().filter_map(Value::as_str).collect();
        assert_eq!(names.len(), features.len());
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), features.len(), "a group is named twice");
    }

    #[test]
    fn a_shader_packs_passes_sit_beside_horizons_own_and_only_while_timed() {
        let times = |names: &[(&str, f32)]| -> Vec<(String, f32)> {
            names.iter().map(|&(n, ms)| (n.to_owned(), ms)).collect()
        };
        let mut summary = json!({ "frames": 60 });
        add_pass_times(
            &mut summary,
            times(&[("World", 0.25), ("HUD", 0.0625)]),
            times(&[("Sky", 0.125), ("World", 0.5)]),
        );
        assert_eq!(
            summary["gpu_passes"],
            json!({ "World": 0.25, "HUD": 0.0625 })
        );
        assert_eq!(
            summary["shader_passes"],
            json!({ "Sky": 0.125, "World": 0.5 })
        );

        let mut summary = json!({ "frames": 60 });
        add_pass_times(&mut summary, times(&[("World", 0.25)]), Vec::new());
        assert_eq!(
            summary,
            json!({ "frames": 60, "gpu_passes": { "World": 0.25 } })
        );
        add_pass_times(&mut summary, Vec::new(), Vec::new());
        assert_eq!(
            summary,
            json!({ "frames": 60, "gpu_passes": { "World": 0.25 } })
        );
    }

    #[test]
    fn gpu_passes_detail_replies_detail_and_on_turns_it_off_again() {
        let support = pack_timing::DetailSupport {
            parts: pack_timing::PartsMode::SeparatePasses,
            encoder_stamps: false,
            counters: true,
            fragment_unit: Some(pack_timing::FragmentUnit::Quad),
        };
        let (passes, detail) = gpu_pass_switches(Some("detail"), (false, false)).unwrap();
        let reply = gpu_passes_reply(passes, detail, Some(support));
        assert_eq!(reply["detail"], true);
        assert_eq!(reply["gpu_passes"], true);
        assert_eq!(reply["parts_mode"], "separate_passes");
        assert_eq!(reply["counters"], true);
        assert_eq!(reply["fragment_unit"], "quad");
        let (passes, detail) = gpu_pass_switches(Some("on"), (passes, detail)).unwrap();
        let reply = gpu_passes_reply(passes, detail, None);
        assert_eq!(
            (reply["gpu_passes"].as_bool(), reply["detail"].as_bool()),
            (Some(true), Some(false))
        );
        assert_eq!(
            (reply["parts_mode"].is_null(), reply["counters"].as_bool()),
            (true, Some(false))
        );
        assert_eq!(
            gpu_pass_switches(Some("off"), (true, true)).unwrap(),
            (false, false)
        );
        assert_eq!(gpu_pass_switches(None, (true, true)).unwrap(), (true, true));
        assert!(gpu_pass_switches(Some("nope"), (false, false)).is_err());
    }

    #[test]
    fn camera_pose_parses_finite_values_and_clamps_pitch() {
        let camera =
            parse_control_camera(&["camera", "pose", "10.5", "64", "-2.25", "123", "-135"])
                .unwrap();
        assert_eq!(camera.position, Vec3::new(10.5, 64.0, -2.25));
        assert_eq!(camera.yaw, 123.0);
        assert_eq!(camera.pitch, -90.0);
        assert_eq!(camera.roll, None);
        assert_eq!(camera.fov, None);

        let camera = parse_control_camera(&[
            "camera", "pose", "10.5", "64", "-2.25", "123", "-135", "--roll", "15", "--fov", "200",
        ])
        .unwrap();
        assert_eq!(camera.roll, Some(15.0));
        assert_eq!(camera.fov, Some(179.0));

        let camera = parse_control_camera(&[
            "camera", "pose", "10.5", "64", "-2.25", "123", "-135", "--fov", "80",
        ])
        .unwrap();
        assert_eq!(camera.roll, None);
        assert_eq!(camera.fov, Some(80.0));
    }

    #[test]
    fn camera_path_keyframes_parse_optional_roll_and_fov() {
        let keyframe = parse_control_camera_keyframe(
            &[
                "camera", "path", "add", "250", "10.5", "64", "-2.25", "123", "-135",
            ],
            5.0,
            80.0,
        )
        .unwrap();
        assert_eq!(keyframe.time_ms, 250);
        assert_eq!(keyframe.position, [10.5, 64.0, -2.25]);
        assert_eq!(keyframe.yaw, 123.0);
        assert_eq!(keyframe.pitch, -90.0);
        assert_eq!(keyframe.roll, 5.0);
        assert_eq!(keyframe.fov, 80.0);

        let keyframe = parse_control_camera_keyframe(
            &[
                "camera", "path", "add", "250", "10.5", "64", "-2.25", "123", "-10", "--roll",
                "15", "--fov", "200",
            ],
            5.0,
            80.0,
        )
        .unwrap();
        assert_eq!(keyframe.roll, -15.0);
        assert_eq!(keyframe.fov, 179.0);
        assert!(
            parse_control_camera_keyframe(
                &["camera", "path", "add", "250", "NaN", "64", "0", "0", "0",],
                0.0,
                70.0,
            )
            .is_err()
        );
    }

    #[test]
    fn camera_path_interpolates_the_rendered_orientation_when_turning_and_rolling() {
        let mut track = CameraTrack::new();
        for line in [
            "camera path add 0 0 64 0 0 0",
            "camera path add 1000 0 64 0 90 0 --roll 90",
            "camera path add 2000 0 64 0 90 0",
        ] {
            let previous = track.keyframes.last().map_or(0.0, |key| key.roll);
            let words = line.split_whitespace().collect::<Vec<_>>();
            track.insert(parse_control_camera_keyframe(&words, previous, 70.0).unwrap());
        }
        // Halfway from identity to Y(-90) Z(-90), the unit quaternion is
        // (1, -1, -1, 3) / sqrt(12). A reversed roll flips the pitch.
        let mid = control_camera_from_pose(track.evaluate(500).unwrap());
        assert!((mid.yaw - 45.0).abs() < 0.001);
        assert!((mid.pitch + 19.47122).abs() < 0.001);
        assert!((mid.roll.unwrap() - 45.0).abs() < 0.001);
        let end = control_camera_from_pose(track.evaluate(2000).unwrap());
        assert_eq!(end.roll, Some(90.0));
    }

    #[test]
    fn camera_pose_rejects_non_finite_values() {
        for value in ["NaN", "inf", "-inf"] {
            assert!(
                parse_control_camera(&["camera", "pose", value, "64", "0", "0", "0",]).is_err(),
                "{value}"
            );
        }
        assert!(
            parse_control_camera(&["camera", "pose", "0", "64", "0", "0"]).is_err(),
            "a missing pitch is an error"
        );
        for extra in [
            &["--roll"][..],
            &["--roll", "NaN"][..],
            &["--roll", "1", "--roll", "2"][..],
            &["15"][..],
        ] {
            let mut words = vec!["camera", "pose", "0", "64", "0", "0", "0"];
            words.extend(extra.iter().copied());
            assert!(parse_control_camera(&words).is_err(), "{extra:?}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn camera_commands_pose_status_and_turn_off_the_control_camera() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (reply, _) = std::sync::mpsc::channel();
            let status = game
                .control_command("camera status", &reply, &NoEventLoop)
                .unwrap()
                .unwrap();
            assert_eq!(status["active"], false);
            assert!(status["position"].is_null());
            assert!(status["yaw"].is_null());
            assert!(status["pitch"].is_null());
            assert!(status["roll"].is_null());
            assert!(status["fov"].is_null());

            let response = game
                .control_command(
                    "camera pose 12 70 -8 42 -12 --roll 15 --fov 80",
                    &reply,
                    &NoEventLoop,
                )
                .unwrap();
            assert_eq!(response, Some(json!({ "ok": true })));
            let camera = game.control_camera.unwrap();
            assert_eq!(camera.position, Vec3::new(12.0, 70.0, -8.0));
            assert_eq!(camera.yaw, 42.0);
            assert_eq!(camera.pitch, -12.0);
            assert_eq!(camera.roll, Some(15.0));
            assert_eq!(camera.fov, Some(80.0));

            let error = game
                .control_command("camera pose NaN 70 -8 42 -12", &reply, &NoEventLoop)
                .unwrap_err();
            assert!(error.to_string().contains("finite"), "{error}");
            let after = game.control_camera.unwrap();
            assert_eq!(
                (after.position, after.yaw, after.pitch),
                (camera.position, camera.yaw, camera.pitch),
                "a rejected pose leaves the active camera unchanged"
            );

            let status = game
                .control_command("camera status", &reply, &NoEventLoop)
                .unwrap()
                .unwrap();
            assert_eq!(status["active"], true);
            assert_eq!(status["position"], json!([12.0, 70.0, -8.0]));
            assert_eq!(status["yaw"], json!(42.0));
            assert_eq!(status["pitch"], json!(-12.0));
            assert_eq!(status["roll"], json!(15.0));
            assert_eq!(status["fov"], json!(80.0));

            let response = game
                .control_command("camera off", &reply, &NoEventLoop)
                .unwrap();
            assert_eq!(response, Some(json!({ "ok": true })));
            assert!(game.control_camera.is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn camera_path_playback_interpolates_and_finishes_at_the_last_keyframe() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (reply, finished) = std::sync::mpsc::channel();
            assert!(
                game.control_command("camera path play", &reply, &NoEventLoop)
                    .is_err()
            );
            for line in [
                "camera path add 0 0 70 0 0 -10 --roll 0 --fov 70",
                "camera path add 1000 10 70 0 90 -10 --roll 20 --fov 90",
            ] {
                assert_eq!(
                    game.control_command(line, &reply, &NoEventLoop).unwrap(),
                    Some(json!({ "ok": true }))
                );
            }
            assert!(
                game.control_command("camera path play", &reply, &NoEventLoop)
                    .unwrap()
                    .is_none()
            );
            let camera = game.control_camera.unwrap();
            assert_eq!(camera.position, Vec3::new(0.0, 70.0, 0.0));
            assert_eq!(
                (camera.yaw, camera.pitch, camera.roll, camera.fov),
                (0.0, -10.0, Some(0.0), Some(70.0))
            );
            assert!(
                game.control_command("camera pose NaN 70 0 0 0", &reply, &NoEventLoop)
                    .is_err()
            );
            assert!(game.control_camera_path.started.is_some());
            assert!(finished.try_recv().is_err());
            let status = game
                .control_command("camera status", &reply, &NoEventLoop)
                .unwrap()
                .unwrap();
            assert_eq!(status["path"]["playing"], true);
            assert_eq!(status["path"]["duration_ms"], 1000);

            let half_second_ago = std::time::Instant::now()
                .checked_sub(Duration::from_millis(500))
                .unwrap();
            game.control_camera_path.started = Some(half_second_ago);
            game.advance_control_camera_path();
            let camera = game.control_camera.unwrap();
            assert!(
                camera.position.x > 0.1 && camera.position.x < 9.9,
                "{camera:?}"
            );
            assert!(camera.yaw > 1.0 && camera.yaw < 89.0, "{camera:?}");
            assert!(camera.roll.unwrap() > 0.1 && camera.roll.unwrap() < 19.9);
            assert!(camera.fov.unwrap() > 70.0 && camera.fov.unwrap() < 90.0);
            assert!(game.control_camera_path.started.is_some());

            let two_seconds_ago = std::time::Instant::now()
                .checked_sub(Duration::from_secs(2))
                .unwrap();
            game.control_camera_path.started = Some(two_seconds_ago);
            game.advance_control_camera_path();
            let finished_reply: Value =
                serde_json::from_str(&finished.try_recv().unwrap()).unwrap();
            assert_eq!(finished_reply["ok"], true);
            assert_eq!(finished_reply["duration_ms"], 1000);
            assert!(game.control_camera_path.started.is_none());
            let camera = game.control_camera.unwrap();
            assert_eq!(camera.position, Vec3::new(10.0, 70.0, 0.0));
            assert_eq!(
                (camera.yaw, camera.pitch, camera.roll, camera.fov),
                (90.0, -10.0, Some(20.0), Some(90.0))
            );

            assert!(
                game.control_command("camera path play", &reply, &NoEventLoop)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                game.control_command("camera off", &reply, &NoEventLoop)
                    .unwrap(),
                Some(json!({ "ok": true }))
            );
            let cancelled: Value = serde_json::from_str(&finished.try_recv().unwrap()).unwrap();
            assert_eq!(cancelled["error"], "camera path stopped");
            assert!(game.control_camera.is_none());
        });
    }

    #[test]
    fn taps_and_ups_always_release_their_key() {
        for line in ["key shift tap", "key shift up", "key  Shift  up"] {
            assert_eq!(released_modifier(line), Some(KeyCode::ShiftLeft), "{line}");
        }
        for line in [
            "key shift down",
            "key shift repeat",
            "key shift",
            "keys shift up",
            "key nope up",
        ] {
            assert_eq!(released_modifier(line), None, "{line}");
        }
    }

    #[test]
    fn a_benchmark_profile_only_goes_with_a_benchmark() {
        let parse = |args: &[&str]| {
            super::super::Options::parse(args.iter().map(|a| a.to_string())).map(|o| o.unwrap())
        };
        assert!(
            parse(&["--benchmark", "village", "--profile"])
                .unwrap()
                .benchmark_profile
        );
        assert!(
            !parse(&["--benchmark", "village"])
                .unwrap()
                .benchmark_profile
        );
        assert!(parse(&["--profile"]).is_err());
    }

    #[test]
    fn a_benchmark_set_only_goes_with_the_trip() {
        let parse = |args: &[&str]| {
            super::super::Options::parse(args.iter().map(|a| a.to_string())).map(|o| o.unwrap())
        };
        let set = parse(&["--benchmark", "travel", "--benchmark-set", "gpu-culling=on"]).unwrap();
        assert_eq!(set.benchmark_set, Some(("gpu-culling".into(), "on".into())));
        let before = parse(&["--benchmark-set", "gpu-culling=on", "--benchmark", "travel"]);
        assert!(before.is_ok());
        for args in [
            &[
                "--benchmark",
                "standard",
                "--benchmark-set",
                "gpu-culling=on",
            ][..],
            &["--benchmark-set", "gpu-culling=on"],
            &[
                "--benchmark",
                "travel",
                "--benchmark-set",
                "gpu-culling=auto",
            ],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
