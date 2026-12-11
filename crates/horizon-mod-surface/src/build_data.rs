//! The SDK's build-pinned data (`build-data.tar.xz`): `points.json`, `internals.json`,
//! `loops.json` and `functions.json`, written by the staging pass and read by the launcher and the
//! mod tools. Each file opens with the same header, `schema` and `build.commit`, so a file names
//! the game build it describes and a reader refuses a schema it does not know, by name, before
//! reading the rest.
//! No compatibility promise beyond that: the data is exact to its build.
use crate::uses;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The build-data schema this source writes and reads. A new field does not bump it; a removed
/// or redefined one does.
pub const SCHEMA: u32 = 1;
/// An empty point list (`{"points": []}`) since the injection points were removed (#19576).
/// Launchers released before then read it; drop it once the oldest supported launcher does not.
pub const POINTS: &str = "points.json";
/// The staged internals' signatures.
pub const INTERNALS: &str = "internals.json";
/// The published loops.
pub const LOOPS: &str = "loops.json";
/// The function index: where each function a mixin may target is, and whether it can take a
/// replacement.
pub const FUNCTIONS: &str = "functions.json";
/// The four files, in the order the archive holds them.
pub const FILES: [&str; 4] = [FUNCTIONS, INTERNALS, LOOPS, POINTS];
/// The release asset holding them.
pub const ARCHIVE: &str = "build-data.tar.xz";

/// The build a file describes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    /// The game's full commit sha.
    pub commit: String,
}

/// A build-data file: the header, then the file's own fields.
#[derive(Serialize)]
pub struct Document<'a, T: Serialize> {
    pub schema: u32,
    pub build: &'a Build,
    #[serde(flatten)]
    pub body: T,
}

impl<'a, T: Serialize> Document<'a, T> {
    /// The file for `build` holding `body`, at this source's schema.
    pub fn new(build: &'a Build, body: T) -> Self {
        Self {
            schema: SCHEMA,
            build,
            body,
        }
    }
}

/// Read the build-data file `file` from `text`: refuse a missing or unknown schema by name, then
/// read the build and the body. `T` names the file's own fields; unknown fields are ignored.
pub fn read<T: DeserializeOwned>(file: &str, text: &str) -> Result<(Build, T), String> {
    #[derive(Deserialize)]
    struct Header {
        schema: Option<u64>,
    }
    #[derive(Deserialize)]
    struct WithBuild<T> {
        build: Build,
        #[serde(flatten)]
        body: T,
    }
    let header: Header = serde_json::from_str(text).map_err(|e| format!("{file}: {e}"))?;
    match header.schema {
        Some(schema) if schema == u64::from(SCHEMA) => {}
        Some(schema) => {
            return Err(format!(
                "{file} has build-data schema {schema}; this program reads schema {SCHEMA}. Use the tool and launcher made for that game build"
            ));
        }
        None => {
            return Err(format!(
                "{file} has no build-data schema; it was written by an older game build. Fetch this build's SDK again"
            ));
        }
    }
    let document: WithBuild<T> = serde_json::from_str(text).map_err(|e| format!("{file}: {e}"))?;
    Ok((document.build, document.body))
}

/// Loads all game-code fingerprints (`game:fn:<path>`, `game:loop:<name>`,
/// `game:internal:<kind>:<path>`) from an unpacked `build-data` directory (`functions.json`,
/// `loops.json`, `internals.json`). Missing files are skipped; malformed or schema-mismatched
/// files return an error.
pub fn game_fingerprints(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    #[derive(Deserialize)]
    struct FunctionEntry {
        sha256: String,
    }
    #[derive(Deserialize)]
    struct FunctionIndex {
        #[serde(default)]
        functions: BTreeMap<String, FunctionEntry>,
    }
    #[derive(Deserialize)]
    struct LoopEntry {
        name: String,
        entry: String,
        generic: String,
        slot: String,
        side: String,
    }
    #[derive(Deserialize)]
    struct Loops {
        #[serde(default)]
        loops: Vec<LoopEntry>,
    }
    #[derive(Deserialize)]
    struct InternalEntry {
        path: String,
        kind: String,
        #[serde(default)]
        cfg: String,
        hash: String,
        #[serde(default)]
        shape_only: bool,
    }
    #[derive(Deserialize)]
    struct Internals {
        #[serde(default)]
        internals: Vec<InternalEntry>,
    }

    let mut fingerprints = BTreeMap::new();
    let mut fn_hashes = BTreeMap::new();

    let functions_path = dir.join(FUNCTIONS);
    if functions_path.is_file() {
        let text = std::fs::read_to_string(&functions_path)
            .map_err(|e| format!("{}: {e}", functions_path.display()))?;
        let (_, body) = read::<FunctionIndex>(FUNCTIONS, &text)?;
        for (path, entry) in body.functions {
            fn_hashes.insert(path.clone(), entry.sha256.clone());
            fingerprints.insert(uses::game_fn_id(&path), entry.sha256);
        }
    }

    let loops_path = dir.join(LOOPS);
    if loops_path.is_file() {
        let text = std::fs::read_to_string(&loops_path)
            .map_err(|e| format!("{}: {e}", loops_path.display()))?;
        let (_, body) = read::<Loops>(LOOPS, &text)?;
        for item in body.loops {
            let generic_target = item
                .entry
                .rsplit_once("::")
                .map(|(owner, _)| format!("{owner}::{}", item.generic))
                .unwrap_or_else(|| item.generic.clone());
            let mut hasher = Sha256::new();
            for part in [
                item.entry.as_str(),
                item.generic.as_str(),
                item.slot.as_str(),
                item.side.as_str(),
                fn_hashes.get(&item.entry).map(String::as_str).unwrap_or(""),
                fn_hashes
                    .get(&generic_target)
                    .map(String::as_str)
                    .unwrap_or(""),
            ] {
                hasher.update((part.len() as u64).to_le_bytes());
                hasher.update(part.as_bytes());
            }
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(digest.len() * 2);
            for byte in digest {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{byte:02x}");
            }
            fingerprints.insert(uses::game_loop_id(&item.name), hex);
        }
    }

    let internals_path = dir.join(INTERNALS);
    if internals_path.is_file() {
        let text = std::fs::read_to_string(&internals_path)
            .map_err(|e| format!("{}: {e}", internals_path.display()))?;
        let (_, body) = read::<Internals>(INTERNALS, &text)?;
        let mut by_path: BTreeMap<String, (BTreeSet<String>, String)> = BTreeMap::new();
        for item in body.internals {
            if item.shape_only || !item.cfg.is_empty() {
                continue;
            }
            fingerprints.insert(
                uses::game_internal_id(&item.kind, &item.path),
                item.hash.clone(),
            );
            let slot = by_path
                .entry(item.path)
                .or_insert_with(|| (BTreeSet::new(), item.hash.clone()));
            slot.0.insert(item.kind);
        }
        for (path, (kinds, hash)) in by_path {
            if kinds.len() == 1 {
                fingerprints.insert(uses::game_internal_id("any", &path), hash);
            }
        }
    }

    Ok(fingerprints)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Loops {
        loops: Vec<String>,
    }

    #[test]
    fn a_written_file_reads_back_with_its_build() {
        let build = Build {
            commit: "c".repeat(40),
        };
        let text = serde_json::to_string(&Document::new(
            &build,
            Loops {
                loops: vec!["tick".into()],
            },
        ))
        .unwrap();
        assert!(
            text.starts_with(r#"{"schema":1,"build":{"commit":"#),
            "{text}"
        );
        let (read_build, body) = read::<Loops>(LOOPS, &text).unwrap();
        assert_eq!(read_build, build);
        assert_eq!(body.loops, ["tick"]);
    }

    #[test]
    fn an_unknown_or_missing_schema_is_refused_by_name() {
        let commit = "c".repeat(40);
        let later = format!(r#"{{"schema":2,"build":{{"commit":"{commit}"}},"loops":[]}}"#);
        let error = read::<Loops>(LOOPS, &later).unwrap_err();
        assert!(
            error.contains("loops.json has build-data schema 2"),
            "{error}"
        );
        let error = read::<Loops>(LOOPS, r#"{"loops":[]}"#).unwrap_err();
        assert!(
            error.contains("loops.json has no build-data schema"),
            "{error}"
        );
        let error = read::<Loops>(LOOPS, "[]").unwrap_err();
        assert!(error.starts_with("loops.json: "), "{error}");
        let headless = r#"{"schema":1,"loops":[]}"#;
        assert!(
            read::<Loops>(LOOPS, headless)
                .unwrap_err()
                .contains("build")
        );
    }
}
