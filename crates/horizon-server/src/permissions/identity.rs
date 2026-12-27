//! Identify the code that shares the server process before starting it. Do not execute
//! the selected program to discover its mods.
use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

#[derive(Deserialize)]
struct Record {
    #[serde(default)]
    mods: Vec<Mod>,
    libraries: Vec<Library>,
}

#[derive(Deserialize)]
struct Mod {
    id: String,
}

#[derive(Deserialize)]
struct Library {
    file: String,
    sha256: String,
    #[serde(rename = "mod")]
    mod_id: Option<String>,
}

fn read_regular(path: &Path) -> Result<fs::File, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Expected a regular engine or library file".into());
    }
    fs::File::open(path).map_err(|e| e.to_string())
}

fn hash_file(path: &Path) -> Result<String, String> {
    let mut hash = Sha256::new();
    io::copy(&mut read_regular(path)?, &mut hash).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}

fn record(path: &Path) -> Result<(Record, String), String> {
    const LIMIT: u64 = 16 << 20;
    let mut bytes = Vec::new();
    read_regular(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("native-mods.json is too large".into());
    }
    let record: Record =
        serde_json::from_slice(&bytes).map_err(|e| format!("native-mods.json: {e}"))?;
    Ok((record, digest(&bytes)))
}

fn library_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".dll")
        || lower.ends_with(".so")
        || lower.contains(".so.")
        || lower.ends_with(".dylib")
}

pub(super) struct Engine {
    pub code: String,
    pub mods: BTreeSet<String>,
}

impl Engine {
    pub(super) fn inspect(program: &Path) -> Result<Self, String> {
        let exe = program
            .canonicalize()
            .map_err(|e| format!("Cannot locate the server engine: {e}"))?;
        let folder = exe.parent().ok_or("Missing engine folder")?;
        let path = folder.join("native-mods.json");
        let has_record = match fs::symlink_metadata(&path) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(format!("Cannot check native-mods.json: {e}")),
        };
        let mut mods = BTreeSet::new();
        let mut files = BTreeMap::new();
        if has_record {
            let (manifest, hash) = record(&path)?;
            files.insert("native-mods.json".to_owned(), hash);
            for item in manifest.mods {
                if !plain_name(&item.id) || !mods.insert(item.id) {
                    return Err("Invalid mod list in native-mods.json".into());
                }
            }
            // cargo horizon-mod writes just libraries. Launcher builds also list
            // compiled-in mods, which need not have their own shared library.
            let listed = !mods.is_empty();
            for lib in manifest.libraries {
                if let Some(id) = lib.mod_id {
                    if !plain_name(&id) || (listed && !mods.contains(&id)) {
                        return Err("Invalid library mod in native-mods.json".into());
                    }
                    mods.insert(id);
                }
                let name = Path::new(&lib.file);
                if name.file_name() != Some(name.as_os_str()) || lib.file.contains([':', '\\', '/'])
                {
                    return Err("Invalid library name in native-mods.json".into());
                }
                let real = hash_file(&folder.join(name))?;
                if real != lib.sha256 {
                    return Err(
                        "A native library changed. Rebuild the server export before review.".into(),
                    );
                }
                files.insert(lib.file, real);
            }
        }
        // Shared Rust dependencies and compiler runtimes may have no registration entry.
        for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "Invalid native dependency name")?;
            if library_name(&name) && !files.contains_key(&name) {
                files.insert(name, hash_file(&entry.path())?);
            }
        }
        let binary = hash_file(&exe)?;
        let code = digest(
            serde_json::to_vec(&("server-engine-v1", binary, files)).map_err(|e| e.to_string())?,
        );
        Ok(Self { code, mods })
    }
}
