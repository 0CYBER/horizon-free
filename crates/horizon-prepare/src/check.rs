//! `horizon-prepare --check`: whether prepared resources are complete and current for this
//! preparer, without Java and without the game files (docs/api/launch.md). A preparation stamps
//! its folder with the `OUTPUT_VERSION` that made it (`STAMP`); tools/prepare_output.py leaves the
//! stamp out of the output's digest, so it never asks for a new `OUTPUT_VERSION`.

use crate::pyjson::Value;
use crate::{artifacts::Lock, read_json, write_json, OUTPUT_VERSION, SCHEMA};
use std::path::Path;

/// The file beside `horizon-resources.json` naming the preparer's `OUTPUT_VERSION`.
pub const STAMP: &str = "horizon-prepare.json";

/// Left on interruption, so neither the launcher nor a background data file
/// writer takes a partially replaced folder for a completed preparation.
pub const PREPARING: &str = "horizon-data.bin.preparing";

fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

fn discard_data_file(resources: &Path) -> Result<(), String> {
    // Rename first: a Windows reader can still have the old file open, and
    // another version can have a hard link to it. Never truncate either.
    let path = resources.join("horizon-data.bin");
    let retired = resources.join(format!(
        "horizon-data.bin.{}.retired.tmp",
        std::process::id()
    ));
    match std::fs::rename(&path, &retired) {
        Ok(()) => {
            let _ = std::fs::remove_file(retired);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    Ok(())
}

fn begin(resources: &Path, owner: &[u8]) -> Result<(), String> {
    use std::io::Write;
    discard_data_file(resources)?;
    let path = resources.join(PREPARING);
    // Keep an interrupted job's marker in place until its replacement is complete.
    let staged = resources.join("horizon-data.bin.preparing.tmp");
    remove(&staged)?;
    std::fs::File::create_new(&staged)
        .and_then(|mut file| file.write_all(owner))
        .and_then(|()| std::fs::rename(&staged, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Bracket an external preparer, which can predate invalidation. The launcher
/// gives each invocation a fresh id so a delayed exit cannot finish another job.
pub fn before_prepare(resources: &Path, id: u64, log: crate::Log) -> Result<(), String> {
    let _lock = crate::hold_lock(resources, log)?;
    begin(resources, &id.to_le_bytes())
}

pub fn after_prepare(resources: &Path, id: u64, log: crate::Log) -> Result<(), String> {
    let _lock = crate::hold_lock(resources, log)?;
    let marker = resources.join(PREPARING);
    match std::fs::read(&marker) {
        Ok(owner) if owner == id.to_le_bytes() => {}
        // A current preparer already finished, or another preparation took over.
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", marker.display())),
    }
    // Only legacy preparers leave our marker. Their games can still publish
    // a snapshot started before the repair, even after this function returns.
    // Give those readers different manifest bytes in the same atomic rename
    // that clears the marker. Current preparations keep their exact manifest.
    discard_data_file(resources)?;
    let path = resources.join("horizon-resources.json");
    let mut manifest = read_json(&path)?;
    manifest.insert("launcher_preparation", Value::Str(id.to_string()));
    write_json(&marker, &manifest)?;
    std::fs::rename(&marker, &path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn write_stamp(resources: &Path) -> Result<(), String> {
    write_json(
        &resources.join(STAMP),
        &Value::Object(vec![(
            "output_version".into(),
            Value::Int(OUTPUT_VERSION.to_string()),
        )]),
    )?;
    remove(&resources.join(PREPARING))
}

pub(crate) fn remove_stamp(resources: &Path) -> Result<(), String> {
    begin(resources, &[])?;
    remove(&resources.join(STAMP))
}

/// What the resources at `resources` lack for `root`'s pinned version, each with what to run;
/// empty when they are complete and current. Err when `root` has no readable research-lock.json.
pub fn check(root: &Path, resources: &Path) -> Result<Vec<String>, String> {
    let lock = Lock::read(root)?;
    let manifest_path = resources.join("horizon-resources.json");
    if !manifest_path.is_file() {
        return Ok(vec![format!(
            "{} is not prepared: horizon-prepare --prepare",
            resources.display()
        )]);
    }
    let mut lacking = Vec::new();
    let manifest = read_json(&manifest_path)?;
    let int = |value: Option<&Value>| value.and_then(Value::as_i64);
    if int(manifest.get("schema")) != Some(SCHEMA) {
        lacking.push(format!(
            "an older layout (schema {}, this preparer writes {SCHEMA}): horizon-prepare --prepare",
            int(manifest.get("schema")).map_or("none".into(), |s| s.to_string())
        ));
    }
    let minecraft = manifest.get("minecraft").and_then(Value::as_str);
    if minecraft != Some(lock.version.as_str()) {
        lacking.push(format!(
            "prepared for Minecraft {}, this preparer pins {}: horizon-prepare --prepare",
            minecraft.unwrap_or("unknown"),
            lock.version
        ));
    }
    let stamp = read_json(&resources.join(STAMP)).ok();
    let made_by = int(stamp.as_ref().and_then(|s| s.get("output_version")));
    if made_by != Some(i64::from(OUTPUT_VERSION)) {
        lacking.push(format!(
            "made by output version {}, this preparer makes {OUTPUT_VERSION}: horizon-prepare --prepare",
            made_by.map_or("unknown".into(), |v| v.to_string())
        ));
    }
    for (command, what) in missing_extras(resources) {
        lacking.push(format!("{what} missing: horizon-prepare {command}"));
    }
    Ok(lacking)
}

/// What the resources at `resources` lack of what a preparation may leave out when the player's
/// asset store lacks it: each as its `horizon-prepare` command (`packs`, `panorama`, `fonts`,
/// `languages`, `sounds`) and what it is. `--check` and the launcher's `COMPLETIONS`
/// (launcher/src/backend.rs) both ask here, so they never disagree.
pub fn missing_extras(resources: &Path) -> Vec<(&'static str, &'static str)> {
    EXTRAS
        .iter()
        .filter(|(_, lacks, _)| lacks(resources))
        .map(|(what, _, command)| (*command, *what))
        .collect()
}

/// What, whether it is missing, the command.
type Extra = (&'static str, fn(&Path) -> bool, &'static str);

const EXTRAS: [Extra; 5] = [
    ("the built-in packs", lacks_packs, "packs"),
    ("the title panorama", lacks_panorama, "panorama"),
    ("the Unifont glyphs", lacks_unifont, "fonts"),
    ("the languages", lacks_languages, "languages"),
    ("the sounds", lacks_sounds, "sounds"),
];

fn lacks_packs(resources: &Path) -> bool {
    crate::BUILT_IN_PACKS
        .iter()
        .any(|pack| !resources.join("assets").join(pack).is_file())
}

/// The panorama needs six equally sized, non-placeholder square faces and an overlay: prepared
/// resources may hold only some of the full-size assets after an interrupted import, and the
/// client jar's faces are 1x1 placeholders (a PNG's width and height are the big-endian words at
/// bytes 16 and 20, in the IHDR chunk).
fn lacks_panorama(resources: &Path) -> bool {
    let background = resources.join("assets/minecraft/textures/gui/title/background");
    let mut expected = None;
    for face in 0..6 {
        let Ok(png) = std::fs::read(background.join(format!("panorama_{face}.png"))) else {
            return true;
        };
        if png.get(..16) != Some(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
            return true;
        }
        let Some(dimensions) = png.get(16..24) else {
            return true;
        };
        let width =
            u32::from_be_bytes([dimensions[0], dimensions[1], dimensions[2], dimensions[3]]);
        let height =
            u32::from_be_bytes([dimensions[4], dimensions[5], dimensions[6], dimensions[7]]);
        if width <= 1 || width != height || expected.is_some_and(|size| size != width) {
            return true;
        }
        expected = Some(width);
    }
    !background.join("panorama_overlay.png").is_file()
}

fn lacks_unifont(resources: &Path) -> bool {
    !resources
        .join("assets/minecraft/font/unifont.zip")
        .is_file()
}

/// The language list only the asset index holds (the client jar's `lang` has English alone).
fn lacks_languages(resources: &Path) -> bool {
    !resources.join("assets/pack.mcmeta").is_file()
}

/// What the game's sound registry reads (horizon-client sound_events.rs).
fn lacks_sounds(resources: &Path) -> bool {
    !resources.join("assets/minecraft/sounds.json").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-check-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("research-lock.json"),
            r#"{"minecraft": {"version": "9.9", "java_major": 25}}"#,
        )
        .unwrap();
        dir
    }

    fn file(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    /// A PNG's signature and IHDR size, all `lacks_panorama` reads.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png
    }

    #[test]
    fn panorama_check_finds_missing_and_inconsistent_faces() {
        let dir = folder("panorama");
        let background = dir.join("assets/minecraft/textures/gui/title/background");
        for face in 0..6 {
            file(
                &background.join(format!("panorama_{face}.png")),
                &png_header(2, 2),
            );
        }
        assert!(lacks_panorama(&dir));
        file(&background.join("panorama_overlay.png"), b"overlay");
        assert!(!lacks_panorama(&dir));
        file(&background.join("panorama_4.png"), &png_header(1, 1));
        assert!(lacks_panorama(&dir));
        file(&background.join("panorama_4.png"), &png_header(3, 3));
        assert!(lacks_panorama(&dir));
        fs::remove_file(background.join("panorama_4.png")).unwrap();
        assert!(lacks_panorama(&dir));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unprepared_resources_need_a_preparation() {
        let root = folder("unprepared");
        let lacking = check(&root, &root.join("out")).unwrap();
        assert_eq!(lacking.len(), 1);
        assert!(
            lacking[0].ends_with("horizon-prepare --prepare"),
            "{lacking:?}"
        );
    }

    #[test]
    fn complete_resources_pass_and_each_gap_names_its_command() {
        let root = folder("complete");
        let out = root.join("out");
        file(
            &out.join("horizon-resources.json"),
            format!(r#"{{"schema": {SCHEMA}, "minecraft": "9.9"}}"#).as_bytes(),
        );
        write_stamp(&out).unwrap();
        let assets = out.join("assets");
        for pack in crate::BUILT_IN_PACKS {
            file(&assets.join(pack), b"zip");
        }
        let background = assets.join("minecraft/textures/gui/title/background");
        for face in 0..6 {
            file(
                &background.join(format!("panorama_{face}.png")),
                &png_header(1024, 1024),
            );
        }
        file(&background.join("panorama_overlay.png"), b"overlay");
        file(&assets.join("minecraft/font/unifont.zip"), b"zip");
        file(&assets.join("pack.mcmeta"), b"{}");
        file(&assets.join("minecraft/sounds.json"), b"{}");
        assert_eq!(check(&root, &out).unwrap(), Vec::<String>::new());

        fs::remove_file(assets.join("minecraft/font/unifont.zip")).unwrap();
        fs::remove_file(out.join(STAMP)).unwrap();
        let lacking = check(&root, &out).unwrap();
        assert_eq!(lacking.len(), 2, "{lacking:?}");
        assert!(lacking[0].starts_with("made by output version unknown"));
        assert!(lacking[1].ends_with("horizon-prepare fonts"));
    }

    #[test]
    fn background_writers_skip_active_and_interrupted_preparations() {
        use horizon_core::prepared_files;
        let root = folder("writer");
        file(&root.join("horizon-resources.json"), b"{}");
        let held = crate::hold_lock(&root, &|_| {}).unwrap();
        assert!(prepared_files::write(&root).is_err());
        drop(held);
        prepared_files::write(&root).unwrap();
        let cache = root.join(prepared_files::FILE_NAME);
        let late = fs::read(&cache).unwrap();
        before_prepare(&root, 1, &|_| {}).unwrap();
        assert!(!prepared_files::usable(&root));
        assert!(prepared_files::write(&root).is_err());
        before_prepare(&root, 2, &|_| {}).unwrap();
        after_prepare(&root, 1, &|_| {}).unwrap();
        assert!(prepared_files::write(&root).is_err());
        after_prepare(&root, 2, &|_| {}).unwrap();
        fs::write(cache, late).unwrap();
        assert!(!prepared_files::usable(&root));
        prepared_files::write(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_preparation_removes_the_stamp_before_writing() {
        let root = folder("restamp");
        let out = root.join("out");
        write_stamp(&out).unwrap();
        remove_stamp(&out).unwrap();
        assert!(!out.join(STAMP).exists());
        // Nothing to remove is not an error.
        remove_stamp(&out).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn preparation_releases_its_lock_with_a_retained_descriptor() {
        let root = folder("retained-lock");
        let first = crate::hold_lock(&root, &|_| {}).unwrap();
        // A duplicate retains the same lock reference as a descriptor inherited
        // by a forked child, without depending on subprocess scheduling.
        let retained = first.0.try_clone().unwrap();
        let second = fs::OpenOptions::new()
            .write(true)
            .open(root.join(crate::LOCK))
            .unwrap();
        assert!(matches!(
            second.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(first);
        second
            .try_lock()
            .expect("the completed preparation kept its lock");
        second.unlock().unwrap();
        drop(retained);
        drop(second);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_second_preparation_of_a_folder_waits_for_the_first() {
        let root = folder("lock");
        let first = crate::hold_lock(&root, &|_| {}).unwrap();
        let waited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let second = {
            let (root, waited) = (root.clone(), waited.clone());
            std::thread::spawn(move || {
                let said = std::cell::Cell::new(false);
                let _lock = crate::hold_lock(&root, &|line| {
                    said.set(line.starts_with("Waiting for another horizon-prepare"))
                })
                .unwrap();
                waited.store(said.get(), std::sync::atomic::Ordering::SeqCst);
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!second.is_finished(), "the second lock did not wait");
        drop(first);
        second.join().unwrap();
        assert!(waited.load(std::sync::atomic::Ordering::SeqCst));
    }
}
