//! Local-only graphics trial workloads driven through the game's control queue.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use horizon_bench::{Frames, Report};
use serde::{Deserialize, Serialize};

use super::{
    Control, SCENES, SEED, Setup, WORLD, fly, fps_metrics, frames_of, hold_scene, load_scene,
    mark_world, near, poll, timing_metrics, view_chunks, wait_loaded, wait_loaded_with,
};

/// `autotune-world-N`: generate the trials' world out to render distance N.
pub const WORLD_SCENARIO: &str = "autotune-world-";
/// Written into the worker's game directory as the world generates: the fraction done, 0 to 1.
pub const WORLD_PROGRESS_FILE: &str = "world-progress.txt";
/// Written when the world is saved: a [`WorldGeneration`].
pub const WORLD_GENERATION_FILE: &str = "world-generation.json";
const WEATHER_PROBE: &str = "benchmark-fixture weather";
const READY: Duration = Duration::from_secs(15);
/// Frames drawn and thrown away in each scene before it is measured: pipelines, caches and
/// the first load of the scene's assets.
const WARMUP_SECONDS: u32 = 1;

/// What generating the world cost, so a supervisor can project how long a larger one takes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldGeneration {
    pub radius: u32,
    /// Chunks this run generated, not ones it loaded from an earlier save.
    pub chunks: u64,
    pub seconds: f64,
}

/// Opens (or continues) the trials' world and loads it out to `radius` around where the
/// trials fly, so the game saves it on quit. The caller reads [`WORLD_GENERATION_FILE`].
pub(super) fn build_world(
    control: &Control,
    setup: &Setup,
    radius: u32,
) -> Result<PathBuf, String> {
    let generated = |control: &Control| control.status()["generated_chunks"].as_u64().unwrap_or(0);
    let before = generated(control);
    super::check_world_owned(&setup.game_dir)?;
    control.call(&format!("open {WORLD} {SEED} creative"))?;
    mark_world(&setup.game_dir)?;
    let begun = Instant::now();
    // The player spawns once the world opens; teleporting before that has no one to move.
    poll(control, super::LOAD_LIMIT, |status| {
        !status["player"]["position"].is_null() && status["screen"] != "title"
    })?;
    // The game loads out to its own render distance: a world "of radius N" is only built when that is N.
    let active = control.status()["render_distance"].as_u64();
    if active != Some(u64::from(radius)) {
        return Err(format!(
            "the world was requested at radius {radius}, but the game's render distance is {}",
            active.map_or_else(|| "unknown".to_owned(), |d| d.to_string())
        ));
    }
    let need = view_chunks(u64::from(radius)).max(1) as f64;
    let (_, start, end, pitch) = SCENES[1];
    let progress = setup.game_dir.join(WORLD_PROGRESS_FILE);
    let mut last = Instant::now() - Duration::from_secs(1);
    for (index, spot) in [start, end].into_iter().enumerate() {
        hold_scene(control, spot, spot, pitch)?;
        wait_loaded_with(control, near(spot), &mut |status| {
            if last.elapsed() >= Duration::from_millis(250) {
                let have = status["chunks"].as_u64().unwrap_or(0) as f64;
                let done = (index as f64 + (have / need).min(1.0)) / 2.0;
                let _ = fs::write(&progress, format!("{done:.3}"));
                last = Instant::now();
            }
        })?;
    }
    let result = WorldGeneration {
        radius,
        chunks: generated(control).saturating_sub(before),
        seconds: begun.elapsed().as_secs_f64(),
    };
    let path = setup.game_dir.join(WORLD_GENERATION_FILE);
    fs::write(
        &path,
        serde_json::to_vec(&result).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}

pub(super) const fn repeats(thorough: bool) -> u32 {
    if thorough { 2 } else { 1 }
}

/// Three scenes, each warmed up once and then sampled per repeat in turn, so a slow drift in the
/// machine lands on every scene alike: a flight over dense terrain, a crowd of mobs, and rain
/// with a burst of smoke particles. World loading is not part of what is sampled.
pub(super) fn measure(
    control: &Control,
    thorough: bool,
    report: &mut Report,
    steady: &mut Vec<(Instant, Instant)>,
) -> Result<(), String> {
    control.call("time 6000")?;
    weather(control, false)?;
    let seconds = if thorough { 4 } else { 2 };
    let count = repeats(thorough);
    let (_, start, end, pitch) = SCENES[1]; // The existing benchmark's seed-1234 forest.
    let [terrain, entities, particles] = ["dense-terrain", "entities", "particles-weather"];
    let mut discard = Vec::new();

    load_scene(control, terrain, start, end, pitch, report)?;
    fly(
        control,
        terrain,
        start,
        end,
        f64::from(WARMUP_SECONDS),
        pitch,
        &mut discard,
    )?;

    // Mobs stand above the same forest columns, at a height that keeps the terrain flight
    // and the particle scene from seeing each other's fixtures.
    pose(control, 222.0, 24.0)?;
    for row in 0..6 {
        for col in 0..12 {
            let kind = ["pig", "cow", "sheep"][(row + col) % 3];
            let x = -1108.25 + col as f64 * 1.5;
            let z = -371.5 + row as f64 * 2.0;
            control.call(&format!("command summon minecraft:{kind} {x} 215.5 {z} {{NoAI:1b,NoGravity:1b,PersistenceRequired:1b}}"))?;
        }
    }
    wait_for(entities, || {
        let list = control.call("entities 32")?;
        Ok(list["entities"].as_array().is_some_and(|list| {
            list.iter()
                .filter(|entity| {
                    entity["pos"][1] == 215.5
                        && matches!(
                            entity["type"].as_str(),
                            Some("minecraft:pig" | "minecraft:cow" | "minecraft:sheep")
                        )
                })
                .count()
                == 72
        }))
    })?;
    stationary(control, entities, WARMUP_SECONDS, 0, &mut discard)?;

    let (mut terrain_frames, mut entity_frames, mut particle_frames) =
        (Vec::new(), Vec::new(), Vec::new());
    for repeat in 0..count {
        if repeat > 0 {
            hold_scene(control, start, end, pitch)?;
            wait_loaded(control, near(start))?;
        }
        let mut sample = fly(
            control,
            terrain,
            start,
            end,
            f64::from(seconds),
            pitch,
            steady,
        )?;
        sample.repeat = repeat;
        terrain_frames.push(sample);

        pose(control, 222.0, 24.0)?;
        entity_frames.push(stationary(control, entities, seconds, repeat, steady)?);

        pose(control, 120.0, 24.0)?;
        weather(control, true)?;
        if repeat == 0 {
            sample_weather(control, particles, WARMUP_SECONDS, 0, &mut discard)?;
        }
        particle_frames.push(sample_weather(control, particles, seconds, repeat, steady)?);
        if repeat + 1 < count {
            weather(control, false)?;
        }
    }
    record(report, terrain, terrain_frames);
    record(report, entities, entity_frames);
    record(report, particles, particle_frames);
    Ok(())
}

fn pose(control: &Control, y: f64, pitch: f64) -> Result<[f64; 3], String> {
    let start = [-1100.5, y, -385.5];
    hold_scene(control, start, [-1100.5, y, -360.0], pitch)?;
    poll(control, READY, |status| {
        near(start)(&status["player"]["position"])
    })?;
    Ok(start)
}

fn wait_for(phase: &str, mut ready: impl FnMut() -> Result<bool, String>) -> Result<(), String> {
    let until = Instant::now() + READY;
    while Instant::now() < until {
        if ready()? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!(
        "{phase}: fixture was not ready after {} s",
        READY.as_secs()
    ))
}

fn weather(control: &Control, rain: bool) -> Result<(), String> {
    let mode = if rain { "rain" } else { "clear" };
    control.call(&format!("command weather {mode} 600s"))?;
    wait_for("particles-weather", || {
        let level = control.call(WEATHER_PROBE)?["rain_level"]
            .as_f64()
            .ok_or("missing rain level")?;
        Ok(if rain { level > 0.8 } else { level < 0.1 })
    })
}

fn particle_burst(control: &Control) -> Result<(), String> {
    const COUNT: u64 = 96;
    let response = control
        .call("benchmark-fixture particle campfire_signal_smoke -1100.5 117 -373 3 1 4 96")?;
    let queued = response["queued"]
        .as_u64()
        .ok_or("missing queued smoke count")?;
    if queued != COUNT {
        return Err(format!(
            "the particle workload queued {queued} smoke particles, expected {COUNT}"
        ));
    }
    Ok(())
}

fn sample_weather(
    control: &Control,
    phase: &str,
    seconds: u32,
    repeat: u32,
    steady: &mut Vec<(Instant, Instant)>,
) -> Result<Frames, String> {
    particle_burst(control)?;
    let line = format!("bench {seconds} raw");
    let begin = Instant::now();
    let response = control.send(&line)?;
    let until = begin + Duration::from_secs(u64::from(seconds)) + READY;
    let reply = loop {
        match response.recv_timeout(Duration::from_millis(500)) {
            Ok(reply) => break Control::decode(&line, &reply)?,
            Err(RecvTimeoutError::Timeout) if Instant::now() < until => particle_burst(control)?,
            Err(_) => return Err(format!("{line}: no reply")),
        }
    };
    steady.push((begin, Instant::now()));
    frames_of(&reply, phase, repeat)
}

fn stationary(
    control: &Control,
    phase: &str,
    seconds: u32,
    repeat: u32,
    steady: &mut Vec<(Instant, Instant)>,
) -> Result<Frames, String> {
    let begin = Instant::now();
    let reply = control.call(&format!("bench {seconds} raw"))?;
    steady.push((begin, Instant::now()));
    frames_of(&reply, phase, repeat)
}

fn record(report: &mut Report, phase: &str, frames: Vec<Frames>) {
    fps_metrics(report, phase, &frames);
    timing_metrics(report, phase, &frames);
    report.frames.extend(frames);
}
