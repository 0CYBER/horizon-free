//! `cargo horizon-mod check <file>`: what the registry checks of a submission,
//! run anywhere: its kind's own checks (docs/modding/src/reference/registry-index.md), its signature
//! when given a key, its referenced original jars when listed, and for a `.hmod` whether it is
//! content only or WebAssembly code.
use horizon_mod_package::{
    index::{self, Facts, Kind},
    manifest::JarRef,
};
use horizon_port_pack::upgrade::RENAMED_FOLDERS;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Outcome of verifying one manifest `[[jar]]` reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JarStatus {
    /// Downloaded by SHA-512, bytes verified, identity matched, and all `take` prefixes resolved.
    Verified,
    /// Could not reach the lookup or download host; recorded as unchecked rather than failing.
    Unchecked(String),
}

/// Verification result for one manifest `[[jar]]` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarReport {
    pub jar: JarRef,
    pub status: JarStatus,
}

pub use horizon_port_pack::net::FetchError;

pub struct Report {
    pub kind: Kind,
    pub facts: Facts,
    pub sha256: String,
    pub size: u64,
    pub signed: bool,
    /// A `.hmod` with a `[wasm]` section: WebAssembly code, not content only.
    pub wasm: bool,
    /// What the file should fix but its check passes anyway, each a `warning: ...` line
    /// (such as its licence notice missing, or data folders renamed in 26.3).
    pub warnings: Vec<String>,
    /// Verification outcome for each manifest `[[jar]]` entry, in manifest order.
    pub jars: Vec<JarReport>,
}

impl Report {
    pub fn json(&self) -> Value {
        let requires: Vec<Value> = self
            .facts
            .requires
            .iter()
            .map(|r| json!({"id": r.id, "version": r.version, "sha256": r.sha256}))
            .collect();
        let mut report = json!({
            "kind": self.kind.name(),
            "id": self.facts.id,
            "version": self.facts.version,
            "api": self.facts.api,
            "side": self.facts.side,
            "capabilities": self.facts.capabilities,
            "game": self.facts.game,
            "requires": requires,
            "sha256": self.sha256,
            "size": self.size,
            "signed": self.signed,
            "wasm": self.wasm,
        });
        for (key, list) in [
            ("dependencies", &self.facts.dependencies),
            ("optional_dependencies", &self.facts.optional_dependencies),
        ] {
            if !list.is_empty() {
                report[key] = Value::Array(
                    list.iter()
                        .map(|r| json!({"id": r.id, "version": r.version}))
                        .collect(),
                );
            }
        }
        // Only a report with warnings grows the key: the shape above is the contract
        // `check <file> --json` has always printed.
        if !self.warnings.is_empty() {
            report["warnings"] = json!(self.warnings);
        }
        if !self.jars.is_empty() {
            let jars: Vec<Value> = self
                .jars
                .iter()
                .map(|j| {
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(j.jar.id()));
                    entry.insert("version".into(), json!(j.jar.version()));
                    entry.insert("sha512".into(), json!(j.jar.sha512()));
                    if let Some(url) = j.jar.url() {
                        entry.insert("url".into(), json!(url));
                    }
                    if let Some(take) = j.jar.take() {
                        entry.insert("take".into(), json!(take));
                    }
                    match &j.status {
                        JarStatus::Verified => {
                            entry.insert("status".into(), json!("verified"));
                        }
                        JarStatus::Unchecked(reason) => {
                            entry.insert("status".into(), json!("unchecked"));
                            entry.insert("reason".into(), json!(reason));
                        }
                    }
                    Value::Object(entry)
                })
                .collect();
            report["jars"] = Value::Array(jars);
        }
        report
    }

    pub fn text(&self) -> String {
        let f = &self.facts;
        let mut out = format!(
            "{} {} ({}",
            f.id.as_deref().unwrap_or("resource pack"),
            f.version.as_deref().unwrap_or(""),
            self.kind.name()
        );
        if let Some(side) = f.side {
            let side = serde_json::to_value(side).unwrap_or_default();
            out += &format!(", API {}, {}", f.api, side.as_str().unwrap_or("?"));
        } else if self.kind == Kind::Shader {
            out += &format!(", shader API {}", f.api);
        } else if !f.api.is_empty() {
            out += &format!(", format {}", f.api);
        }
        if let Some(game) = &f.game {
            out += &format!(", for {game}");
        }
        let signed = if self.signed {
            "signature verified"
        } else {
            "unsigned"
        };
        out += &format!(
            ")\n  {} bytes, SHA-256 {}, {signed}\n",
            self.size, self.sha256
        );
        for c in &f.capabilities {
            out += &format!("  may {}\n", c.describe());
        }
        for r in &f.requires {
            out += &format!("  needs {} {} ({})\n", r.id, r.version, &r.sha256[..12]);
        }
        for r in &f.dependencies {
            if r.version.is_empty() {
                out += &format!("  depends on {}\n", r.id);
            } else {
                out += &format!("  depends on {} {}\n", r.id, r.version);
            }
        }
        for r in &f.optional_dependencies {
            out += &format!("  optionally depends on {} {}\n", r.id, r.version);
        }
        for w in &self.warnings {
            out += &format!("  {w}\n");
        }
        for j in &self.jars {
            match &j.status {
                JarStatus::Verified => {
                    out += &format!(
                        "  jar {} {} ({}): verified\n",
                        j.jar.id(),
                        j.jar.version(),
                        &j.jar.sha512()[..12]
                    );
                }
                JarStatus::Unchecked(reason) => {
                    out += &format!(
                        "  jar {} {} ({}): unchecked ({reason})\n",
                        j.jar.id(),
                        j.jar.version(),
                        &j.jar.sha512()[..12]
                    );
                }
            }
        }
        if self.kind == Kind::NativeMod {
            out += "  native source: unsandboxed; not executed by the registry check. Compile and test against the exact pinned Horizon and Mixins revisions before review.\n";
        }
        if self.kind == Kind::Mod && self.wasm {
            out += "  WebAssembly code: runs sandboxed in the game, with time and memory limits; the registry check doesn't run it\n";
        } else if self.kind == Kind::Mod {
            out += "  no code: content only, nothing to run\n";
        }
        out
    }
}

/// One warning per `data/<ns>/<old>/` folder that 26.3 renamed, naming the folder 26.3 reads.
pub(crate) fn renamed_folder_warnings<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut counts: BTreeMap<(&'a str, &'static str, &'static str), usize> = BTreeMap::new();
    for path in paths {
        let Some(rest) = path.strip_prefix("data/") else {
            continue;
        };
        let Some((namespace, rest)) = rest.split_once('/') else {
            continue;
        };
        if namespace.is_empty() {
            continue;
        }
        for &(old, new) in RENAMED_FOLDERS {
            if let Some(after) = rest.strip_prefix(old)
                && after.starts_with('/')
                && after.len() > 1
            {
                *counts.entry((namespace, old, new)).or_default() += 1;
                break;
            }
        }
    }
    counts
        .into_iter()
        .map(|((ns, old, new), count)| {
            format!(
                "data/{ns}/{old}/: 26.3 does not read this folder, so its {count} file(s) are left out; 26.3 reads data/{ns}/{new}/, in 26.3's format"
            )
        })
        .collect()
}

/// The kind of a package, inspecting mod archives for their native manifest.
pub fn kind_of(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()? {
        "hmod" if index::native::holds(path) => Some(Kind::NativeMod),
        "hmod" => Some(Kind::Mod),
        "hpack" => Some(Kind::Modpack),
        "zip" => Some(horizon_mod_package::index::zip_kind(path)),
        "hshader" => Some(Kind::Shader),
        _ => None,
    }
}

/// Checks the file at `path` as `kind`; `key` and `signature` (the
/// `.minisig` text) check its signature.
pub fn check(
    path: &Path,
    kind: Kind,
    key: Option<&str>,
    signature: Option<&str>,
) -> Result<Report, String> {
    check_with(
        path,
        kind,
        key,
        signature,
        horizon_port_pack::modrinth::jar_urls,
        horizon_port_pack::fetch::download_jar_checked,
    )
}

/// [`check`] with injectable jar lookup and download functions.
pub fn check_with(
    path: &Path,
    kind: Kind,
    key: Option<&str>,
    signature: Option<&str>,
    lookup: impl FnMut(&[&JarRef]) -> Result<BTreeMap<String, String>, String>,
    download: impl FnMut(&str, &str, &JarRef, &Path) -> Result<(), FetchError>,
) -> Result<Report, String> {
    let size = fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size > index::MAX_FILE {
        return Err(format!("over {} MiB", index::MAX_FILE >> 20));
    }
    index::open(&kind)?;
    let facts = index::inspect(&kind, path)?;
    let signed = match (key, signature) {
        (Some(key), Some(sig)) => {
            index::verify_signature(key, sig, path)?;
            true
        }
        (None, None) => false,
        _ => return Err("--key and --signature go together".into()),
    };
    // Renamed-folder warnings join the licence warning in `warnings`, each a
    // `warning: ...` line (the licence warning arrives already prefixed).
    let (wasm, mut warnings) = match kind {
        Kind::Mod => {
            let package = horizon_mod_package::Package::read(path)?;
            let content = horizon_mod_package::Content::read(path, &package.manifest)?;
            (
                package.manifest.wasm.is_some(),
                renamed_folder_warnings(content.files.iter().map(String::as_str))
                    .into_iter()
                    .map(|warning| format!("warning: {warning}"))
                    .collect(),
            )
        }
        Kind::NativeMod => {
            let bundle = index::native::Bundle::read(path)?;
            (
                false,
                renamed_folder_warnings(bundle.files.keys().map(String::as_str))
                    .into_iter()
                    .map(|warning| format!("warning: {warning}"))
                    .collect(),
            )
        }
        _ => (false, Vec::new()),
    };
    // A warning, never an error: a permissive licence's notice missing from the bundle
    // (horizon-rust/horizon-mods#219) is for a reviewer to ask for, not a refusal.
    if let Some(warning) = index::license_notice_warning(&facts.license, path) {
        warnings.push(warning);
    }
    let jars = verify_jars(&facts.jars, lookup, download)?;
    Ok(Report {
        kind,
        facts,
        sha256: index::sha256_file(path)?,
        size,
        signed,
        wasm,
        warnings,
        jars,
    })
}

/// Scratch directory cleaned up when dropped.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir();
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("horizon-check-jars-{}-{n}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Err("could not create temporary directory for jar verification".into())
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn verify_jars(
    jars: &[JarRef],
    mut lookup: impl FnMut(&[&JarRef]) -> Result<BTreeMap<String, String>, String>,
    mut download: impl FnMut(&str, &str, &JarRef, &Path) -> Result<(), FetchError>,
) -> Result<Vec<JarReport>, String> {
    if jars.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = HashSet::new();
    let unpinned: Vec<&JarRef> = jars
        .iter()
        .filter(|jar| jar.url().is_none() && seen.insert(jar.sha512()))
        .collect();
    let lookup_result = if unpinned.is_empty() {
        Ok(BTreeMap::new())
    } else {
        lookup(&unpinned)
    };

    let mut scratch: Option<ScratchDir> = None;
    let mut fetched: BTreeMap<(String, String), Result<PathBuf, String>> = BTreeMap::new();
    let mut reports = Vec::with_capacity(jars.len());

    for jar in jars {
        let short = &jar.sha512()[..12];
        let (url, host) = match jar.url() {
            Some(pinned) => {
                let host = horizon_port_pack::net::host_of(pinned).ok_or_else(|| {
                    format!(
                        "jar {} {} ({short}): pinned address has no host",
                        jar.id(),
                        jar.version(),
                    )
                })?;
                (pinned, host)
            }
            None => {
                let urls = match &lookup_result {
                    Ok(urls) => urls,
                    Err(reason) => {
                        reports.push(JarReport {
                            jar: jar.clone(),
                            status: JarStatus::Unchecked(reason.clone()),
                        });
                        continue;
                    }
                };
                let Some(url) = urls.get(jar.sha512()).or_else(|| {
                    urls.iter()
                        .find(|(hash, _)| hash.eq_ignore_ascii_case(jar.sha512()))
                        .map(|(_, url)| url)
                }) else {
                    return Err(format!(
                        "jar {} {} ({short}): not found by SHA-512",
                        jar.id(),
                        jar.version(),
                    ));
                };
                (url.as_str(), horizon_port_pack::fetch::CDN_HOST)
            }
        };

        let key = (jar.sha512().to_owned(), url.to_owned());
        let cached = if let Some(existing) = fetched.get(&key) {
            existing.clone()
        } else {
            let scratch_dir = match &scratch {
                Some(dir) => &dir.0,
                None => &scratch.insert(ScratchDir::create()?).0,
            };
            let dest = jar.cache_path(scratch_dir);
            match download(url, host, jar, &dest) {
                Ok(()) => {
                    let file = fs::File::open(&dest).map_err(|e| {
                        format!(
                            "jar {} {} ({short}): {}: {e}",
                            jar.id(),
                            jar.version(),
                            dest.display()
                        )
                    })?;
                    let hash =
                        horizon_port_pack::fetch::hash_reader::<sha2::Sha512>(file, io::sink())
                            .map_err(|e| {
                                format!("jar {} {} ({short}): {e}", jar.id(), jar.version())
                            })?;
                    let actual = format!("{hash:x}");
                    if actual != jar.sha512() {
                        return Err(format!(
                            "jar {} {} ({short}): SHA-512 mismatch (got {actual}, expected {})",
                            jar.id(),
                            jar.version(),
                            jar.sha512(),
                        ));
                    }
                    fetched.insert(key, Ok(dest.clone()));
                    Ok(dest)
                }
                Err(FetchError::Failed(reason)) => {
                    return Err(format!(
                        "jar {} {} ({short}): {reason}",
                        jar.id(),
                        jar.version(),
                    ));
                }
                Err(FetchError::Unavailable(reason)) => {
                    fetched.insert(key, Err(reason.clone()));
                    Err(reason)
                }
            }
        };

        let jar_path = match cached {
            Ok(path) => path,
            Err(reason) => {
                reports.push(JarReport {
                    jar: jar.clone(),
                    status: JarStatus::Unchecked(reason),
                });
                continue;
            }
        };

        let identity = horizon_port_pack::jar::read_identity(&jar_path)
            .map_err(|e| format!("jar {} {} ({short}): {e}", jar.id(), jar.version()))?;
        if identity.id != jar.id() || identity.version != jar.version() {
            return Err(format!(
                "jar {} {} ({short}): jar metadata identifies {} {}",
                jar.id(),
                jar.version(),
                identity.id,
                identity.version,
            ));
        }

        if let Some(take) = jar.take() {
            let names = crate::jar::jar_names(&jar_path)?;
            for entry in take {
                let only = jar.clone().with_take(vec![entry.clone()])?;
                if !names.iter().any(|name| only.takes(name)) {
                    return Err(format!(
                        "jar {} {} ({short}): take entry {entry:?} matches no file in the jar",
                        jar.id(),
                        jar.version(),
                    ));
                }
            }
        }

        reports.push(JarReport {
            jar: jar.clone(),
            status: JarStatus::Verified,
        });
    }

    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../horizon-mod-package/tests/index")
            .join(name)
    }

    #[test]
    fn checks_each_kind_its_own_way() {
        let pack = fixture("cozy-1.0.0.hpack");
        let report = check(&pack, kind_of(&pack).unwrap(), None, None).unwrap();
        assert_eq!(report.facts.requires[0].id, "coords_hud");
        assert!(
            report
                .text()
                .contains("cozy 1.0.0 (modpack, format 1, for 26.4.1)")
        );
        // A signed content mod passes; a bad signature is still refused.
        let hmod = fixture("coords_hud-0.1.0.hmod");
        let key = std::fs::read_to_string(fixture("test.pub")).unwrap();
        let sig = std::fs::read_to_string(fixture("coords_hud-0.1.0.hmod.minisig")).unwrap();
        let key = key.lines().last().unwrap();
        let report = check(&hmod, Kind::Mod, Some(key), Some(&sig)).unwrap();
        assert!(report.signed);
        assert!(!report.wasm);
        assert!(report.text().contains("no code: content only"));
        assert_eq!(report.json()["wasm"], false);
        let e = check(
            &hmod,
            Kind::Mod,
            Some(key),
            Some("untrusted comment: x\nRUQ=\n"),
        )
        .err()
        .unwrap();
        assert!(e.contains("signature"), "{e}");
        let e = check(&pack, Kind::Shader, None, None).err().unwrap();
        assert!(e.contains("horizon-shaders.toml"), "{e}");
        assert!(check(&pack, Kind::Mod, None, None).is_err());
    }

    #[test]
    fn check_reports_optional_libraries_separately() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overlay.hmod");
        let text = "id='overlay'\nname='Overlay'\nversion='1'\napi='0.2'\n\
            capabilities=['registries']\n[dependencies]\nextra={version='^2',optional=true}\n";
        let bytes = horizon_mod_package::Package::write_files(text, &[]).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let report = check(&path, Kind::Mod, None, None).unwrap();
        let fields = report.json();
        assert_eq!(
            fields["optional_dependencies"],
            json!([{"id":"extra","version":"^2"}])
        );
        assert!(fields.get("dependencies").is_none());
        assert!(report.text().contains("optionally depends on extra ^2"));
    }

    #[test]
    fn a_wasm_mod_is_reported_as_code() {
        use horizon_mod_package::{Package, manifest::sha512_of};
        // A minimal valid shared member: a `dylink.0` section and the three guest exports.
        let module = wat::parse_str(
            r#"(module (@custom "dylink.0" "\01\04\00\00\00\00")
                (func (export "horizon_layout")) (func (export "horizon_in")) (func (export "horizon_hook")))"#,
        )
        .unwrap();
        let manifest = format!(
            "id = \"wasm_hello\"\nname = \"Wasm hello\"\nversion = \"0.1.0\"\napi = \"0.2\"\n\
             capabilities = [\"registries\"]\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\nbuilt_with = \"test\"\n",
            sha512_of(&module)
        );
        let dir = tempfile::tempdir().unwrap();
        let hmod = dir.path().join("wasm_hello-0.1.0.hmod");
        std::fs::write(
            &hmod,
            Package::write_files(&manifest, &[("mod.wasm", &module)]).unwrap(),
        )
        .unwrap();
        let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
        assert!(report.wasm);
        let text = report.text();
        assert!(text.contains("WebAssembly code: runs sandboxed"), "{text}");
        assert!(!text.contains("no code"), "{text}");
        assert_eq!(report.json()["wasm"], true);
    }

    #[test]
    fn files_in_a_folder_26_3_renamed_are_named_once_per_folder() {
        let warnings = renamed_folder_warnings([
            "data/b/worldgen/configured_feature/ore.json",
            "data/b/worldgen/configured_feature/nested/tree.json",
            "data/b/worldgen/configured_carver/cave.json",
            "data/b/worldgen/feature/already_26_3.json",
            "data/b/worldgen/carver/already_26_3.json",
            "data/b/worldgen/configured_feature_extra/not_renamed.json",
            "assets/b/worldgen/configured_feature/ignored.json",
        ]);
        assert_eq!(
            warnings,
            vec![
                "data/b/worldgen/configured_carver/: 26.3 does not read this folder, so its 1 file(s) are left out; 26.3 reads data/b/worldgen/carver/, in 26.3's format",
                "data/b/worldgen/configured_feature/: 26.3 does not read this folder, so its 2 file(s) are left out; 26.3 reads data/b/worldgen/feature/, in 26.3's format",
            ]
        );
    }

    #[test]
    fn check_warns_without_refusing_when_mod_uses_renamed_data_folders() {
        use horizon_mod_package::Package;
        let manifest = "id = \"old_worldgen\"\nname = \"Old Worldgen\"\nversion = \"0.1.0\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n";
        let dir = tempfile::tempdir().unwrap();
        let hmod = dir.path().join("old_worldgen-0.1.0.hmod");
        std::fs::write(
            &hmod,
            Package::write_files(
                manifest,
                &[
                    (
                        "data/old_worldgen/worldgen/configured_feature/a.json",
                        b"{}",
                    ),
                    (
                        "data/old_worldgen/worldgen/configured_feature/b.json",
                        b"{}",
                    ),
                    ("data/old_worldgen/worldgen/configured_carver/c.json", b"{}"),
                ],
            )
            .unwrap(),
        )
        .unwrap();
        let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
        assert_eq!(report.warnings.len(), 2);
        let text = report.text();
        assert!(
            text.contains(
                "warning: data/old_worldgen/worldgen/configured_carver/: 26.3 does not read this folder, so its 1 file(s) are left out; 26.3 reads data/old_worldgen/worldgen/carver/, in 26.3's format"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "warning: data/old_worldgen/worldgen/configured_feature/: 26.3 does not read this folder, so its 2 file(s) are left out; 26.3 reads data/old_worldgen/worldgen/feature/, in 26.3's format"
            ),
            "{text}"
        );
        assert_eq!(report.json()["warnings"], json!(report.warnings));
    }

    /// A native `.hmod` of `notice_mod` under `license`, with `source` as its only code
    /// file and `extras` beside it.
    fn native_hmod(
        dir: &Path,
        name: &str,
        license: &str,
        source: &str,
        extras: &[(&str, &str)],
    ) -> std::path::PathBuf {
        use horizon_mod_package::Package;
        let pin = "a".repeat(40);
        let manifest = format!(
            "id = \"notice_mod\"\nname = \"Notice Mod\"\nversion = \"0.1.0\"\n\
             license = \"{license}\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n\
             [native]\ngame = \"26.3\"\nhorizon = \"{pin}\"\nmixins = \"{pin}\"\n"
        );
        let cargo = b"[package]\nname = 'notice_mod'\nversion = '0.1.0'\n\
                      [dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }\n";
        let mut files: Vec<(&str, &[u8])> =
            vec![("Cargo.toml", cargo), ("src/lib.rs", source.as_bytes())];
        files.extend(extras.iter().map(|(n, t)| (*n, t.as_bytes())));
        let path = dir.join(name);
        std::fs::write(&path, Package::write_files(&manifest, &files).unwrap()).unwrap();
        path
    }

    fn make_jar_bytes(id: &str, version: &str, entries: &[(&str, &[u8])]) -> (Vec<u8>, String) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("fabric.mod.json", options).unwrap();
        write!(
            zip,
            r#"{{"schemaVersion":1,"id":"{id}","version":"{version}"}}"#
        )
        .unwrap();
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let sha512 = horizon_mod_package::manifest::sha512_of(&bytes);
        (bytes, sha512)
    }

    fn write_mod_with_jar(
        dir: &Path,
        native: bool,
        jar_id: &str,
        jar_version: &str,
        sha512: &str,
        take: Option<&[&str]>,
    ) -> PathBuf {
        use horizon_mod_package::Package;
        let pin = "0123456789abcdef0123456789abcdef01234567";
        let mut manifest = String::from(
            "id = 'port_demo'\nname = 'Port Demo'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n",
        );
        if native {
            manifest += &format!("[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n");
        }
        manifest +=
            &format!("[[jar]]\nid = '{jar_id}'\nversion = '{jar_version}'\nsha512 = '{sha512}'\n");
        if let Some(take) = take {
            let list: Vec<String> = take.iter().map(|t| format!("'{t}'")).collect();
            manifest += &format!("take = [{}]\n", list.join(", "));
        }
        let files: Vec<(&str, &[u8])> = if native {
            vec![
                (
                    "Cargo.toml",
                    b"[package]\nname = 'port_demo'\nversion = '0.1.0'\n\
                      [dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }\n",
                ),
                ("src/lib.rs", b""),
            ]
        } else {
            vec![]
        };
        let path = dir.join(if native {
            "port_demo_native.hmod"
        } else {
            "port_demo.hmod"
        });
        fs::write(&path, Package::write_files(&manifest, &files).unwrap()).unwrap();
        path
    }

    #[test]
    fn a_permissive_mod_without_its_notice_warns_but_passes() {
        let dir = tempfile::tempdir().unwrap();
        for licence in ["MIT", "MIT OR Apache-2.0"] {
            let hmod = native_hmod(dir.path(), "bare.hmod", licence, "pub fn hook() {}\n", &[]);
            let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
            assert_eq!(report.warnings.len(), 1, "{licence}");
            assert!(report.warnings[0].contains("warning"), "{licence}");
            assert!(report.warnings[0].contains(licence), "{licence}");
            assert!(report.text().contains("warning:"), "{}", report.text());
            assert!(
                report.json()["warnings"][0]
                    .as_str()
                    .unwrap()
                    .contains(licence),
                "{licence}"
            );
        }
        // A copyleft licence asks for no such warning, and the JSON keeps its old shape.
        let hmod = native_hmod(
            dir.path(),
            "copyleft.hmod",
            "GPL-3.0-only",
            "pub fn hook() {}\n",
            &[],
        );
        let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.json().get("warnings").is_none());
    }

    #[test]
    fn a_notice_in_the_bundle_silences_the_warning() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["LICENSE", "LICENSE.md", "COPYING", "NOTICE.txt"] {
            let hmod = native_hmod(
                dir.path(),
                "noticed.hmod",
                "MIT",
                "pub fn hook() {}\n",
                &[(name, "MIT License\n\nCopyright (c) 2026 Acme\n")],
            );
            let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
            assert!(report.warnings.is_empty(), "{name}: {:?}", report.warnings);
            assert!(!report.text().contains("warning:"), "{name}");
        }
        // The full notice in a source file's header counts instead of a notice file.
        let source = "// Copyright (c) 2026 Acme\n\
                      // Permission is hereby granted, free of charge, to any person obtaining a copy of this software\n\
                      pub fn hook() {}\n";
        let hmod = native_hmod(dir.path(), "header.hmod", "MIT", source, &[]);
        let report = check(&hmod, kind_of(&hmod).unwrap(), None, None).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn jar_ref_matching_sha512_identity_and_take_passes_and_reports_verified() {
        let dir = tempfile::tempdir().unwrap();
        let (jar_bytes, sha512) = make_jar_bytes(
            "create",
            "1.0.0",
            &[("assets/create/lang/en_us.json", b"{}")],
        );
        for native in [false, true] {
            let hmod = write_mod_with_jar(
                dir.path(),
                native,
                "create",
                "1.0.0",
                &sha512,
                Some(&["assets/create"]),
            );
            let url = "https://cdn.modrinth.com/data/create/1.0.0.jar";
            let report = check_with(
                &hmod,
                kind_of(&hmod).unwrap(),
                None,
                None,
                |jars| {
                    assert_eq!(jars.len(), 1);
                    assert_eq!(jars[0].sha512(), sha512);
                    Ok(BTreeMap::from([(sha512.clone(), url.to_owned())]))
                },
                |got_url, got_host, jar, dest| {
                    assert_eq!(got_url, url);
                    assert_eq!(got_host, horizon_port_pack::fetch::CDN_HOST);
                    assert_eq!(jar.sha512(), sha512);
                    fs::write(dest, &jar_bytes).map_err(|e| FetchError::Failed(e.to_string()))
                },
            )
            .unwrap();
            assert_eq!(report.facts.jars.len(), 1);
            assert_eq!(report.jars.len(), 1);
            assert_eq!(report.jars[0].status, JarStatus::Verified);
            let text = report.text();
            assert!(
                text.contains(&format!("jar create 1.0.0 ({}): verified", &sha512[..12])),
                "{text}"
            );
            assert_eq!(
                report.json()["jars"],
                json!([{
                    "id": "create",
                    "version": "1.0.0",
                    "sha512": sha512,
                    "take": ["assets/create"],
                    "status": "verified"
                }])
            );
        }
    }

    #[test]
    fn jar_ref_fails_on_hash_mismatch_not_found_identity_mismatch_or_missing_take() {
        let dir = tempfile::tempdir().unwrap();
        let (jar_bytes, sha512) = make_jar_bytes(
            "create",
            "1.0.0",
            &[("assets/create/lang/en_us.json", b"{}")],
        );
        let hmod = write_mod_with_jar(
            dir.path(),
            false,
            "create",
            "1.0.0",
            &sha512,
            Some(&["assets/create"]),
        );
        let url = "https://cdn.modrinth.com/data/create/1.0.0.jar";

        // Fetched bytes differ from pinned sha512.
        let err = check_with(
            &hmod,
            Kind::Mod,
            None,
            None,
            |_| Ok(BTreeMap::from([(sha512.clone(), url.to_owned())])),
            |_, _, _, dest| {
                fs::write(dest, b"tampered").map_err(|e| FetchError::Failed(e.to_string()))
            },
        )
        .err()
        .unwrap();
        assert!(err.contains("SHA-512 mismatch"), "{err}");

        // Hash not found on lookup host.
        let err = check_with(
            &hmod,
            Kind::Mod,
            None,
            None,
            |_| Ok(BTreeMap::new()),
            |_, _, _, _| unreachable!("download should not run when hash is absent"),
        )
        .err()
        .unwrap();
        assert!(err.contains("not found by SHA-512"), "{err}");

        // Jar metadata identity differs from manifest id/version.
        let (other_bytes, other_sha512) = make_jar_bytes(
            "other_mod",
            "2.0.0",
            &[("assets/create/lang/en_us.json", b"{}")],
        );
        let wrong_id_hmod = write_mod_with_jar(
            dir.path(),
            false,
            "create",
            "1.0.0",
            &other_sha512,
            Some(&["assets/create"]),
        );
        let err = check_with(
            &wrong_id_hmod,
            Kind::Mod,
            None,
            None,
            |_| Ok(BTreeMap::from([(other_sha512.clone(), url.to_owned())])),
            |_, _, _, dest| {
                fs::write(dest, &other_bytes).map_err(|e| FetchError::Failed(e.to_string()))
            },
        )
        .err()
        .unwrap();
        assert!(
            err.contains("jar metadata identifies other_mod 2.0.0"),
            "{err}"
        );

        // Taken prefix matches no file in the jar.
        let missing_take_hmod = write_mod_with_jar(
            dir.path(),
            false,
            "create",
            "1.0.0",
            &sha512,
            Some(&["assets/create", "data/create/recipe"]),
        );
        let err = check_with(
            &missing_take_hmod,
            Kind::Mod,
            None,
            None,
            |_| Ok(BTreeMap::from([(sha512.clone(), url.to_owned())])),
            |_, _, _, dest| {
                fs::write(dest, &jar_bytes).map_err(|e| FetchError::Failed(e.to_string()))
            },
        )
        .err()
        .unwrap();
        assert!(
            err.contains("take entry \"data/create/recipe\" matches no file in the jar"),
            "{err}"
        );
    }

    #[test]
    fn jar_ref_reports_unchecked_on_lookup_or_download_network_outage() {
        let dir = tempfile::tempdir().unwrap();
        let (_, sha512) = make_jar_bytes(
            "create",
            "1.0.0",
            &[("assets/create/lang/en_us.json", b"{}")],
        );
        let hmod = write_mod_with_jar(
            dir.path(),
            false,
            "create",
            "1.0.0",
            &sha512,
            Some(&["assets/create"]),
        );

        // Lookup network outage -> unchecked, not failed.
        let report = check_with(
            &hmod,
            Kind::Mod,
            None,
            None,
            |_| Err("api.modrinth.com: dns error".into()),
            |_, _, _, _| unreachable!("download should not run when lookup fails"),
        )
        .unwrap();
        assert_eq!(
            report.jars[0].status,
            JarStatus::Unchecked("api.modrinth.com: dns error".into())
        );
        let text = report.text();
        assert!(
            text.contains(&format!(
                "jar create 1.0.0 ({}): unchecked (api.modrinth.com: dns error)",
                &sha512[..12]
            )),
            "{text}"
        );
        assert_eq!(
            report.json()["jars"],
            json!([{
                "id": "create",
                "version": "1.0.0",
                "sha512": sha512,
                "take": ["assets/create"],
                "status": "unchecked",
                "reason": "api.modrinth.com: dns error"
            }])
        );

        // Download host outage -> unchecked, not failed.
        let report = check_with(
            &hmod,
            Kind::Mod,
            None,
            None,
            |_| {
                Ok(BTreeMap::from([(
                    sha512.clone(),
                    "https://cdn.modrinth.com/data/create/1.0.0.jar".into(),
                )]))
            },
            |_, _, _, _| Err(FetchError::Unavailable("cdn.modrinth.com: 503".into())),
        )
        .unwrap();
        assert_eq!(
            report.jars[0].status,
            JarStatus::Unchecked("cdn.modrinth.com: 503".into())
        );
    }

    #[test]
    fn url_pinned_jar_downloads_from_pinned_host_without_modrinth_lookup() {
        use horizon_mod_package::Package;
        let dir = tempfile::tempdir().unwrap();
        let (cf_bytes, cf_sha512) = make_jar_bytes(
            "original_mod",
            "6.0.10",
            &[("assets/original_mod/lang/en_us.json", b"{}")],
        );
        let pinned_url = "https://edge.forgecdn.net/files/1234/567/original_mod-6.0.10.jar";
        let manifest = format!(
            "id = 'port_cf'\nname = 'Port CF'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [[jar]]\nid = 'original_mod'\nversion = '6.0.10'\nsha512 = '{cf_sha512}'\n\
             url = '{pinned_url}'\ntake = ['assets/original_mod']\n"
        );
        let hmod = dir.path().join("port_cf.hmod");
        fs::write(&hmod, Package::write_files(&manifest, &[]).unwrap()).unwrap();

        let report = check_with(
            &hmod,
            Kind::Mod,
            None,
            None,
            |_| unreachable!("Modrinth lookup must not run for URL-pinned jars"),
            |got_url, got_host, jar, dest| {
                assert_eq!(got_url, pinned_url);
                assert_eq!(got_host, "edge.forgecdn.net");
                assert_eq!(jar.sha512(), cf_sha512);
                fs::write(dest, &cf_bytes).map_err(|e| FetchError::Failed(e.to_string()))
            },
        )
        .unwrap();
        assert_eq!(report.jars.len(), 1);
        assert_eq!(report.jars[0].status, JarStatus::Verified);
        assert_eq!(
            report.json()["jars"],
            json!([{
                "id": "original_mod",
                "version": "6.0.10",
                "sha512": cf_sha512,
                "url": pinned_url,
                "take": ["assets/original_mod"],
                "status": "verified"
            }])
        );

        // Mixed manifest: a Modrinth outage leaves the unpinned jar unchecked while still
        // verifying the URL-pinned jar from its pinned host.
        let (_, mr_sha512) = make_jar_bytes("mr_mod", "1.0.0", &[]);
        let mixed_manifest = format!(
            "id = 'port_mixed'\nname = 'Port Mixed'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [[jar]]\nid = 'original_mod'\nversion = '6.0.10'\nsha512 = '{cf_sha512}'\n\
             url = '{pinned_url}'\ntake = ['assets/original_mod']\n\
             [[jar]]\nid = 'mr_mod'\nversion = '1.0.0'\nsha512 = '{mr_sha512}'\n"
        );
        let mixed_hmod = dir.path().join("port_mixed.hmod");
        fs::write(
            &mixed_hmod,
            Package::write_files(&mixed_manifest, &[]).unwrap(),
        )
        .unwrap();

        let report = check_with(
            &mixed_hmod,
            Kind::Mod,
            None,
            None,
            |jars| {
                assert_eq!(jars.len(), 1);
                assert_eq!(jars[0].sha512(), mr_sha512);
                Err("api.modrinth.com: offline".into())
            },
            |got_url, got_host, _, dest| {
                assert_eq!(got_url, pinned_url);
                assert_eq!(got_host, "edge.forgecdn.net");
                fs::write(dest, &cf_bytes).map_err(|e| FetchError::Failed(e.to_string()))
            },
        )
        .unwrap();
        assert_eq!(report.jars.len(), 2);
        assert_eq!(report.jars[0].status, JarStatus::Verified);
        assert_eq!(
            report.jars[1].status,
            JarStatus::Unchecked("api.modrinth.com: offline".into())
        );
    }
}
