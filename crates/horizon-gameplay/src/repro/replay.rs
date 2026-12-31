//! Repro replay scheduling: world copy setup, pending-load polling, timed
//! trace dispatch, timeout/completion cleanup.

use super::bundle::{
    copy_tree, read_events, replay_timeout, resolve_recording, saves_dir, slug, stamp,
};
use super::{PendingReplay, Replay, ReproHost, SessionMeta, TraceEvent, repro_say};
use horizon_client::{Result, text::Text};
use horizon_core::geometry::Vec3;
use serde_json::{Value, json};
use std::{
    fs,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

/// How long a replay may take by default.
const REPLAY_TIMEOUT_SECS: u64 = 300;

pub fn replay_command<H: ReproHost + ?Sized>(
    h: &mut H,
    args: &[&str],
    reply: Option<Sender<String>>,
) -> Result<Option<Option<Value>>> {
    let mut name = None;
    let mut stop = false;
    let mut in_place = false;
    let mut keep_world = false;
    let mut timeout = REPLAY_TIMEOUT_SECS;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--stop" => stop = true,
            "--in-place" => in_place = true,
            "--keep-world" => keep_world = true,
            "--timeout" => {
                timeout = replay_timeout(args.get(i + 1).copied())?;
                i += 1;
            }
            other if other.starts_with("--") => {
                return Err(format!("record-replay: unknown flag {other}").into());
            }
            other => name = Some(other.to_owned()),
        }
        i += 1;
    }
    if stop {
        let stopped = stop_replay(h);
        if stopped {
            let ticks = h.ticks();
            h.note_agent_event(ticks, json!({ "event": "replay", "state": "stopped" }));
        }
        return Ok(Some(Some(json!({ "ok": true, "stopped": stopped }))));
    }
    let name = name.ok_or("record-replay NAME: a recording from record-list")?;
    if h.repro().recording.is_some() {
        return Err("a recording is running; record-stop first".into());
    }
    if h.repro().replay.is_some() || h.repro().pending_replay.is_some() {
        return Err("a replay is already running; record-replay --stop first".into());
    }
    let dir = resolve_recording(&name)?;
    let bytes = fs::read(dir.join("session.json"))?;
    let meta: SessionMeta = serde_json::from_slice(&bytes)?;
    if meta.mode == "remote" && !in_place {
        return Err(
            "this recording is a server session: replay it with --in-place in the same world"
                .into(),
        );
    }
    let events = read_events(&dir.join("inputs.jsonl"))?;
    let base_tick = meta.start_tick;
    let end_tick = meta
        .end_tick
        .unwrap_or_else(|| events.last().map_or(base_tick, |event| event.tick))
        .max(base_tick);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    if in_place {
        if h.is_on_title() {
            return Err("--in-place needs an open world to feed the input into".into());
        }
        let pending = PendingReplay {
            reply,
            name,
            folder: String::new(),
            in_place: true,
            opened: true,
            keep_world: true,
            deadline,
            base_tick,
            end_tick,
            start: meta.start,
            events,
        };
        begin_replay(h, pending);
        return Ok(Some(None));
    }
    let world = dir.join("world");
    if !world.is_dir() {
        return Err(
            "this recording has no world copy (it was made with --no-world or on a server)".into(),
        );
    }
    let folder = format!("{}-replay-{}", slug(&name), stamp());
    copy_tree(&world, &saves_dir().join(&folder))?;
    if !h.is_on_title() {
        h.close_world()?;
    }
    h.repro_mut().pending_replay = Some(PendingReplay {
        reply,
        name,
        folder,
        in_place: false,
        opened: false,
        keep_world,
        deadline,
        base_tick,
        end_tick,
        start: meta.start,
        events,
    });
    Ok(Some(None))
}

pub fn poll_pending_replay<H: ReproHost + ?Sized>(h: &mut H) {
    let Some((in_place, opened, folder, deadline)) = h
        .repro()
        .pending_replay
        .as_ref()
        .map(|p| (p.in_place, p.opened, p.folder.clone(), p.deadline))
    else {
        return;
    };
    if Instant::now() >= deadline {
        let pending = h.repro_mut().pending_replay.take().unwrap();
        discard_replay_world(&pending);
        reply_error(h, pending.reply, "the replay's world did not load in time");
        return;
    }
    if !in_place {
        if !opened {
            if h.has_pending_save() || !h.is_on_title() {
                return;
            }
            if let Err(e) = h.open_replay_world(&folder) {
                let pending = h.repro_mut().pending_replay.take().unwrap();
                discard_replay_world(&pending);
                reply_error(
                    h,
                    pending.reply,
                    &format!("could not open the recording's world: {e}"),
                );
                return;
            }
            if let Some(pending) = h.repro_mut().pending_replay.as_mut() {
                pending.opened = true;
            }
        }
        if !h.is_world_loaded() || h.has_pending_entry() {
            return;
        }
    }
    let pending = h.repro_mut().pending_replay.take().unwrap();
    begin_replay(h, pending);
}

pub fn begin_replay<H: ReproHost + ?Sized>(h: &mut H, pending: PendingReplay) {
    let total = pending.events.len();
    let name = pending.name.clone();
    if let Some(start) = &pending.start {
        let position = start
            .pointer("/player/position")
            .and_then(Value::as_array)
            .and_then(|pos| {
                Some(Vec3::new(
                    pos.first()?.as_f64()?,
                    pos.get(1)?.as_f64()?,
                    pos.get(2)?.as_f64()?,
                ))
            });
        let velocity = start
            .pointer("/player/velocity")
            .and_then(Value::as_array)
            .and_then(|vel| {
                Some(Vec3::new(
                    vel.first()?.as_f64()?,
                    vel.get(1)?.as_f64()?,
                    vel.get(2)?.as_f64()?,
                ))
            });
        let yaw = start
            .pointer("/player/yaw")
            .and_then(Value::as_f64)
            .map(|v| v as f32);
        let pitch = start
            .pointer("/player/pitch")
            .and_then(Value::as_f64)
            .map(|v| v as f32);
        h.restore_player_start(position, velocity, yaw, pitch);
    }
    let ticks = h.ticks();
    let start_tick = ticks.saturating_add(3);
    let end_at = start_tick.saturating_add(pending.end_tick.saturating_sub(pending.base_tick));
    h.input_trace_set_suppress(true);
    h.repro_mut().replay = Some(Replay {
        name: name.clone(),
        base_tick: pending.base_tick,
        start_tick,
        end_at,
        deadline: pending.deadline,
        events: pending.events,
        index: 0,
        sent: 0,
        skipped: 0,
        last_progress: 0,
        world_folder: (!pending.in_place).then_some(pending.folder),
        keep_world: pending.keep_world,
    });
    h.note_agent_event(
        ticks,
        json!({ "event": "replay", "state": "started", "name": name }),
    );
    let value = json!({
        "ok": true,
        "replay": name,
        "tick": ticks,
        "events": total,
    });
    match pending.reply {
        Some(reply) => {
            let _ = reply.send(value.to_string());
        }
        None => {
            repro_say(h, "horizon.repro.replay_started", &[Text::literal(name)]);
        }
    }
}

pub fn advance_replay<H: ReproHost + ?Sized>(
    h: &mut H,
    dispatch_event: &mut impl FnMut(&mut H, TraceEvent) -> bool,
) {
    let mut due = Vec::new();
    let mut timed_out = false;
    let ticks = h.ticks();
    {
        let Some(replay) = h.repro_mut().replay.as_mut() else {
            return;
        };
        if Instant::now() >= replay.deadline {
            timed_out = true;
        } else {
            while replay.index < replay.events.len() {
                let event = &replay.events[replay.index];
                let at = replay
                    .start_tick
                    .saturating_add(event.tick.saturating_sub(replay.base_tick));
                if at > ticks {
                    break;
                }
                due.push(event.clone());
                replay.index += 1;
            }
        }
    }
    for event in due {
        let outcome = dispatch_event(h, event);
        if let Some(replay) = h.repro_mut().replay.as_mut() {
            if outcome {
                replay.sent += 1;
            } else {
                replay.skipped += 1;
            }
        }
    }
    let mut finished = timed_out;
    let progress = h.repro().replay.as_ref().and_then(|replay| {
        if replay.index >= replay.events.len() && ticks >= replay.end_at {
            finished = true;
        }
        (!finished && replay.sent.saturating_sub(replay.last_progress) >= 400).then(|| {
            (
                replay.sent,
                json!({
                    "event": "replay",
                    "state": "progress",
                    "name": replay.name,
                    "sent": replay.sent,
                    "total": replay.events.len(),
                }),
            )
        })
    });
    if let Some((sent, value)) = progress {
        h.repro_mut().note_event(ticks, &value);
        h.note_agent_event(ticks, value);
        if let Some(replay) = h.repro_mut().replay.as_mut() {
            replay.last_progress = sent;
        }
    }
    if finished {
        finish_replay(h, timed_out);
    }
}

pub fn finish_replay<H: ReproHost + ?Sized>(h: &mut H, timed_out: bool) {
    let Some(replay) = h.repro_mut().replay.take() else {
        return;
    };
    h.input_trace_set_suppress(false);
    h.release_replay_inputs();
    if !replay.keep_world
        && let Some(folder) = &replay.world_folder
    {
        let _ = fs::remove_dir_all(saves_dir().join(folder));
    }
    let value = json!({
        "event": "replay",
        "state": if timed_out { "timeout" } else { "done" },
        "name": replay.name,
        "sent": replay.sent,
        "skipped": replay.skipped,
        "total": replay.events.len(),
    });
    let ticks = h.ticks();
    h.note_agent_event(ticks, value);
    log::info!(
        "Horizon: replay {}: {} of {} events{}",
        replay.name,
        replay.sent,
        replay.events.len(),
        if timed_out { " (timed out)" } else { "" }
    );
}

/// Stop a running or waiting replay; whether there was one.
pub fn stop_replay<H: ReproHost + ?Sized>(h: &mut H) -> bool {
    let mut stopped = false;
    if let Some(pending) = h.repro_mut().pending_replay.take() {
        discard_replay_world(&pending);
        reply_error(h, pending.reply, "the replay was stopped before it started");
        h.input_trace_set_suppress(false);
        h.release_replay_inputs();
        stopped = true;
    }
    if h.repro().replay.is_some() {
        finish_replay(h, false);
        stopped = true;
    }
    stopped
}

pub fn discard_replay_world(pending: &PendingReplay) {
    if !pending.in_place && !pending.keep_world {
        let _ = fs::remove_dir_all(saves_dir().join(&pending.folder));
    }
}

pub fn reply_error<H: ReproHost + ?Sized>(h: &mut H, reply: Option<Sender<String>>, error: &str) {
    match reply {
        Some(reply) => {
            let _ = reply.send(json!({ "error": error }).to_string());
        }
        None => repro_say(h, "horizon.repro.error", &[Text::literal(error.to_owned())]),
    }
}
