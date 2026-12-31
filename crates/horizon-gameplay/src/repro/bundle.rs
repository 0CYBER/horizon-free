//! Repro recording files, directory pruning, zip export, and bundle extraction.

use super::{Recording, TraceEvent};
use horizon_client::{Result, title::world_management};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// What `session.json` says this is.
pub const FORMAT: &str = "horizon-repro/1";
/// A recording stops itself after this long (two hours).
pub const MAX_RECORDING_SECS: u64 = 2 * 60 * 60;
/// How long a replay may be given (a day): the clock can't hold every `u64` of seconds from now.
pub const MAX_REPLAY_TIMEOUT_SECS: u64 = 24 * 60 * 60;
/// Recordings and bundles kept; the oldest beyond these are pruned.
pub const KEPT_RECORDINGS: usize = 10;

pub fn home() -> PathBuf {
    horizon_client::logging::game_home()
}

pub fn recordings_dir() -> PathBuf {
    home().join("recordings")
}

pub fn bundles_dir() -> PathBuf {
    home().join("repro")
}

pub fn saves_dir() -> PathBuf {
    std::env::current_dir()
        .map(|dir| dir.join("saves"))
        .unwrap_or_else(|_| PathBuf::from("saves"))
}

pub fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}

/// `record-replay`'s `--timeout` value.
pub fn replay_timeout(value: Option<&str>) -> Result<u64> {
    value
        .and_then(|seconds| seconds.parse().ok())
        .filter(|seconds| *seconds <= MAX_REPLAY_TIMEOUT_SECS)
        .ok_or_else(|| {
            format!("--timeout takes whole seconds, at most {MAX_REPLAY_TIMEOUT_SECS}").into()
        })
}

pub fn slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_lowercase();
    if slug.is_empty() {
        "session".into()
    } else {
        slug
    }
}

/// One buffered line writer per file, off the game thread.
pub fn spawn_lines(path: &Path) -> io::Result<(Sender<String>, thread::JoinHandle<()>)> {
    let file = fs::File::create(path)?;
    let (tx, rx) = mpsc::channel::<String>();
    let handle = thread::spawn(move || {
        let mut out = BufWriter::new(file);
        let mut lines = 0u64;
        for line in rx {
            if writeln!(out, "{line}").is_err() {
                break;
            }
            lines += 1;
            // A crash loses at most this many lines.
            if lines.is_multiple_of(64) && out.flush().is_err() {
                break;
            }
        }
        let _ = out.flush();
    });
    Ok((tx, handle))
}

/// Copy a world without its lock or symlinks; the recording's own snapshot.
pub fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "session.lock" {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        let to = dst.join(&name);
        if kind.is_dir() {
            copy_tree(&path, &to)?;
        } else if kind.is_file() {
            fs::copy(&path, &to)?;
        }
    }
    Ok(())
}

/// The oldest recordings or bundles beyond `max`, leaving `keep` alone.
pub fn prune_dir(dir: &Path, keep: Option<&Path>, max: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let ours = if path.is_dir() {
                path.join("session.json").is_file()
            } else {
                path.extension().is_some_and(|extension| extension == "zip")
            };
            if !ours || keep.is_some_and(|kept| kept == path.as_path()) {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    items.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in items.into_iter().skip(max) {
        let result = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = result {
            log::warn!("Horizon: pruning {}: {e}", path.display());
        }
    }
}

pub fn readme() -> String {
    format!(
        "Horizon repro recording ({FORMAT})\n\
         \n\
         inputs.jsonl   one input event a line: who caused it (user, agent, game),\n\
         \x20              the tick and the key/mouse/pad event or control command.\n\
         state.jsonl    the player and world state every second (tick and full state).\n\
         events.jsonl   what happened: screens, chat, deaths, items, dimensions.\n\
         session.json   the world, mode, game version and start tick.\n\
         world/         single player: the world as it was when the recording started.\n\
         \n\
         Replay it with: horizon-ctl record-replay <this folder's name>\n\
         or (from a zip) horizon-ctl record-replay <the zip's name>.\n\
         Attach the zip from `repro-export` to the bug report; the export scrubs\n\
         the user name, paths, IPs, UUIDs and the world/server names it knows.\n\
         Nothing is uploaded automatically and no network traffic is recorded.\n\
         A replay only runs input, movement and camera commands, never world, network or account ones.\n"
    )
}

pub(crate) fn recording_meta(rec: &Recording, ended: Option<&Instant>, ticks: u64) -> Value {
    json!({
        "format": FORMAT,
        "name": rec.name,
        "created": chrono::Local::now().to_rfc3339(),
        "game_version": env!("CARGO_PKG_VERSION"),
        "mode": rec.mode,
        "world": rec.world,
        "start_tick": rec.start_tick,
        "end_tick": (ended.is_some()).then_some(ticks),
        "seconds": ended.map(|_| rec.started.elapsed().as_secs_f64()),
        "start": rec.start,
        "inputs": rec.inputs_written,
        "events": rec.events_written,
        "state": rec.states_written,
    })
}

/// A keyframe without the absolute recording path (it holds the user name).
pub fn keyframe_state(mut state: Value) -> Value {
    if let Some(recording) = state
        .pointer_mut("/input/recording")
        .and_then(Value::as_object_mut)
    {
        recording.remove("dir");
    }
    if let Some(replay) = state
        .pointer_mut("/input/replay")
        .and_then(Value::as_object_mut)
    {
        replay.remove("name");
    }
    state
}

/// When a recording on disk started, from its `session.json`.
pub fn recording_started_at(dir: &Path) -> Option<SystemTime> {
    let text = fs::read_to_string(dir.join("session.json")).ok()?;
    let meta: Value = serde_json::from_str(&text).ok()?;
    let created = meta.get("created")?.as_str()?;
    let time = chrono::DateTime::parse_from_rfc3339(created).ok()?;
    Some(SystemTime::from(time))
}

pub fn newest_recording() -> Option<PathBuf> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    let entries = fs::read_dir(recordings_dir()).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("session.json").is_file() {
            continue;
        }
        let modified = match entry.metadata().and_then(|m| m.modified()) {
            Ok(modified) => modified,
            Err(_) => continue,
        };
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, path)| path)
}

/// A recording by name: an exact folder, the newest folder ending in it, or a
/// bundle (which is unpacked into `recordings/` first).
pub fn resolve_recording(name: &str) -> Result<PathBuf> {
    let recordings = recordings_dir();
    let exact = recordings.join(name);
    if exact.join("session.json").is_file() {
        return Ok(exact);
    }
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    if let Ok(entries) = fs::read_dir(&recordings) {
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !path.is_dir() || !file_name.ends_with(&format!("-{name}")) {
                continue;
            }
            if !path.join("session.json").is_file() {
                continue;
            }
            if let Ok(modified) = entry.metadata().and_then(|m| m.modified())
                && newest.as_ref().is_none_or(|(t, _)| modified > *t)
            {
                newest = Some((modified, path));
            }
        }
    }
    if let Some((_, path)) = newest {
        return Ok(path);
    }
    if let Ok(entries) = fs::read_dir(bundles_dir()) {
        let mut bundle = None;
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            if file_name
                .as_deref()
                .is_some_and(|n| n.contains(name) && n.ends_with(".zip"))
            {
                bundle = Some(path);
            }
        }
        if let Some(bundle) = bundle {
            let dest = recordings.join(format!("replay-{}", stamp()));
            extract_zip(&bundle, &dest)?;
            if dest.join("session.json").is_file() {
                return Ok(dest);
            }
            if let Ok(entries) = fs::read_dir(&dest) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() && path.join("session.json").is_file() {
                        return Ok(path);
                    }
                }
            }
            return Err(format!("the bundle {} has no session.json", bundle.display()).into());
        }
    }
    Err(format!("no recording or bundle named {name}; record-list lists them").into())
}

pub fn read_events(path: &Path) -> Result<Vec<TraceEvent>> {
    let text = fs::read_to_string(path)?;
    let mut events = Vec::new();
    let mut skipped = 0;
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<TraceEvent>(line) {
            Ok(event) => events.push(event),
            Err(e) => {
                skipped += 1;
                log::warn!(
                    "Horizon: replay: {} line {}: {e}",
                    path.display(),
                    number + 1
                );
            }
        }
    }
    if skipped > 0 {
        log::warn!("Horizon: replay: skipped {skipped} unreadable input line(s)");
    }
    Ok(events)
}

pub fn extract_zip(path: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    fs::create_dir_all(dest)?;
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    const MAX_ENTRIES: usize = 200_000;
    let mut total = 0u64;
    for i in 0..archive.len() {
        if i >= MAX_ENTRIES {
            return Err(format!("the bundle has more than {MAX_ENTRIES} entries").into());
        }
        let mut entry = archive.by_index(i)?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let out = dest.join(name);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = fs::File::create(&out)?;
            total = total.saturating_add(io::copy(&mut entry, &mut file)?);
            if total > MAX_BYTES {
                return Err(format!(
                    "the bundle unpacks to more than {} GiB",
                    MAX_BYTES / (1024 * 1024 * 1024)
                )
                .into());
            }
        }
    }
    Ok(())
}

/// The status the bundle carries: no server address, players, name tags or
/// clipboard (an invite code lives there).
pub fn bundle_status(status: &Value) -> Value {
    let mut status = status.clone();
    if let Some(obj) = status.as_object_mut() {
        obj.remove("server");
        obj.remove("name_tags");
        obj.remove("sidebar");
        obj.remove("input");
        if let Some(debug) = obj.get_mut("debug").and_then(Value::as_object_mut) {
            debug.remove("clipboard");
            debug.remove("clipboard_text");
        }
    }
    status
}

/// The places and names the bundle's text must not say: the user folder, the
/// world and the server it was played on, and the other players' names.
pub fn bundle_scrub_terms(dir: &Path, status: &Value) -> Vec<String> {
    let mut terms = vec![dir.display().to_string()];
    for path in ["/server/address", "/server/name", "/input/recording/world"] {
        if let Some(value) = status.pointer(path).and_then(Value::as_str) {
            terms.push(value.to_owned());
        }
    }
    if let Some(players) = status.pointer("/server/players").and_then(Value::as_array) {
        for player in players {
            if let Some(name) = player.get("name").and_then(Value::as_str) {
                terms.push(name.to_owned());
            }
        }
    }
    if let Ok(text) = fs::read_to_string(dir.join("session.json"))
        && let Ok(meta) = serde_json::from_str::<Value>(&text)
    {
        for path in [
            "/world",
            "/start/world",
            "/start/server/name",
            "/start/server/address",
        ] {
            if let Some(value) = meta.pointer(path).and_then(Value::as_str) {
                terms.push(value.to_owned());
            }
        }
    }
    terms
}

pub fn unique_dest(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repro".into());
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "zip".into());
    for index in 1.. {
        let candidate = path.with_file_name(format!("{stem} ({index}).{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

pub fn write_bundle(
    dir: &Path,
    dest: &Path,
    status: &Value,
    home: &Path,
    no_world: bool,
    started_at: SystemTime,
    scrub: &dyn Fn(&str) -> String,
) -> Result<u64> {
    let prefix = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recording".into());
    let dest = unique_dest(dest);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_file_name(format!(
        "{}.tmp",
        dest.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repro.zip".into())
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| -> Result<u64> {
        let mut zip = zip::ZipWriter::new(&mut file);
        for name in [
            "session.json",
            "inputs.jsonl",
            "state.jsonl",
            "events.jsonl",
        ] {
            let path = dir.join(name);
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            add_bytes(
                &mut zip,
                &format!("{prefix}/{name}"),
                scrub(&text).as_bytes(),
            )?;
        }
        add_bytes(
            &mut zip,
            &format!("{prefix}/README.txt"),
            readme().as_bytes(),
        )?;
        let world = dir.join("world");
        if !no_world && world.is_dir() {
            world_management::write_tree_skipping(
                &mut zip,
                &world,
                &world,
                &format!("{prefix}/world"),
                &[],
            )?;
        }
        let log = horizon_client::logging::logs_dir(home).join("latest.log");
        if log.is_file() {
            add_text_file(&mut zip, &log, "logs/latest.log", scrub)?;
        }
        if let Some(crash) = horizon_client::logging::newest_crash_report(home)
            && crash
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|modified| modified >= started_at - Duration::from_secs(60))
        {
            let name = crash
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "crash.txt".into());
            add_text_file(&mut zip, &crash, &format!("crash-reports/{name}"), scrub)?;
        }
        add_bytes(
            &mut zip,
            "status.json",
            scrub(&serde_json::to_string_pretty(&bundle_status(status))?).as_bytes(),
        )?;
        Ok(zip.finish()?.metadata()?.len())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    fs::rename(&tmp, &dest)?;
    result
}

pub fn add_text_file<W: Write + io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    path: &Path,
    name: &str,
    scrub: &dyn Fn(&str) -> String,
) -> Result<()> {
    let text = String::from_utf8_lossy(&fs::read(path)?).into_owned();
    add_bytes(zip, name, scrub(&text).as_bytes())
}

pub fn add_bytes<W: Write + io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    zip.start_file(
        name,
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated),
    )?;
    zip.write_all(bytes)?;
    Ok(())
}
