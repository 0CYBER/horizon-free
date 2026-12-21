//! Fixed-clock offscreen export sessions shared by the control socket and client mods.

use super::{EventLoopCtl, Game, KeyCode, MouseButton, Screen, Vec3, native_export};
use crate::game::integrated::Integrated;

#[path = "export/live.rs"]
mod live;
use horizon_client::{
    Result,
    export::{
        EncoderConfig, EncoderPipe, ExportClock, ExportFolder, ExportManifest, ExportSpec, Format,
        FrameStep, ManifestPublication, ManifestState, Progress, Writer,
    },
    gfx::{ExportFrame, FRAME_EXPORT_STALL_TIMEOUT, pack_uniforms::FrameTiming},
    packet_source::PacketSource as _,
};
pub(super) use live::ExportIngress;
use live::LiveExport;
use mod_api::{ExportState, ExportStatus};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, mpsc::sync_channel},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const STALL: Duration = Duration::from_secs(30);
const NS_PER_MS: u64 = 1_000_000;

struct Start {
    spec: ExportSpec,
    hold: bool,
    settle: bool,
}

fn parse_start(args: &[&str]) -> Result<Start> {
    let [name, tail @ ..] = args else {
        return Err("export start needs a name".into());
    };
    let mut tail = tail;
    let mut size = None;
    let mut fps = None;
    let mut frames = None;
    let mut seconds = None;
    let mut format = Format::PngSequence;
    let mut hud = false;
    let mut hold = false;
    let mut settle = true;
    while let [flag, rest @ ..] = tail {
        tail = rest;
        match *flag {
            "--hud" => hud = true,
            "--hold" => hold = true,
            "--no-settle" => settle = false,
            "--size" | "--fps" | "--frames" | "--seconds" | "--format" => {
                let [value, rest @ ..] = tail else {
                    return Err(format!("missing value for {flag}").into());
                };
                tail = rest;
                match *flag {
                    "--size" => {
                        let (w, h) = value.split_once(['x', 'X']).ok_or("size must be WxH")?;
                        size = Some([w.parse()?, h.parse()?]);
                    }
                    "--fps" => {
                        let (num, den) = value.split_once('/').unwrap_or((value, "1"));
                        fps = Some((num.parse()?, den.parse()?));
                    }
                    "--frames" => frames = Some(value.parse::<u32>()?),
                    "--seconds" => seconds = Some(value.parse::<f64>()?),
                    "--format" => {
                        format = match *value {
                            "png" => Format::PngSequence,
                            "encoder" => Format::Encoder,
                            _ => return Err("format must be png or encoder".into()),
                        };
                    }
                    _ => unreachable!(),
                }
            }
            _ => return Err(format!("unknown export option {flag}").into()),
        }
    }
    let fps = fps.ok_or("export start needs --fps")?;
    let frames = match (frames, seconds) {
        (Some(_), Some(_)) => return Err("give either --frames or --seconds".into()),
        (Some(n), None) if n > 0 => n,
        (Some(_), None) => return Err("--frames must be positive".into()),
        (None, Some(s)) if s.is_finite() && s > 0.0 => {
            (s * f64::from(fps.0) / f64::from(fps.1)).ceil() as u32
        }
        (None, Some(_)) => return Err("--seconds must be positive and finite".into()),
        (None, None) => 0,
    };
    let spec = ExportSpec {
        name: (*name).into(),
        size: size.ok_or("export start needs --size")?,
        fps,
        frames,
        format,
        hud,
    };
    spec.validate(8192)?;
    Ok(Start { spec, hold, settle })
}

#[derive(Default)]
struct Requests {
    hold: bool,
    remaining: u32,
}

impl Requests {
    fn held(&self) -> bool {
        self.hold && self.remaining == 0
    }

    fn add(&mut self, count: u32) -> Result<u32> {
        if !self.hold || count == 0 {
            return Err("export step needs a held export and a positive frame count".into());
        }
        self.remaining = self
            .remaining
            .checked_add(count)
            .ok_or("too many export steps queued")?;
        Ok(self.remaining)
    }

    fn captured(&mut self) {
        self.remaining = self.remaining.saturating_sub(1);
    }

    fn check_command(&self, words: &[&str]) -> Result<()> {
        if words.first() == Some(&"pause") || (!self.held() && !allowed_while_running(words)) {
            return Err("an export is running; wait for it or use export stop".into());
        }
        Ok(())
    }
}

fn allowed_while_running(words: &[&str]) -> bool {
    matches!(
        words,
        [] | [
            "export"
                | "quit"
                | "hello"
                | "help"
                | "status"
                | "state"
                | "inventory"
                | "entities"
                | "entity"
                | "looking-at"
                | "find-block"
                | "input-log"
                | "memory"
                | "worlds"
                | "servers"
                | "options-get"
                | "effects"
                | "ui"
                | "block"
                | "getblock"
                | "biome"
                | "chunk"
                | "raycast"
                | "light"
                | "blocks"
                | "screen"
                | "messages"
                | "menu"
                | "narration"
                | "mobs"
                | "simulation"
                | "chat-log"
                | "events"
                | "wait-for"
                | "record-status"
                | "record-list",
            ..
        ] | ["audio", "status"]
            | ["audio", "record", "status"]
            | ["container", _, _, _]
            | ["studio", "replay" | "record", "status"]
            | ["profile", "status"]
            | ["profile", "client" | "server", "status"]
            | ["lan" | "friends" | "pad" | "camera", "status"]
            | ["profile", "status", "--side", "client" | "server"]
            | ["book" | "emote" | "gpu-passes" | "trace"]
            | ["render-capture" | "parallel-tick" | "gpu-culling"]
            | ["section-draws" | "section-cull" | "section-sides" | "sculk"]
            | ["stats"]
            | ["stats", "raw"]
    )
}

#[cfg(test)]
#[test]
fn running_export_allows_audio_queries_but_not_writes() {
    assert!(allowed_while_running(&["audio", "status"]));
    assert!(allowed_while_running(&["audio", "record", "status"]));
    assert!(!allowed_while_running(&["audio", "record", "stop"]));
    assert!(!allowed_while_running(&[
        "audio", "record", "start", "take.wav"
    ]));
}

pub(super) struct Session {
    spec: ExportSpec,
    mod_request: Option<u32>,
    stop_requested: bool,
    requests: Requests,
    settle: bool,
    stall_since: Option<Instant>,
    clock: ExportClock,
    real: Duration,
    visual_origin: i64,
    frame_elapsed: Duration,
    replay: Option<ReplayTime>,
    pending: Option<u32>,
    draining: Option<Drain>,
    submitted: u32,
    folder: Arc<ExportFolder>,
    gpu: String,
    previous_hide_gui: bool,
    pub(super) released_mappings: HashSet<std::result::Result<KeyCode, MouseButton>>,
    pub(super) server_clock: bool,
    live: Option<LiveExport>,
    writer: Option<JoinHandle<std::io::Result<u64>>>,
    cancel_encoder: Option<Box<dyn FnOnce() + Send>>,
    progress: Arc<Progress>,
}

struct Drain {
    state: &'static str,
    interruption: Option<&'static str>,
    writer_progress: Option<(u32, Instant)>,
    manifest: Option<ManifestJob>,
}

impl Drain {
    fn new(state: &'static str) -> Self {
        Self {
            state,
            interruption: None,
            writer_progress: None,
            manifest: None,
        }
    }
}

struct ManifestJob {
    event: Value,
    started: Instant,
    publication: Arc<ManifestPublication>,
    worker: std::io::Result<JoinHandle<std::io::Result<()>>>,
}

impl ManifestJob {
    fn spawn(
        event: Value,
        publish: impl FnOnce(&ManifestPublication) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        let publication = Arc::new(ManifestPublication::default());
        let worker_publication = Arc::clone(&publication);
        Self {
            event,
            started: Instant::now(),
            publication,
            worker: thread::Builder::new()
                .name("export-manifest".into())
                .spawn(move || publish(&worker_publication)),
        }
    }

    fn worker_finished(&self) -> bool {
        match &self.worker {
            Ok(worker) => worker.is_finished(),
            Err(_) => true,
        }
    }

    fn is_finished(&self) -> bool {
        self.publication.state() == ManifestState::Published || self.worker_finished()
    }

    /// Once the rename succeeds, staging cleanup can finish independently.
    fn finish(self, pending_error: &str) -> Value {
        if !self.worker_finished() {
            return self.detach(pending_error);
        }
        let outcome = self.worker.and_then(|writer| {
            writer
                .join()
                .map_err(|_| std::io::Error::other("export manifest thread panicked"))?
        });
        let mut event = self.event;
        if self.publication.state() != ManifestState::Published {
            let error = outcome.err().unwrap_or_else(|| {
                std::io::Error::other("manifest worker exited without publishing export.json")
            });
            if event["ok"] == true {
                Self::mark_failed(&mut event, &error.to_string());
            } else {
                log::warn!("could not publish export.json: {error}");
            }
        }
        event
    }

    fn detach(self, error: &str) -> Value {
        self.detach_at_deadline(error, false)
    }

    fn detach_at_deadline(mut self, error: &str, cancel_failed: bool) -> Value {
        // An aborted control export can publish its failure manifest after the
        // control reply. A mod's deadline settles its completion hook.
        let ok = self.event["ok"] == true;
        if ok || cancel_failed {
            match self.publication.cancel() {
                ManifestState::Published => {}
                ManifestState::Publishing => {
                    let message =
                        format!("{error} (export.json rename started, publication unconfirmed)");
                    let message = if let Some(cause) = self.event["error"].as_str() {
                        format!("{cause}. {message}")
                    } else {
                        message
                    };
                    Self::mark_failed(&mut self.event, &message);
                }
                _ if ok => Self::mark_failed(&mut self.event, error),
                _ => {}
            }
        }
        self.event
    }

    fn mark_failed(event: &mut Value, error: &str) {
        event["state"] = json!("failed");
        event["ok"] = json!(false);
        event["error"] = json!(error);
    }
}

struct ReplayTime {
    generation: u64,
    /// Recording positions share the export clock's integer nanoseconds.
    cursor_ns: u64,
    pre_roll: bool,
    initial_tick_phase: bool,
    partial: f32,
}

enum Output {
    Control(Option<EncoderConfig>),
    Mod {
        request: u32,
        pipe: Option<EncoderPipe>,
        stop: bool,
        ready: bool,
    },
}

impl Output {
    fn mod_request(&self) -> Option<u32> {
        match self {
            Self::Control(_) => None,
            Self::Mod { request, .. } => Some(*request),
        }
    }

    fn ready(&self) -> bool {
        !matches!(self, Self::Mod { ready: false, .. })
    }
}

impl Session {
    pub(super) fn is_mod_export(&self) -> bool {
        self.mod_request.is_some()
    }

    pub(super) fn mod_status(&self) -> Option<ExportStatus> {
        Some(native_export::status(
            self.mod_request?,
            &self.spec,
            ExportState::Running,
            self.pending.unwrap_or(self.submitted),
            self.progress.bytes(),
        ))
    }

    fn mod_completion(&self, event: &Value) -> Option<ExportStatus> {
        let request = self.mod_request?;
        let state = if event["ok"] == true {
            ExportState::Finished
        } else {
            ExportState::Failed
        };
        // Both counters are frozen together when the manifest job starts.
        let frames = event["frames_written"].as_u64().unwrap_or_default() as u32;
        let bytes = event["bytes_written"].as_u64().unwrap_or_default();
        Some(native_export::status(
            request, &self.spec, state, frames, bytes,
        ))
    }

    fn note_world_exit(&mut self, reason: &'static str) {
        if self.is_mod_export()
            && let Some(drain) = &mut self.draining
            && drain.manifest.is_none()
        {
            drain.interruption.get_or_insert(reason);
        }
    }

    fn release_server_clock(&mut self) {
        self.server_clock = false;
        self.live = None;
    }

    fn begin_drain(&mut self, state: &'static str, renderer: Option<&mut super::Renderer>) {
        self.release_server_clock();
        if self.draining.is_none() {
            self.draining = Some(Drain::new(state));
            self.pending = None;
            if let Some(renderer) = renderer {
                renderer.begin_finish_frame_export();
            }
        }
    }

    fn interrupt_for_world_exit(
        &mut self,
        reason: &'static str,
        renderer: Option<&mut super::Renderer>,
    ) {
        // The control socket has always drained to "stopped" on world exit.
        // Mods hear whether the world interrupted their take, after the same drain.
        self.begin_drain("stopped", renderer);
        self.note_world_exit(reason);
    }

    pub(super) fn interrupt_for_replay_close(&mut self, renderer: Option<&mut super::Renderer>) {
        if self.replay.is_some() {
            self.interrupt_for_world_exit("export interrupted because the replay closed", renderer);
        }
    }

    pub(super) fn request_stop(&mut self) {
        self.stop_requested = true;
    }

    fn stop_between_frames(&self) -> bool {
        self.stop_requested
            && self.draining.is_none()
            && self.pending.is_none()
            && self.submitted > 0
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.real
    }

    pub(super) fn frame_elapsed(&self) -> Duration {
        self.frame_elapsed
    }

    fn can_begin_frame(&self) -> bool {
        !self.requests.held()
            && self.draining.is_none()
            && self.pending.is_none()
            && self.live.as_ref().is_none_or(LiveExport::ready_for_frame)
    }

    fn begin_capture(&mut self) {
        let (num, den) = self.spec.fps;
        let next = u128::from(self.submitted) + 1;
        let ns = next * 1_000_000_000 * u128::from(den) / u128::from(num);
        let end = Duration::from_nanos(ns as u64);
        self.frame_elapsed = end - self.real;
        self.real = end;
        self.pending = Some(self.submitted);
    }

    fn capture_submitted(&mut self) {
        self.pending = None;
        self.stall_since = None;
        self.submitted += 1;
        self.requests.captured();
    }

    pub(super) fn visual_millis(&self) -> i64 {
        self.visual_origin + self.elapsed().as_millis() as i64
    }

    pub(super) fn timing(&self) -> FrameTiming {
        let (num, den) = self.spec.fps;
        FrameTiming::nth(
            self.submitted.saturating_add(1),
            1000.0 * f64::from(den) / f64::from(num),
        )
    }

    pub(super) fn replay_alpha(&self) -> Option<f64> {
        self.replay.as_ref().map(|r| f64::from(r.partial))
    }

    fn writer_finished(&self) -> bool {
        self.writer.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn cancel_output(&mut self) {
        self.progress.cancel();
        if let Some(cancel) = self.cancel_encoder.take() {
            cancel();
        }
    }

    fn begin_manifest(
        &mut self,
        mut state: &'static str,
        mut error: Option<String>,
    ) -> ManifestJob {
        // An abort can leave a sink inside a blocking write. Its worker still
        // owns cleanup, and must not hold up the game or its closing save.
        if let Some(writer) = self.writer.take().filter(JoinHandle::is_finished) {
            match writer.join() {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    error.get_or_insert_with(|| e.to_string());
                }
                Err(_) => {
                    error.get_or_insert_with(|| "export output thread panicked".into());
                }
            }
        }
        let snapshot = self
            .is_mod_export()
            .then(|| self.progress.freeze_and_snapshot());
        if let Some((_, _, true)) = snapshot {
            error
                .get_or_insert_with(|| "export output interrupted".into())
                .push_str(" (frame publication in progress, output unconfirmed)");
        }
        if error.is_some() {
            state = "failed";
        }
        let mut event = self.status(state);
        let frames_written = if let Some((frames, bytes, _)) = snapshot {
            event["bytes_written"] = json!(bytes);
            frames
        } else {
            // A control export can still finish an in-flight write after an abort.
            self.progress.frames()
        };
        event["frames_written"] = json!(frames_written);
        if let Some(error) = error {
            event["ok"] = json!(false);
            event["error"] = json!(error);
        }
        let folder = Arc::clone(&self.folder);
        let spec = self.spec.clone();
        let gpu = self.gpu.clone();
        ManifestJob::spawn(event, move |publication| {
            folder.write_manifest_tracked(
                &ExportManifest {
                    spec: &spec,
                    state,
                    frames_written,
                    build: horizon_core::release::VERSION,
                    gpu: &gpu,
                },
                publication,
            )
        })
    }

    /// Called once the renderer has handed off all copies. The writer owns
    /// the remaining file or pipe writes and its final flush.
    fn poll_writer_finish(&mut self, now: Instant, budget: Duration) -> Result<()> {
        let finished = self.writer_finished();
        let drain = self.draining.as_mut().unwrap();
        if !finished {
            let frames = self.progress.frames();
            let (previous, deadline) = drain.writer_progress.get_or_insert((frames, now + budget));
            if *previous != frames {
                (*previous, *deadline) = (frames, now + budget);
            }
            if now >= *deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "export writer stalled while finishing",
                )
                .into());
            }
        } else {
            let (state, interruption) = (drain.state, drain.interruption);
            let manifest = self.begin_manifest(state, interruption.map(str::to_owned));
            self.draining.as_mut().unwrap().manifest = Some(manifest);
        }
        Ok(())
    }

    fn poll_manifest_finish(&mut self, now: Instant, budget: Duration) -> Option<Value> {
        let manifest = self.draining.as_ref()?.manifest.as_ref()?;
        let stalled = "export manifest stalled while publishing export.json";
        if manifest.is_finished() {
            Some(self.take_manifest()?.finish(stalled))
        } else if now.saturating_duration_since(manifest.started) >= budget {
            let cancel_failed = self.is_mod_export();
            Some(
                self.take_manifest()?
                    .detach_at_deadline(stalled, cancel_failed),
            )
        } else {
            None
        }
    }

    fn take_manifest(&mut self) -> Option<ManifestJob> {
        self.draining.as_mut()?.manifest.take()
    }

    fn status(&self, state: &str) -> Value {
        json!({
            "ok": true, "active": matches!(state, "running" | "draining"), "state": state,
            "path": self.folder.path(), "frames_written": self.progress.frames(),
            "frames_submitted": self.submitted, "frames": self.spec.frames,
            "held": self.requests.held(), "queued": self.requests.remaining,
            "size": self.spec.size, "fps": self.spec.fps,
        })
    }
}

impl Game<'_> {
    /// Shared by the socket and redraw paths. A last credited tick may
    /// still be running after a timeout or an explicit stop released its lease.
    pub(super) fn export_server_calls_blocked(&self) -> bool {
        self.live_export_waiting()
            || self.integrated.as_ref().is_some_and(|server| {
                server.running_export_tick()
                    || self.export.as_ref().is_some_and(|session| {
                        session.replay.is_none() && session.draining.is_some()
                    })
            })
    }

    pub(super) fn export_gate(&mut self, words: &[&str]) -> Result<()> {
        if words.first() == Some(&"quit") {
            self.cancel_export_on_quit();
        }
        check_export_server_command(self.export_server_calls_blocked(), words)?;
        match &self.export {
            Some(session)
                if session.server_clock && matches!(words, ["server-hold", "on" | "off"]) =>
            {
                Ok(())
            }
            Some(session) if session.draining.is_some() && !allowed_while_running(words) => {
                Err("export output is draining".into())
            }
            Some(session) => session.requests.check_command(words),
            None => Ok(()),
        }
    }

    pub(super) fn frame_export_command(&mut self, words: &[&str]) -> Result<Value> {
        match words {
            ["start", args @ ..] => self.start_export(parse_start(args)?),
            ["step", n] => {
                let session = self.export.as_mut().ok_or("no active export")?;
                if session.draining.is_some() {
                    return Err("export output is draining".into());
                }
                session.requests.add(n.parse()?)?;
                Ok(session.status("running"))
            }
            ["stop"] => {
                self.begin_export_drain("stopped");
                Ok(self.export_status())
            }
            ["status"] => Ok(self.export_status()),
            _ => Err(
                "usage: export start NAME --size WxH --fps N[/D] | step N | stop | status".into(),
            ),
        }
    }

    fn export_status(&self) -> Value {
        self.export.as_ref().map_or_else(idle, |s| {
            s.status(if s.draining.is_some() {
                "draining"
            } else {
                "running"
            })
        })
    }

    fn start_export(&mut self, start: Start) -> Result<Value> {
        if self.export.is_some()
            || self.native_export.pending.is_some()
            || self.native_export.ending
            || self.screenshot_sequence.is_some()
            || self.pending_screenshot.is_some()
            || self.repro.replaying()
            || self.tick_script.playing()
        {
            return Err("another capture or script is active".into());
        }
        if !self.options.offscreen
            || self.options.paced_by_split
            || self.title.is_some()
            || self.screen != Screen::Playing
            || self.player.is_none()
            || self.pending_save.is_some()
        {
            return Err("export needs a world in play with --offscreen".into());
        }
        self.export_server()?;
        let renderer = self.renderer.as_ref().ok_or("no renderer")?;
        if renderer.screenshot.is_some() {
            return Err("a screenshot is already pending".into());
        }
        start
            .spec
            .validate(renderer.device.limits().max_texture_dimension_2d)?;
        let game_dir = Self::game_dir();
        let encoder = match start.spec.format {
            Format::PngSequence => None,
            Format::Encoder => Some(EncoderConfig::load(&game_dir, true)?),
        };
        let clock = ExportClock::new(start.spec.fps)?;
        let (live, folder) =
            admit_control_output(|| self.acquire_live_export(), &game_dir, &start.spec.name)?;
        self.start_admitted_export_session(start, folder, clock, Output::Control(encoder), live)
    }

    fn start_queued_export(&mut self, pending: native_export::PendingExport) {
        let ready = pending.scope == self.replay_scope()
            && self.native_lifecycle.epoch() == Some(pending.epoch)
            && self.check_mod_export_start().is_ok();
        let start = Start {
            spec: pending.spec,
            hold: false,
            settle: true,
        };
        let output = Output::Mod {
            request: pending.request,
            pipe: pending.encoder,
            stop: pending.stop,
            ready,
        };
        if let Err(error) = self.start_export_session(start, pending.folder, pending.clock, output)
        {
            log::warn!("could not start mod export {}: {error}", pending.request);
        }
    }

    fn start_export_session(
        &mut self,
        start: Start,
        folder: Arc<ExportFolder>,
        clock: ExportClock,
        output: Output,
    ) -> Result<Value> {
        self.start_admitted_export_session(start, folder, clock, output, None)
    }

    fn start_admitted_export_session(
        &mut self,
        start: Start,
        folder: Arc<ExportFolder>,
        clock: ExportClock,
        output: Output,
        live: Option<LiveExport>,
    ) -> Result<Value> {
        let gpu = self
            .renderer
            .as_ref()
            .map_or_else(String::new, |r| r.export_adapter_name());
        let replay = self.replay.export_driver().map(|driver| ReplayTime {
            generation: self.replay.generation,
            cursor_ns: (driver.position_ms_f64() * NS_PER_MS as f64).round() as u64,
            pre_roll: self.replay.standalone,
            initial_tick_phase: true,
            partial: (self.replay.virtual_tick_ms / 50.0).clamp(0.0, 1.0),
        });
        let mut session = Session {
            spec: start.spec,
            mod_request: output.mod_request(),
            stop_requested: matches!(&output, Output::Mod { stop: true, .. }),
            requests: Requests {
                hold: start.hold,
                remaining: 0,
            },
            settle: start.settle,
            stall_since: None,
            clock,
            real: Duration::ZERO,
            visual_origin: self.visual_millis(),
            frame_elapsed: Duration::ZERO,
            replay,
            pending: None,
            draining: None,
            submitted: 0,
            folder,
            gpu,
            previous_hide_gui: self.ui.hide_gui,
            released_mappings: HashSet::new(),
            server_clock: live.is_some(),
            live,
            writer: None,
            cancel_encoder: None,
            progress: Arc::default(),
        };
        let setup = (|| -> Result<()> {
            if !output.ready() {
                return Err("client changed before the mod export could start".into());
            }
            let (out, frames) = sync_channel::<ExportFrame>(3);
            let renderer = self.renderer.as_mut().ok_or("no renderer")?;
            renderer.begin_frame_export(session.spec.size, out)?;
            let recycle = renderer
                .frame_export_recycler()
                .ok_or("no export recycle queue")?;
            let pipe = match output {
                Output::Mod { pipe, .. } => pipe,
                Output::Control(config) => config
                    .map(|config| {
                        EncoderPipe::spawn(
                            &session.folder,
                            &config,
                            session.spec.size,
                            session.spec.fps,
                        )
                    })
                    .transpose()?,
            };
            let writer = match pipe {
                Some(pipe) => {
                    session.cancel_encoder = pipe.cancel_handle();
                    Writer::encoder(pipe)?
                }
                None if session.is_mod_export() => Writer::png_with_budget(
                    Arc::clone(&session.folder),
                    2,
                    &self.native_export.budget,
                )?,
                None => Writer::png(Arc::clone(&session.folder), 2)?,
            };
            session.progress = writer.progress();
            session.writer = Some(thread::Builder::new().name("export-output".into()).spawn(
                move || {
                    let result = frames.into_iter().try_for_each(|frame| {
                        writer.write_recycled(frame.index, frame.size, frame.rgb, &recycle)
                    });
                    let finished = writer.finish();
                    result.and(finished)
                },
            )?);
            if session.is_mod_export() {
                session.live = self.acquire_live_export()?;
                session.server_clock = session.live.is_some();
            }
            Ok(())
        })();
        let response = session.status("running");
        if !session.spec.hud {
            self.ui.hide_gui = true;
        }
        self.export = Some(session);
        if let Err(error) = setup {
            self.abort_export(Some(error.to_string()));
            return Err(error);
        }
        self.notify_window_resize();
        Ok(response)
    }

    pub(super) fn begin_export_drain(&mut self, state: &'static str) {
        if let Some(session) = &mut self.export {
            session.begin_drain(state, self.renderer.as_mut());
        }
    }

    pub(super) fn interrupt_export_for_world_exit(&mut self, reason: &'static str) {
        if let Some(session) = &mut self.export {
            session.interrupt_for_world_exit(reason, self.renderer.as_mut());
        }
    }

    pub(super) fn cancel_export_on_quit(&mut self) {
        self.native_export.pending.take();
        if self.export.is_some() {
            self.abort_export(Some("export cancelled because the game is closing".into()));
        }
    }

    pub(super) fn abort_export(&mut self, mut error: Option<String>) {
        let Some(session) = &mut self.export else {
            return;
        };
        session.release_server_clock();
        if session.is_mod_export()
            && session
                .draining
                .as_ref()
                .is_some_and(|d| d.manifest.is_some())
        {
            if !thread::panicking()
                && let Some(event) =
                    session.poll_manifest_finish(Instant::now(), FRAME_EXPORT_STALL_TIMEOUT)
            {
                self.finish_export(event);
            }
            return;
        }
        if let Some(manifest) = session.take_manifest() {
            let event = manifest.finish(
                error
                    .as_deref()
                    .unwrap_or("export cancelled while publishing export.json"),
            );
            self.finish_export(event);
            return;
        }
        session.cancel_output();
        if let Some(renderer) = &mut self.renderer
            && let Err(e) = renderer.abort_frame_export()
        {
            error.get_or_insert_with(|| e.to_string());
        }
        let manifest = session.begin_manifest(
            "failed",
            Some(error.unwrap_or_else(|| "export readback stopped".into())),
        );
        if session.is_mod_export() {
            let mut drain = Drain::new("failed");
            drain.manifest = Some(manifest);
            session.pending = None;
            session.draining = Some(drain);
        } else {
            self.finish_export(manifest.finish("export aborted"));
        }
    }

    fn finish_export(&mut self, mut event: Value) {
        let session = self.export.take().expect("active export");
        self.native_export.ending = session.is_mod_export();
        self.ui.hide_gui = session.previous_hide_gui;
        self.reconcile_export_releases(&session.released_mappings);
        self.visual_offset = session.visual_millis() - self.base_visual_millis();
        self.resume_flight_clock();
        self.replay.last_tick = Some(Instant::now());
        self.previous = Instant::now();
        if !thread::panicking() {
            if let Some(size) = self.resize_state.map(|state| state.size)
                && let Some(renderer) = &mut self.renderer
                && !renderer.device_lost()
                && (size.width, size.height) != (renderer.config.width, renderer.config.height)
            {
                renderer.resize(size.width, size.height);
            }
            self.notify_window_resize();
        }
        let status = session.mod_completion(&event);
        event["event"] = json!("export");
        self.events.note(self.ticks, event);
        if let Some(status) = status {
            self.finish_mod_export(status);
        }
    }

    pub(super) fn export_held(&self) -> bool {
        self.export
            .as_ref()
            .is_some_and(|s| s.requests.held() || s.draining.is_some())
    }

    pub(super) fn pending_mod_export(&self) -> bool {
        self.export.as_ref().is_some_and(Session::is_mod_export)
    }

    pub(super) fn poll_export(&mut self) {
        if let Some(pending) = self.native_export.pending.take() {
            self.start_queued_export(pending);
        }
        if let Err(error) = self.poll_live_export() {
            self.abort_export(Some(error.to_string()));
        }
        if self
            .export
            .as_ref()
            .is_some_and(Session::stop_between_frames)
        {
            self.begin_export_drain("stopped");
        }
        let Some(session) = &mut self.export else {
            return;
        };
        if session
            .draining
            .as_ref()
            .is_some_and(|d| d.manifest.is_some())
        {
            if let Some(event) =
                session.poll_manifest_finish(Instant::now(), FRAME_EXPORT_STALL_TIMEOUT)
            {
                self.finish_export(event);
            }
            return;
        }
        if let Some(error) = session.progress.error() {
            self.abort_export(Some(error.to_string()));
        } else if session.draining.is_some() {
            let drained = self
                .renderer
                .as_mut()
                .map_or(Ok(true), |r| r.poll_finish_frame_export());
            let result = match drained {
                Ok(true) => session.poll_writer_finish(Instant::now(), FRAME_EXPORT_STALL_TIMEOUT),
                Ok(false) => Ok(()),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                self.abort_export(Some(error.to_string()));
            }
        } else if self
            .renderer
            .as_ref()
            .is_some_and(|r| r.frame_export_failed())
        {
            self.abort_export(None);
        }
    }

    fn export_ready(&mut self) -> Result<bool> {
        let Some(session) = self.export.as_ref() else {
            return Ok(false);
        };
        if !session.settle {
            return Ok(true);
        }
        // The player's section can become ready without a client tick while
        // the export waits for uploads and the loading screen's close delay.
        self.tick_client_load();
        let ready = terrain_ready(
            self.player.as_ref().map(|p| p.position),
            self.streaming.center,
            self.scene_loading(super::screenshot_sequence::CaptureMode::Export),
        );
        let session = self.export.as_mut().unwrap();
        if !ready
            && session
                .stall_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                >= STALL
        {
            return Err("export stalled waiting for terrain and uploads for 30 seconds".into());
        }
        Ok(ready)
    }

    fn export_tick_ns(&self) -> u64 {
        (f64::from(self.tick_target_millis()) * NS_PER_MS as f64)
            .round()
            .max(1.0) as u64
    }

    pub(super) fn export_begin_frame(&mut self) -> Result<Option<FrameStep>> {
        if !self.export.as_ref().is_some_and(Session::can_begin_frame) {
            return Ok(None);
        }

        if let Some(replay) = self.export.as_mut().unwrap().replay.as_mut()
            && std::mem::take(&mut replay.pre_roll)
        {
            let pos = replay.cursor_ns / NS_PER_MS;
            replay.cursor_ns = pos * NS_PER_MS;
            replay.initial_tick_phase = false;
            let tick_ns = self.export_tick_ns();
            self.pre_roll_export(pos as u32)?;
            if self.export_held() {
                return Ok(None);
            }
            self.export
                .as_mut()
                .ok_or("the replay closed")?
                .clock
                .set_tick_phase(pos * NS_PER_MS % tick_ns);
        }
        let ready = self.export_ready()?;
        capture_when_ready(
            ready,
            self,
            |game| {
                let index = game.export.as_ref().ok_or("no frame export")?.submitted;
                index.checked_add(1).ok_or("export frame index overflow")?;
                game.renderer
                    .as_mut()
                    .ok_or("no renderer")?
                    .try_arm_export_frame(index)
            },
            |game| {
                let step = game.next_export_step()?;
                game.export.as_mut().unwrap().begin_capture();
                Ok(step)
            },
        )
    }

    fn next_export_step(&mut self) -> Result<FrameStep> {
        let session = self.export.as_ref().ok_or("no frame export")?;
        let (speed, remaining_ns) = match &session.replay {
            Some(replay) if replay.generation == self.replay.generation => {
                let driver = self.replay.export_driver().ok_or("the replay closed")?;
                if (driver.position_ms_f64() * NS_PER_MS as f64).round() as u64 != replay.cursor_ns
                {
                    return Err("the replay position changed outside the export clock".into());
                }
                let duration = u64::from(driver.duration_ms()) * NS_PER_MS;
                (driver.speed(), duration.saturating_sub(replay.cursor_ns))
            }
            Some(_) => return Err("the replay changed during export".into()),
            None if self.replay.playing() => return Err("a replay opened during export".into()),
            None => (1.0, u64::MAX),
        };
        let tick_ns = self.export_tick_ns();
        let session = self.export.as_mut().unwrap();
        if let Some(replay) = &mut session.replay
            && std::mem::take(&mut replay.initial_tick_phase)
        {
            session
                .clock
                .set_tick_phase((f64::from(replay.partial) * tick_ns as f64) as u64);
        }
        Ok(session
            .clock
            .step_until((speed * 1_000_000.0).round() as u32, tick_ns, remaining_ns)?)
    }

    pub(super) fn export_tick_frame(
        &mut self,
        step: &FrameStep,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<()> {
        let steps = self.clock.advance_set(step.sim, step.ticks, step.partial);
        if let Some(cursor) = self
            .export
            .as_ref()
            .and_then(|s| s.replay.as_ref())
            .map(|r| r.cursor_ns)
        {
            return self.apply_export_replay_step(step, cursor, Some(event_loop));
        }
        if let Some(live) = self.export.as_mut().and_then(|s| s.live.as_mut()) {
            live.begin_frame(steps);
        }
        Ok(())
    }

    pub(super) fn export_progress_frame(&mut self, event_loop: &dyn EventLoopCtl) -> Result<bool> {
        if self.export.as_ref().is_some_and(|s| s.server_clock) {
            return self.advance_live_export(event_loop);
        }
        Ok(true)
    }

    fn acquire_live_export(&self) -> Result<Option<LiveExport>> {
        self.export_server()?
            .map(|server| {
                let conn = self
                    .remote
                    .as_ref()
                    .ok_or("no local connection")?
                    .session
                    .serial();
                LiveExport::new(server, conn)
            })
            .transpose()
    }

    /// The same source admission check for the control socket and mod API.
    pub(super) fn export_server(&self) -> std::result::Result<Option<&Integrated>, &'static str> {
        let integrated = self.integrated.as_ref().filter(|server| {
            !server.stopped()
                && self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.session.address == "local")
        });
        export_source(
            self.replay.export_driver().is_some(),
            self.is_published(),
            self.options.paced_by_split || self.options.split_guest || self.has_split_players(),
            integrated,
        )
    }

    fn apply_export_replay_step(
        &mut self,
        step: &FrameStep,
        start: u64,
        event_loop: Option<&dyn EventLoopCtl>,
    ) -> Result<()> {
        let cursor = self.step_export_replay(step, start, event_loop)?;
        if let Some(replay) = self.export.as_mut().and_then(|s| s.replay.as_mut()) {
            replay.cursor_ns = cursor;
            replay.partial = step.partial;
        }
        Ok(())
    }

    pub(super) fn step_export_replay(
        &mut self,
        step: &FrameStep,
        start: u64,
        event_loop: Option<&dyn EventLoopCtl>,
    ) -> Result<u64> {
        let end = u64::from(
            self.replay
                .driver
                .as_ref()
                .ok_or("the replay closed")?
                .duration_ms(),
        ) * NS_PER_MS;
        let finish = drive_replay_frame(step, start, end, |time| {
            if self.export.as_ref().is_some_and(|s| s.draining.is_some()) {
                return Ok(());
            }
            match time {
                ReplayFrameTime::Tick(ns) => self.export_replay_tick(ns, event_loop),
                ReplayFrameTime::End(ns) => self.export_replay_to(recording_ms(ns)),
            }
        })?;
        self.report_export_replay(step.partial);
        Ok(finish)
    }

    fn export_replay_tick(
        &mut self,
        time_ns: u64,
        event_loop: Option<&dyn EventLoopCtl>,
    ) -> Result<()> {
        self.export_replay_to(recording_ms(time_ns))?;
        if self.replay.playing() {
            self.tick_replay_player_model();
            self.client_tick_steps(1, event_loop)?;
        }
        Ok(())
    }

    pub(super) fn pre_roll_export(&mut self, pos: u32) -> Result<()> {
        let (start, ticks) = pre_roll_times(pos);
        self.seek_studio_replay(start)?;
        self.replay.seek_report = false;
        for time in ticks {
            self.export_replay_tick(time, None)?;
        }
        self.export_replay_to(f64::from(pos))?;
        self.report_export_replay((pos % 50) as f32 / 50.0);
        Ok(())
    }

    fn settle_export_replay(&mut self) -> Result<()> {
        let Some(replay) = self.export.as_ref().and_then(|s| s.replay.as_ref()) else {
            return Ok(());
        };
        let has_player_column = self.player.as_ref().is_some_and(|player| {
            let at = player.position;
            self.world
                .chunks
                .contains_key(&((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4))
        });
        if !self
            .remote
            .as_ref()
            .is_some_and(|r| r.level_load.needs_load_packets(has_player_column))
        {
            return Ok(());
        }

        // A portal sends Respawn before it knows where the player will land.
        // Advance through the recorded loading interval without consuming a capture.
        let cursor = replay.cursor_ns;
        if self.replay.driver.as_ref().is_some_and(|r| r.is_finished()) {
            self.begin_export_drain("finished");
        } else {
            let step = self.next_export_step()?;
            self.clock.advance_set(step.sim, step.ticks, step.partial);
            self.apply_export_replay_step(&step, cursor, None)?;
        }
        Ok(())
    }

    pub(super) fn export_draw(&mut self) -> bool {
        if self.export.as_ref().is_some_and(|s| s.draining.is_some()) {
            return false;
        }
        let draw = (|| -> Result<bool> {
            let pending = self.export.as_ref().and_then(|s| s.pending);
            let renderer = self.renderer.as_mut().ok_or("no renderer")?;
            renderer.flush_frame_export_uploads();
            if !self.export_ready()? {
                self.settle_export_replay()?;
                return Ok(false);
            }
            let Some(index) = pending else {
                return Ok(false);
            };
            let renderer = self.renderer.as_mut().ok_or("no renderer")?;
            if !renderer.try_arm_export_frame(index)? {
                return Ok(false);
            }
            let session = self.export.as_ref().ok_or("no frame export")?;
            let elapsed = session.frame_elapsed;
            if !session.spec.hud {
                self.ui.hide_gui = true;
            }
            self.extras_frame(elapsed);
            let drawn = self.render_and_flip(elapsed)?;
            let copy_submitted = self
                .renderer
                .as_mut()
                .is_some_and(|renderer| !renderer.disarm_export_frame());
            if drawn && copy_submitted {
                let session = self.export.as_mut().ok_or("export ended before capture")?;
                session.capture_submitted();
                let limit = session.spec.frames != 0 && session.submitted >= session.spec.frames;
                let replay_ended = session.replay.is_some()
                    && self.replay.driver.as_ref().is_some_and(|r| r.is_finished());
                if session.stop_requested {
                    self.begin_export_drain("stopped");
                } else if limit || replay_ended {
                    self.begin_export_drain("finished");
                }
            } else {
                return Err("renderer refused an armed export frame".into());
            }
            Ok(drawn)
        })();
        match draw {
            Ok(drawn) => drawn,
            Err(error) => {
                self.abort_export(Some(error.to_string()));
                false
            }
        }
    }
}

impl Drop for Game<'_> {
    fn drop(&mut self) {
        if self.export.is_some() {
            self.abort_export(Some("game dropped during export".into()));
        }
    }
}

fn check_export_server_command(blocked: bool, words: &[&str]) -> Result<()> {
    if !blocked {
        return Ok(());
    }
    // A held take normally accepts commands that can reach the server through
    // the console, UI or a helper. While waiting, admit only local or queued work.
    let local_query = allowed_while_running(words)
        && !matches!(
            words,
            [
                "simulation" | "mobs" | "memory" | "getblock" | "container",
                ..
            ] | ["lan", "status"]
        );
    if local_query
        || matches!(
            words,
            ["look" | "turn" | "tp" | "fly" | "camera" | "disconnect", ..]
                | ["server-hold", "on" | "off"]
        )
    {
        Ok(())
    } else {
        Err("the integrated server is completing an export turn".into())
    }
}

fn admit_control_output(
    admit: impl FnOnce() -> Result<Option<LiveExport>>,
    game_dir: &std::path::Path,
    name: &str,
) -> Result<(Option<LiveExport>, Arc<ExportFolder>)> {
    let live = admit()?;
    let folder = Arc::new(ExportFolder::create(game_dir, name)?);
    Ok((live, folder))
}

fn export_source<T>(
    replay: bool,
    lan: bool,
    split: bool,
    integrated: Option<T>,
) -> std::result::Result<Option<T>, &'static str> {
    match (replay, lan, split, integrated) {
        (true, _, _, _) => Ok(None),
        (_, true, _, _) => Err("live export is unavailable while the world is open to LAN"),
        (_, _, true, _) => Err("live export is unavailable in splitscreen"),
        (_, _, _, None) => Err("live export needs a local single-player world"),
        (_, _, _, server) => Ok(server),
    }
}

fn terrain_ready(player: Option<Vec3>, center: (i32, i32), loading: bool) -> bool {
    // Simulation or a flight can move after update_world tracked the view.
    !loading && player.is_some_and(|at| super::player_chunk(at) == center)
}

fn capture_when_ready<T>(
    ready: bool,
    state: &mut T,
    reserve: impl FnOnce(&mut T) -> Result<bool>,
    advance: impl FnOnce(&mut T) -> Result<FrameStep>,
) -> Result<Option<FrameStep>> {
    if ready && reserve(state)? {
        return advance(state).map(Some);
    }
    Ok(None)
}

fn recording_ms(ns: u64) -> f64 {
    ns as f64 / NS_PER_MS as f64
}

enum ReplayFrameTime {
    Tick(u64),
    End(u64),
}

fn drive_replay_frame(
    step: &FrameStep,
    start: u64,
    end: u64,
    mut advance: impl FnMut(ReplayFrameTime) -> Result<()>,
) -> Result<u64> {
    let finish = (start + step.sim.as_nanos() as u64).min(end);
    for time in step
        .simulation_tick_offsets_ns()
        .map(|offset| start + offset)
        .take_while(|&time| time <= finish)
    {
        advance(ReplayFrameTime::Tick(time))?;
    }
    advance(ReplayFrameTime::End(finish))?;
    Ok(finish)
}

fn pre_roll_times(pos: u32) -> (u32, impl Iterator<Item = u64>) {
    let start = pos.saturating_sub(1000);
    // Align to the recording's 20 Hz boundaries. The snapshot supplies time zero.
    let first = (u64::from(start) / 50 + 1) * 50;
    let ticks = (first..=u64::from(pos))
        .step_by(50)
        .map(|time| time * NS_PER_MS);
    (start, ticks)
}

fn idle() -> Value {
    json!({ "ok": true, "active": false, "state": "idle" })
}

#[cfg(test)]
#[path = "export/tests.rs"]
mod tests;
