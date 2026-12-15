//! `cargo horizon-mod check <file>`: what the registry checks of a submission,
//! run anywhere: its kind's own checks (docs/modding/src/reference/registry-index.md), its signature
//! when given a key, and for a `.hmod` whether it is content only or WebAssembly code.
use horizon_mod_package::index::{self, Facts, Kind};
use horizon_port_pack::upgrade::RENAMED_FOLDERS;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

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
        // Only a report with warnings grows the key: the shape above is the contract
        // `check <file> --json` has always printed.
        if !self.warnings.is_empty() {
            report["warnings"] = json!(self.warnings);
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
        for w in &self.warnings {
            out += &format!("  {w}\n");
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
    let size = std::fs::metadata(path)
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
    Ok(Report {
        kind,
        facts,
        sha256: index::sha256_file(path)?,
        size,
        signed,
        wasm,
        warnings,
    })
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
                .contains("cozy 1.0.0 (modpack, format 1, for 26.3)")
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
}
