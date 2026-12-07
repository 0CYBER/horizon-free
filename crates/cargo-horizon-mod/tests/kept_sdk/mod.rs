//! The cache entry a verified fetch and unpack leave for a build, around its build data.
use horizon_mod_package::{build_data, sdk};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Writes into the cache entry `entry` the stamp and `sdk.json` of `build`, and makes its build
/// data's folder, named by and stamped with the archive that index lists: that folder.
pub fn keep_index(entry: &Path, build: &str) -> PathBuf {
    let release = tempfile::tempdir().unwrap();
    let archive = b"build data";
    fs::write(release.path().join("surface.json"), r#"{"hash":"ab"}"#).unwrap();
    fs::write(release.path().join(build_data::ARCHIVE), archive).unwrap();
    let info = sdk::Build {
        commit: build.into(),
        game: sdk::GAME.into(),
        date: "2026-11-13".into(),
        nightly: None,
    };
    let index = sdk::Index::of_folder(release.path(), info, "1.99.1".into()).unwrap();
    fs::write(entry.join(sdk::INDEX), index.to_json()).unwrap();
    let sha = format!("{:x}", Sha256::digest(archive));
    let data = entry.join(format!("build-data-{sha}"));
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join(".archive.sha256"), sha).unwrap();
    fs::write(entry.join("build"), build).unwrap();
    data
}
