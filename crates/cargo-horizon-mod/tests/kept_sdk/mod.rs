//! The cache entry a verified fetch and unpack leave for a build, around its build data.
use horizon_mod_package::{build_data, sdk};
use horizon_release_sign::SigningKey;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// This run's throwaway SDK key: a debug build trusts it through `SDK_KEY_VAR`, as the daily run's
/// own SDK key, since the built-in roles name only Horizon's release key.
fn key() -> &'static SigningKey {
    static KEY: OnceLock<SigningKey> = OnceLock::new();
    KEY.get_or_init(|| SigningKey::generate().unwrap().0)
}

/// The variable and value that make `cargo-horizon-mod` trust what [`keep_index`] signs.
pub fn trusted_key() -> (&'static str, String) {
    (horizon_release_sign::SDK_KEY_VAR, key().public_base64())
}

/// Writes into the cache entry `entry` the stamp, `sdk.json` and `surface.json` of `build`, with
/// `SHA256SUMS` signed by [`trusted_key`], and makes its build data's folder, named by and
/// stamped with the archive that index lists: that folder.
pub fn keep_index(entry: &Path, build: &str) -> PathBuf {
    let release = tempfile::tempdir().unwrap();
    let archive = b"build data";
    let surface = r#"{"hash":"ab"}"#;
    fs::write(release.path().join("surface.json"), surface).unwrap();
    fs::write(release.path().join(build_data::ARCHIVE), archive).unwrap();
    let info = sdk::Build {
        commit: build.into(),
        game: sdk::GAME.into(),
        date: "2026-11-13".into(),
        nightly: None,
    };
    let index = sdk::Index::of_folder(release.path(), info, "1.99.1".into()).unwrap();
    let index = index.to_json();
    fs::write(entry.join(sdk::INDEX), &index).unwrap();
    fs::write(entry.join("surface.json"), surface).unwrap();
    let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let sums =
        horizon_release_sign::sums_file(&[(sdk::INDEX.to_owned(), digest(index.as_bytes()))]);
    fs::write(entry.join(horizon_release_sign::SUMS), &sums).unwrap();
    let signature = key().sign(&format!("sdk-{build}"), sums.as_bytes()) + "\n";
    fs::write(entry.join(horizon_release_sign::SIGNATURE), signature).unwrap();
    let sha = digest(archive);
    let data = entry.join(format!("build-data-{sha}"));
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join(".archive.sha256"), sha).unwrap();
    fs::write(entry.join("build"), build).unwrap();
    data
}
