//! Repro recordings (docs/agent-control.md): a session's input, tick-stamped
//! state and (single player) a copy of the world, so a bug report can carry a
//! reproducible run. `record-start`/`record-stop` write it, `repro-export`
//! zips it with the logs and crash report, and `record-replay` loads the
//! world and feeds the inputs back, best effort.

pub mod bundle;
pub mod replay;

use bundle::{
    KEPT_RECORDINGS, MAX_RECORDING_SECS, bundle_scrub_terms, bundles_dir, home, keyframe_state,
    newest_recording, prune_dir, readme, recording_meta, recording_started_at, recordings_dir,
    resolve_recording, slug, spawn_lines, stamp, write_bundle,
};
use horizon_client::{Result, text::Text};
use horizon_core::geometry::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::{Duration, Instant, SystemTime},
};

pub use replay::{
    advance_replay, begin_replay, discard_replay_world, finish_replay, poll_pending_replay,
    replay_command, reply_error, stop_replay,
};

pub const HELP: &[&str] = &[
    "record-start [NAME] [--no-world]  record input, state and the world for a bug repro",
    "record-stop [--export]            stop the recording (and write the repro zip)",
    "record-status                     the running recording and replay, if any",
    "record-list                       the recordings and bundles on disk",
    "record-replay NAME [--stop] [--in-place] [--keep-world] [--timeout S]  replay a recording, best effort",
    "repro-export [NAME] [PATH] [--no-world]  zip a recording with the logs, crash report and status",
];

/// A keyframe every second: replay's state oracle.
const KEYFRAME_TICKS: u64 = 20;
/// Entities every ten seconds: bigger, so rarer.
const ENTITIES_TICKS: u64 = 200;
/// A recording stops itself at this many input events.
const MAX_INPUT_EVENTS: u64 = 1_000_000;

/// What a replay may run. Bundles travel between machines, so a recording is
/// not allowed to run world, network or account commands on someone else's
/// game: only the input, movement and camera lines a repro needs.
pub const REPLAY_COMMANDS: &[&str] = &[
    "attack",
    "camera",
    "click",
    "click-at",
    "click-button",
    "click-slot",
    "close",
    "drag-at",
    "drop",
    "goto",
    "hold",
    "interact",
    "jump",
    "key",
    "look",
    "look-at",
    "mouse",
    "mouse-move",
    "move",
    "open-inventory",
    "pad",
    "release",
    "respawn",
    "scroll",
    "scroll-at",
    "select",
    "stop",
    "tp",
    "turn",
    "use-item",
    "wait",
];

/// Who caused an input event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputOrigin {
    /// The window's own events: someone at this computer's keyboard, mouse or pad.
    User,
    /// The control socket: `horizon-ctl`, an MCP client, or a script.
    Agent,
    /// Neither: input the game made up itself (pad menus, UI tasks).
    Game,
}

impl InputOrigin {
    pub fn name(self) -> &'static str {
        match self {
            InputOrigin::User => "user",
            InputOrigin::Agent => "agent",
            InputOrigin::Game => "game",
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "user" => Some(InputOrigin::User),
            "agent" => Some(InputOrigin::Agent),
            "game" => Some(InputOrigin::Game),
            _ => None,
        }
    }
}

/// One input event, as `input-log` shows it and the recording writes it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceEvent {
    pub seq: u64,
    pub tick: u64,
    /// Milliseconds since the first event this run; the clock a replay keeps.
    pub ms: u64,
    pub origin: InputOrigin,
    #[serde(flatten)]
    pub kind: TraceKind,
}

/// What was pressed, clicked or typed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TraceKind {
    Key { key: String, action: String },
    Mouse { button: String, action: String },
    Wheel { x: f64, y: f64, lines: bool },
    Cursor { x: f64, y: f64 },
    Motion { x: f64, y: f64 },
    Pad { button: String, action: String },
    Command { line: String },
}

impl TraceKind {
    pub fn name(&self) -> &'static str {
        match self {
            TraceKind::Key { .. } => "key",
            TraceKind::Mouse { .. } => "mouse",
            TraceKind::Wheel { .. } => "wheel",
            TraceKind::Cursor { .. } => "cursor",
            TraceKind::Motion { .. } => "motion",
            TraceKind::Pad { .. } => "pad",
            TraceKind::Command { .. } => "command",
        }
    }
}

/// A recording, an export and a replay in flight: the game's repro state.
#[derive(Default)]
pub struct Repro {
    pub(crate) recording: Option<Recording>,
    pub(crate) replay: Option<Replay>,
    /// A replay waits for its world to load.
    pub(crate) pending_replay: Option<PendingReplay>,
    /// Zip files being written off the game thread.
    pub(crate) exports: Vec<Export>,
}

pub(crate) struct Recording {
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    pub(crate) start_tick: u64,
    pub(crate) started: Instant,
    /// Wall clock, for the crash report's freshness.
    pub(crate) started_at: SystemTime,
    /// `InputTrace`'s count when the recording started: the inputs in this run.
    pub(crate) input_base: u64,
    /// The player and world state when it started.
    pub(crate) start: Value,
    pub(crate) mode: &'static str,
    pub(crate) world: Option<String>,
    /// Joins `inputs.jsonl`'s writer once `InputTrace::stop_file` drops it.
    pub(crate) inputs: Option<thread::JoinHandle<()>>,
    pub(crate) events: Option<Sender<String>>,
    pub(crate) events_joined: Option<thread::JoinHandle<()>>,
    pub(crate) states: Option<Sender<String>>,
    pub(crate) states_joined: Option<thread::JoinHandle<()>>,
    pub(crate) inputs_written: u64,
    pub(crate) events_written: u64,
    pub(crate) states_written: u64,
}

pub(crate) struct Replay {
    pub(crate) name: String,
    /// The recording's first tick, which becomes the replay's first tick.
    pub(crate) base_tick: u64,
    pub(crate) start_tick: u64,
    /// The replay's last tick: the recording's span, not just its last input.
    pub(crate) end_at: u64,
    pub(crate) deadline: Instant,
    pub(crate) events: Vec<TraceEvent>,
    pub(crate) index: usize,
    pub(crate) sent: u64,
    pub(crate) skipped: u64,
    pub(crate) last_progress: u64,
    /// The `saves/` copy it opened, removed when it ends unless kept.
    pub(crate) world_folder: Option<String>,
    pub(crate) keep_world: bool,
}

pub struct PendingReplay {
    pub(crate) reply: Option<Sender<String>>,
    pub(crate) name: String,
    /// The `saves/` folder to open; empty for `--in-place`.
    pub(crate) folder: String,
    pub(crate) in_place: bool,
    pub(crate) opened: bool,
    pub(crate) keep_world: bool,
    /// When the replay was asked for, not when its world finally loaded.
    pub(crate) deadline: Instant,
    pub(crate) base_tick: u64,
    pub(crate) end_tick: u64,
    pub(crate) start: Option<Value>,
    pub(crate) events: Vec<TraceEvent>,
}

pub(crate) struct Export {
    pub(crate) rx: Receiver<Value>,
    pub(crate) reply: Option<Sender<String>>,
    pub(crate) key: bool,
}

#[derive(Deserialize)]
pub(crate) struct SessionMeta {
    #[serde(default)]
    pub(crate) start_tick: u64,
    #[serde(default)]
    pub(crate) mode: String,
    /// Where the recording stopped: a replay keeps running until the same point.
    #[serde(default)]
    pub(crate) end_tick: Option<u64>,
    /// The state the recording started from.
    #[serde(default)]
    pub(crate) start: Option<Value>,
}

/// Text scrubber callback constructed by the host (backed by `horizon_system::scrub::Scrubber`).
pub type TextScrubber = Box<dyn Fn(&str) -> String + Send>;

/// Host surface required by repro recording, export, and replay.
pub trait ReproHost {
    fn repro(&self) -> &Repro;
    fn repro_mut(&mut self) -> &mut Repro;
    fn ticks(&self) -> u64;
    fn input_trace_events(&self) -> u64;
    fn input_trace_start_file(&mut self, tx: Sender<String>);
    fn input_trace_stop_file(&mut self) -> u64;
    fn input_trace_set_suppress(&mut self, suppress: bool);
    fn is_playing_world(&self) -> bool;
    fn is_on_title(&self) -> bool;
    fn has_pending_save(&self) -> bool;
    fn has_pending_entry(&self) -> bool;
    fn is_world_loaded(&self) -> bool;
    fn recording_mode(&self) -> Result<&'static str>;
    fn local_world_root(&self) -> Option<PathBuf>;
    fn snapshot_world_to(&mut self, root: &Path, dst: &Path) -> Result<()>;
    fn state_value(&self) -> Value;
    fn entities_value(&self, radius: f64) -> Value;
    fn control_status(&self) -> Value;
    fn system_message(&mut self, text: Text);
    fn note_agent_event(&mut self, tick: u64, event: Value);
    fn close_world(&mut self) -> Result<()>;
    fn open_replay_world(&mut self, folder: &str) -> Result<()>;
    fn restore_player_start(
        &mut self,
        position: Option<Vec3>,
        velocity: Option<Vec3>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    );
    fn release_replay_inputs(&mut self);
    fn build_scrubber(&self, terms: Vec<String>) -> TextScrubber;
}

impl Repro {
    /// A replay is running or waiting for its world.
    pub fn replaying(&self) -> bool {
        self.replay.is_some() || self.pending_replay.is_some()
    }

    /// An agent event while recording joins `events.jsonl`.
    pub fn note_event(&mut self, tick: u64, event: &Value) {
        let Some(rec) = self.recording.as_mut() else {
            return;
        };
        let mut event = event.clone();
        event["tick"] = tick.into();
        if let Some(events) = &rec.events
            && events.send(event.to_string()).is_ok()
        {
            rec.events_written += 1;
        }
    }

    /// A `state.jsonl` keyframe: the state at this tick.
    pub(crate) fn record_state(&mut self, tick: u64, state: Value) {
        self.record_keyframe(
            tick,
            json!({ "kind": "state", "state": keyframe_state(state) }),
        );
    }

    /// A `state.jsonl` keyframe of the nearby entities, rarer than the state.
    pub(crate) fn record_entities(&mut self, tick: u64, entities: Value) {
        self.record_keyframe(tick, json!({ "kind": "entities", "entities": entities }));
    }

    fn record_keyframe(&mut self, tick: u64, mut value: Value) {
        let Some(rec) = self.recording.as_mut() else {
            return;
        };
        value["tick"] = tick.into();
        if let Some(states) = &rec.states
            && states.send(value.to_string()).is_ok()
        {
            rec.states_written += 1;
        }
    }

    /// Whether a recording is running (the AI Agent page's button label).
    pub fn recording_active(&self) -> bool {
        self.recording.is_some()
    }

    /// The AI Agent page's line while a recording or replay runs.
    pub fn agent_line(&self, inputs: u64) -> Option<String> {
        if let Some(rec) = &self.recording {
            Some(format!(
                "Recording {}: {} s, {} input events.",
                rec.name,
                rec.started.elapsed().as_secs(),
                inputs.saturating_sub(rec.input_base)
            ))
        } else {
            let replay = self.replay.as_ref()?;
            Some(format!(
                "Replaying {}: {} of {} events.",
                replay.name,
                replay.sent,
                replay.events.len()
            ))
        }
    }

    /// The recording and replay parts of `state`'s and `status`'s `input`.
    pub fn fill_summary(&self, out: &mut Value, inputs: u64) {
        let summary = self.summary(inputs);
        out["recording"] = summary["recording"].clone();
        out["replay"] = summary["replay"].clone();
    }

    fn summary(&self, inputs: u64) -> Value {
        json!({
            "recording": self.recording.as_ref().map(|r| json!({
                "name": r.name,
                "dir": r.dir.display().to_string(),
                "seconds": r.started.elapsed().as_secs_f64(),
                "inputs": inputs.saturating_sub(r.input_base),
                "events": r.events_written,
                "state": r.states_written,
                "mode": r.mode,
                "world": r.world,
            })),
            "replay": self.replay.as_ref().map(|r| json!({
                "name": r.name,
                "sent": r.sent,
                "skipped": r.skipped,
                "total": r.events.len(),
            })),
        })
    }
}

pub(crate) fn repro_say<H: ReproHost + ?Sized>(h: &mut H, key: &str, args: &[Text]) {
    h.system_message(Text::translate(key, args));
}

/// `record-*` and `repro-export`; None for other commands, Some(None) when deferred.
pub fn repro_command<H: ReproHost + ?Sized>(
    h: &mut H,
    words: &[&str],
    _line: &str,
    reply: &Sender<String>,
) -> Result<Option<Option<Value>>> {
    match words[0] {
        "record-start" => record_start_command(h, &words[1..], Some(reply.clone())),
        "record-stop" => record_stop_command(h, &words[1..], Some(reply.clone())),
        "record-status" => Ok(Some(Some(record_status(h, h.input_trace_events())))),
        "record-list" => Ok(Some(Some(record_list()))),
        "record-replay" => replay_command(h, &words[1..], Some(reply.clone())),
        "repro-export" => export_command(h, &words[1..], Some(reply.clone())),
        _ => Ok(None),
    }
}

/// Once per loop turn: a waiting replay, the inputs due, and finished exports.
pub fn poll_repro<H: ReproHost + ?Sized>(
    h: &mut H,
    dispatch_event: &mut impl FnMut(&mut H, TraceEvent) -> bool,
) {
    poll_pending_replay(h);
    advance_replay(h, dispatch_event);
    poll_exports(h);
}

/// Once per tick: the state keyframes. Stops a recording that outgrew its caps.
pub fn repro_tick<H: ReproHost + ?Sized>(h: &mut H) {
    let inputs = h.input_trace_events();
    let Some((start_tick, started, start_inputs)) = h
        .repro()
        .recording
        .as_ref()
        .map(|rec| (rec.start_tick, rec.started, rec.input_base))
    else {
        return;
    };
    let ticking = h.is_playing_world();
    let ticks = h.ticks();
    let elapsed = ticks.saturating_sub(start_tick);
    if ticking && elapsed.is_multiple_of(KEYFRAME_TICKS) {
        let state = h.state_value();
        h.repro_mut().record_state(ticks, state);
    }
    if ticking && elapsed.is_multiple_of(ENTITIES_TICKS) {
        let entities = h.entities_value(48.0);
        h.repro_mut().record_entities(ticks, entities);
    }
    let too_many = inputs.saturating_sub(start_inputs) >= MAX_INPUT_EVENTS;
    let too_long = started.elapsed().as_secs() >= MAX_RECORDING_SECS;
    if too_many || too_long {
        log::warn!("Horizon: the recording reached its limit; stopping it");
        if let Err(e) = stop_recording(h, false, None) {
            log::warn!("Horizon: stopping the recording: {e}");
        }
    }
}

/// A native exit: finish the recording and write its bundle.
pub fn repro_on_exit<H: ReproHost + ?Sized>(h: &mut H) {
    if h.repro().recording.is_none() {
        return;
    }
    if let Err(e) = stop_recording(h, true, None) {
        log::warn!("Horizon: the recording on exit: {e}");
    }
    drain_exports(h, Duration::from_secs(10));
}

/// The world is closing (quit to title, another world).
pub fn repro_world_closed<H: ReproHost + ?Sized>(h: &mut H) {
    if h.repro().recording.is_some()
        && let Err(e) = stop_recording(h, false, None)
    {
        log::warn!("Horizon: stopping the recording at the world close: {e}");
    }
    if stop_replay(h) {
        log::info!("Horizon: replay stopped: the world closed");
    }
}

/// F3+R: start a recording, or stop the running one and write its bundle.
pub fn toggle_recording_key<H: ReproHost + ?Sized>(h: &mut H) {
    if h.repro().replay.is_some() || h.repro().pending_replay.is_some() {
        return;
    }
    if h.repro().recording.is_some() {
        if let Err(e) = stop_recording(h, true, None) {
            repro_say(
                h,
                "horizon.repro.error",
                &[Text::literal(format!("stopping the recording: {e}"))],
            );
        }
    } else if let Err(e) = start_recording(h, None, false, true) {
        repro_say(h, "horizon.repro.error", &[Text::literal(format!("{e}"))]);
    }
}

/// F3+E: write a bundle now, from the running or the newest recording.
pub fn export_repro_key<H: ReproHost + ?Sized>(h: &mut H) {
    if h.repro().recording.is_some() {
        if let Err(e) = stop_recording(h, true, None) {
            repro_say(
                h,
                "horizon.repro.error",
                &[Text::literal(format!("exporting the recording: {e}"))],
            );
        }
        return;
    }
    match newest_recording() {
        Some(dir) => {
            if let Err(e) = spawn_export(h, dir, None, false, None, true) {
                repro_say(
                    h,
                    "horizon.repro.error",
                    &[Text::literal(format!("exporting the recording: {e}"))],
                );
            }
        }
        None => repro_say(h, "horizon.repro.no_recording", &[]),
    }
}

fn record_start_command<H: ReproHost + ?Sized>(
    h: &mut H,
    args: &[&str],
    reply: Option<Sender<String>>,
) -> Result<Option<Option<Value>>> {
    let mut name = None;
    let mut no_world = false;
    for arg in args {
        match *arg {
            "--no-world" => no_world = true,
            other if other.starts_with("--") => {
                return Err(format!("record-start: unknown flag {other}").into());
            }
            other => name = Some(other.to_owned()),
        }
    }
    let key = reply.is_none();
    let value = start_recording(h, name, no_world, key)?;
    Ok(Some(Some(value)))
}

/// Start a recording. The world copy is made here, with the world frozen.
pub fn start_recording<H: ReproHost + ?Sized>(
    h: &mut H,
    name: Option<String>,
    no_world: bool,
    key: bool,
) -> Result<Value> {
    if h.repro().recording.is_some() {
        return Err("a recording is already running; record-stop first".into());
    }
    if h.repro().replay.is_some() || h.repro().pending_replay.is_some() {
        return Err("a replay is running; record-replay --stop first".into());
    }
    if h.has_pending_save() {
        return Err("a world save is in progress".into());
    }
    let mode = h.recording_mode()?;
    let name = slug(&name.unwrap_or_else(|| "session".into()));
    let dir = recordings_dir().join(format!("{}-{name}", stamp()));
    fs::create_dir_all(&dir)?;
    let world_root = if mode == "local" {
        h.local_world_root()
    } else {
        None
    };
    let world = world_root
        .as_ref()
        .and_then(|root| root.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let include_world = mode == "local" && !no_world;
    if include_world
        && !world_root
            .as_ref()
            .is_some_and(|root| horizon_client::save::level_dat_path(root).is_file())
    {
        return Err(format!(
            "the world's save folder {} is not on disk yet",
            world_root
                .as_ref()
                .map_or_else(|| "(unknown)".into(), |root| root.display().to_string())
        )
        .into());
    }
    let start_step = h.ticks();
    let start_state = keyframe_state(h.state_value());

    if include_world {
        let root = world_root.as_ref().expect("a local world's save folder");
        h.snapshot_world_to(root, &dir.join("world"))?;
    }

    let (inputs, inputs_joined) = spawn_lines(&dir.join("inputs.jsonl"))?;
    let (events, events_joined) = spawn_lines(&dir.join("events.jsonl"))?;
    let (states, states_joined) = spawn_lines(&dir.join("state.jsonl"))?;
    h.input_trace_start_file(inputs);
    fs::write(dir.join("README.txt"), readme())?;
    let rec = Recording {
        name: name.clone(),
        dir: dir.clone(),
        start_tick: start_step,
        started: Instant::now(),
        started_at: SystemTime::now(),
        input_base: h.input_trace_events(),
        start: start_state,
        mode,
        world: world.clone(),
        inputs: Some(inputs_joined),
        events: Some(events),
        events_joined: Some(events_joined),
        states: Some(states),
        states_joined: Some(states_joined),
        inputs_written: 0,
        events_written: 0,
        states_written: 0,
    };
    fs::write(
        dir.join("session.json"),
        serde_json::to_vec_pretty(&recording_meta(&rec, None, start_step))?,
    )?;
    h.repro_mut().recording = Some(rec);
    prune_dir(&recordings_dir(), Some(&dir), KEPT_RECORDINGS);
    if key {
        repro_say(h, "horizon.repro.started", &[]);
    }
    Ok(json!({
        "ok": true,
        "recording": name,
        "dir": dir.display().to_string(),
        "tick": start_step,
        "world": world,
        "mode": mode,
    }))
}

fn record_stop_command<H: ReproHost + ?Sized>(
    h: &mut H,
    args: &[&str],
    reply: Option<Sender<String>>,
) -> Result<Option<Option<Value>>> {
    let mut export = false;
    for arg in args {
        match *arg {
            "--export" => export = true,
            other => return Err(format!("record-stop: unknown argument {other}").into()),
        }
    }
    match stop_recording(h, export, reply)? {
        Some(value) => Ok(Some(Some(value))),
        None => Ok(Some(None)),
    }
}

/// Stop the recording. With `export`, its bundle is written off the game thread.
pub fn stop_recording<H: ReproHost + ?Sized>(
    h: &mut H,
    export: bool,
    reply: Option<Sender<String>>,
) -> Result<Option<Value>> {
    let Some(mut rec) = h.repro_mut().recording.take() else {
        return Err("no recording is running".into());
    };
    if !h.is_on_title() {
        let state = keyframe_state(h.state_value());
        let entities = h.entities_value(48.0);
        let tick = h.ticks();
        if let Some(states) = &rec.states {
            if states
                .send(json!({ "tick": tick, "kind": "state", "state": state }).to_string())
                .is_ok()
            {
                rec.states_written += 1;
            }
            if states
                .send(json!({ "tick": tick, "kind": "entities", "entities": entities }).to_string())
                .is_ok()
            {
                rec.states_written += 1;
            }
        }
    }
    rec.inputs_written = h.input_trace_stop_file();
    drop(rec.events.take());
    drop(rec.states.take());
    if let Some(handle) = rec.inputs.take() {
        let _ = handle.join();
    }
    if let Some(handle) = rec.events_joined.take() {
        let _ = handle.join();
    }
    if let Some(handle) = rec.states_joined.take() {
        let _ = handle.join();
    }
    let meta = recording_meta(&rec, Some(&Instant::now()), h.ticks());
    let _ = fs::write(
        rec.dir.join("session.json"),
        serde_json::to_vec_pretty(&meta).unwrap_or_default(),
    );
    let summary = json!({
        "ok": true,
        "recording": rec.name,
        "dir": rec.dir.display().to_string(),
        "seconds": rec.started.elapsed().as_secs_f64(),
        "inputs": rec.inputs_written,
        "events": rec.events_written,
        "state": rec.states_written,
        "mode": rec.mode,
        "world": rec.world,
    });
    if export {
        let key = reply.is_none();
        spawn_export(h, rec.dir.clone(), None, false, reply, key)?;
        Ok(None)
    } else {
        if reply.is_none() {
            repro_say(
                h,
                "horizon.repro.stopped",
                &[Text::literal(rec.name.clone())],
            );
        }
        Ok(Some(summary))
    }
}

pub fn record_status<H: ReproHost + ?Sized>(h: &H, inputs: u64) -> Value {
    let ticks = h.ticks();
    json!({
        "recording": h.repro().recording.as_ref().map(|r| json!({
            "name": r.name,
            "dir": r.dir.display().to_string(),
            "seconds": r.started.elapsed().as_secs_f64(),
            "start_tick": r.start_tick,
            "ticks": ticks.saturating_sub(r.start_tick),
            "inputs": inputs.saturating_sub(r.input_base),
            "events": r.events_written,
            "state": r.states_written,
            "mode": r.mode,
            "world": r.world,
        })),
        "replay": h.repro().replay.as_ref().map(|r| json!({
            "name": r.name,
            "sent": r.sent,
            "skipped": r.skipped,
            "total": r.events.len(),
        })),
    })
}

pub fn record_list() -> Value {
    let mut recordings = Vec::new();
    if let Ok(entries) = fs::read_dir(recordings_dir()) {
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let dir = entry.path();
            let Ok(bytes) = fs::read(dir.join("session.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            recordings.push(json!({
                "name": meta.get("name").cloned().unwrap_or(Value::Null),
                "dir": dir.display().to_string(),
                "mode": meta.get("mode").cloned().unwrap_or(Value::Null),
                "world": meta.get("world").cloned().unwrap_or(Value::Null),
                "created": meta.get("created").cloned().unwrap_or(Value::Null),
                "inputs": meta.get("inputs").cloned().unwrap_or(Value::Null),
                "has_world": dir.join("world").is_dir(),
            }));
        }
    }
    recordings.sort_by(|a, b| b["created"].as_str().cmp(&a["created"].as_str()));
    let mut bundles = Vec::new();
    if let Ok(entries) = fs::read_dir(bundles_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "zip") {
                bundles.push(json!({
                    "name": path.file_stem().map(|n| n.to_string_lossy().into_owned()),
                    "path": path.display().to_string(),
                }));
            }
        }
    }
    json!({ "recordings": recordings, "bundles": bundles })
}

fn export_command<H: ReproHost + ?Sized>(
    h: &mut H,
    args: &[&str],
    reply: Option<Sender<String>>,
) -> Result<Option<Option<Value>>> {
    let mut name = None;
    let mut path = None;
    let mut no_world = false;
    for arg in args {
        match *arg {
            "--no-world" => no_world = true,
            other if other.starts_with("--") => {
                return Err(format!("repro-export: unknown flag {other}").into());
            }
            other if path.is_none() && (other.contains('/') || other.ends_with(".zip")) => {
                path = Some(PathBuf::from(other));
            }
            other if name.is_none() => name = Some(other.to_owned()),
            other => return Err(format!("repro-export: unexpected {other}").into()),
        }
    }
    if h.repro().recording.is_some() {
        match stop_recording(h, false, None)? {
            Some(_) => {}
            None => return Err("the recording could not be stopped".into()),
        }
    }
    let dir = match name {
        Some(name) => resolve_recording(&name)?,
        None => newest_recording().ok_or("no recording to export yet")?,
    };
    let key = reply.is_none();
    spawn_export(h, dir, path, no_world, reply, key)?;
    Ok(Some(None))
}

pub fn spawn_export<H: ReproHost + ?Sized>(
    h: &mut H,
    dir: PathBuf,
    dest: Option<PathBuf>,
    no_world: bool,
    reply: Option<Sender<String>>,
    key: bool,
) -> Result<()> {
    let status = h.control_status();
    let home = home();
    let dest = dest.unwrap_or_else(|| {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repro".into());
        bundles_dir().join(format!("{name}.zip"))
    });
    let started_at = h.repro().recording.as_ref().map_or_else(
        || {
            recording_started_at(&dir)
                .unwrap_or_else(|| SystemTime::now() - Duration::from_secs(MAX_RECORDING_SECS))
        },
        |rec| rec.started_at,
    );
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let scrub = h.build_scrubber(bundle_scrub_terms(&dir, &status));
    let (tx, rx) = mpsc::channel();
    let dir_for_thread = dir.clone();
    thread::spawn(move || {
        let value = match write_bundle(
            &dir_for_thread,
            &dest,
            &status,
            &home,
            no_world,
            started_at,
            &*scrub,
        ) {
            Ok(bytes) => json!({
                "ok": true,
                "path": dest.display().to_string(),
                "bytes": bytes,
            }),
            Err(e) => json!({ "error": format!("repro export failed: {e}") }),
        };
        let _ = tx.send(value);
    });
    h.repro_mut().exports.push(Export { rx, reply, key });
    Ok(())
}

pub fn poll_exports<H: ReproHost + ?Sized>(h: &mut H) {
    let mut done = Vec::new();
    for (i, export) in h.repro().exports.iter().enumerate() {
        match export.rx.try_recv() {
            Ok(value) => done.push((i, value)),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => done.push((
                i,
                json!({ "error": "the export thread stopped without a result" }),
            )),
        }
    }
    for (i, value) in done.into_iter().rev() {
        let export = h.repro_mut().exports.remove(i);
        if let Some(path) = value.get("path").and_then(Value::as_str) {
            prune_dir(&bundles_dir(), Some(Path::new(path)), KEPT_RECORDINGS);
        }
        if let Some(reply) = export.reply {
            let _ = reply.send(value.to_string());
        } else if export.key || value.get("error").is_some() {
            if let Some(error) = value.get("error").and_then(Value::as_str) {
                repro_say(h, "horizon.repro.error", &[Text::literal(error.to_owned())]);
            } else {
                let path = value
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                repro_say(h, "horizon.repro.bundle", &[Text::literal(path.to_owned())]);
            }
        }
    }
}

pub fn drain_exports<H: ReproHost + ?Sized>(h: &mut H, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !h.repro().exports.is_empty() && Instant::now() < deadline {
        poll_exports(h);
        if !h.repro().exports.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    poll_exports(h);
}

#[cfg(test)]
#[path = "repro/tests.rs"]
mod tests;
