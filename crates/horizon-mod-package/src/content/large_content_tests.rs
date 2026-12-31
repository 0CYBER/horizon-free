use super::*;
use crate::manifest::{Manifest, Package, Rules};

fn manifest() -> Manifest {
    Manifest::parse_with(
        r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
        Rules::Current,
    )
    .unwrap()
}

fn write_marker(root: &Path) {
    let path = root.join("data/bigmod/horizon/item/marker.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, br#"{"template":"minecraft:paper"}"#).unwrap();
}

fn write_fillers(root: &Path, count: usize) {
    let dir = root.join("assets/bigmod/filler");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..count {
        std::fs::write(dir.join(format!("{i}.txt")), b"").unwrap();
    }
}

fn make_folder(name: &str, fillers: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-bigmod-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_marker(&dir);
    write_fillers(&dir, fillers);
    dir
}

#[test]
#[ignore = "daily"]
fn folder_content_over_65536_files_loads() {
    let dir = make_folder("folder-70k", 70_000);
    let content = Content::read(&dir, &manifest()).unwrap();
    assert!(
        content
            .files
            .iter()
            .any(|f| f == "data/bigmod/horizon/item/marker.json")
    );
    assert!(
        content
            .files
            .iter()
            .any(|f| f == "assets/bigmod/filler/69999.txt")
    );
    assert!(content.files.len() >= 70_001);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "daily"]
fn hmod_content_over_65536_files_loads() {
    let dir = make_folder("hmod-70k", 70_000);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in walkdir(&dir) {
        let rel = entry
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, std::fs::read(&entry).unwrap()));
    }
    let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
    let bytes = Package::write_files(
        manifest_text,
        &files
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let out = std::env::temp_dir().join(format!("horizon-bigmod-{}.hmod", std::process::id()));
    std::fs::write(&out, &bytes).unwrap();
    let pkg = Package::read(&out).unwrap();
    let content = Content::read(&out, &pkg.manifest).unwrap();
    assert!(
        content
            .files
            .iter()
            .any(|f| f == "data/bigmod/horizon/item/marker.json")
    );
    assert_eq!(content.items.len(), 1);
    assert_eq!(content.items[0].id, "bigmod:marker");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_file(out);
}

fn walkdir(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            out.extend(walkdir(&path));
        } else if meta.is_file() {
            out.push(path);
        }
    }
    out
}

#[test]
fn content_file_limit_parse_fallbacks() {
    assert_eq!(parse_max_files(None), MAX_FILES);
    assert_eq!(parse_max_files(Some("200001")), 200001);
    assert_eq!(parse_max_files(Some("0")), MAX_FILES);
    assert_eq!(parse_max_files(Some("nope")), MAX_FILES);
}

/// Invoked in a separate process by `content_file_limit_boundary_is_enforced`
/// with `HORIZON_MAX_CONTENT_FILES` set only for the child; reports each
/// enforcement path's verdict on stderr as `PROBE folder=.. package=.. content=..`.
#[test]
fn content_file_limit_child_probe() {
    let Some(dir) = std::env::var_os("HORIZON_CONTENT_LIMIT_PROBE_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let fillers: usize = std::env::var("HORIZON_CONTENT_LIMIT_PROBE_FILLERS")
        .unwrap()
        .parse()
        .unwrap();
    write_marker(&dir);
    write_fillers(&dir, fillers);
    let verdict = |r: &Result<(), String>| if r.is_ok() { "ok" } else { "err" };
    let folder = Content::read(&dir, &manifest()).map(|_| ());
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in walkdir(&dir) {
        let rel = entry
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, std::fs::read(&entry).unwrap()));
    }
    // Build the zip directly: Package::write_files self-validates and would
    // refuse the over-cap archive before Package::read ever sees it.
    let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
    let bytes = {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(crate::manifest::MANIFEST, options).unwrap();
        zip.write_all(manifest_text.as_bytes()).unwrap();
        for (name, data) in &files {
            zip.start_file(name.as_str(), options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let out = dir.with_extension("hmod");
    std::fs::write(&out, &bytes).unwrap();
    let fallback = manifest();
    let (package, content) = match Package::read(&out) {
        Ok(pkg) => {
            let content = Content::read(&out, &pkg.manifest).map(|_| ());
            (Ok(()), content)
        }
        Err(e) => (Err(e), Content::read(&out, &fallback).map(|_| ())),
    };
    eprintln!(
        "PROBE folder={} package={} content={}",
        verdict(&folder),
        verdict(&package),
        verdict(&content)
    );
    let _ = std::fs::remove_file(out);
}

#[test]
#[ignore = "daily"]
fn content_file_limit_boundary_is_enforced() {
    // Cap 2: marker + 1 filler is exactly the cap (accept); +2 fillers is
    // cap plus one (reject), through folder loading, archive loading and
    // package validation, each in a subprocess with its own env override.
    for (fillers, expected) in [(1usize, "ok"), (2, "err")] {
        let dir = make_folder("limit-boundary", 0);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "content::large_content_tests::content_file_limit_child_probe",
                "--nocapture",
            ])
            .env(MAX_FILES_ENV, "2")
            .env("HORIZON_CONTENT_LIMIT_PROBE_DIR", &dir)
            .env("HORIZON_CONTENT_LIMIT_PROBE_FILLERS", fillers.to_string())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{text}");
        let probe = format!("PROBE folder={expected} package={expected} content={expected}");
        assert!(text.contains(&probe), "fillers={fillers}: {text}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn duplicate_and_invalid_paths_still_rejected() {
    let dir = make_folder("invalid", 0);
    std::fs::write(dir.join("assets/bigmod/BadName.txt"), b"").unwrap();
    let err = Content::read(&dir, &manifest()).unwrap_err();
    assert!(err.contains("not a plain assets/ or data/ path") || err.contains("rename it"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn oversized_file_still_rejected() {
    let dir = make_folder("oversized", 0);
    let path = dir.join("assets/bigmod/big.bin");
    let f = std::fs::File::create(&path).unwrap();
    f.set_len(MAX_FILE + 1).unwrap();
    let err = Content::read(&dir, &manifest()).unwrap_err();
    assert!(err.contains("is over"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn total_size_still_rejected() {
    // MAX_TOTAL is 512MiB; create files whose declared sizes exceed it by using sparse? set_len works.
    let dir = make_folder("total", 0);
    for i in 0..33 {
        let p = dir.join(format!("assets/bigmod/filler/{i}.bin"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(16 * 1024 * 1024).unwrap(); // 16MiB each, 33 files = 528MiB
    }
    let err = Content::read(&dir, &manifest()).unwrap_err();
    assert!(err.contains("content is over") || err.contains("is over"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "daily"]
fn perf_scan_100k_files() {
    let dir = make_folder("perf-100k", 100_000);
    let start = std::time::Instant::now();
    let content = Content::read(&dir, &manifest()).unwrap();
    let elapsed = start.elapsed();
    eprintln!("scanned {} files in {:?}", content.files.len(), elapsed);
    assert!(content.files.len() >= 100_001);
    let _ = std::fs::remove_dir_all(dir);
}
