//! `.hpack`, a Horizon modpack (docs/modding/src/reference/registry-index.md): registry mods
//! played together as a profile. A zip holding `horizon-modpack.toml`, which
//! names each mod by id, version and SHA-256 (the files themselves come from
//! the registry), and optionally `overrides/`: settings and resource packs
//! copied into the profile's game folder.
use crate::manifest::STORAGE_DIR;
use serde::Deserialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// The manifest's file name in a `.hpack`.
pub const MANIFEST: &str = "horizon-modpack.toml";
/// The manifest formats this build reads.
pub const FORMAT: u32 = 1;
const OVERRIDES: &str = "overrides/";
/// Bytes per override file and in all, unpacked.
const MAX_OVERRIDE: u64 = 64 << 20;
const MAX_OVERRIDES: u64 = 256 << 20;
/// The settings files an override may replace.
const SETTINGS: [&str; 3] = ["options.txt", "horizon-graphics.txt", "horizon-extras.txt"];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    /// `[a-z0-9_]{1,64}`: its profile's folder.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// The Minecraft version it is for.
    pub game: String,
    #[serde(default)]
    pub mods: Vec<PackMod>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackMod {
    pub id: String,
    pub version: String,
    pub sha256: String,
    /// Turned on in the profile (`horizon-mods.txt`).
    #[serde(default = "on")]
    pub on: bool,
}

fn on() -> bool {
    true
}

#[cfg(feature = "index")]
impl PackMod {
    pub fn requirement(&self) -> crate::index::Requirement {
        crate::index::Requirement {
            id: self.id.clone(),
            version: self.version.clone(),
            sha256: self.sha256.clone(),
        }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let m: Manifest = toml::from_str(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
        if m.format != FORMAT {
            return Err(format!(
                "{MANIFEST}: format {}; this Horizon reads {FORMAT}",
                m.format
            ));
        }
        let id_ok = |id: &str| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        };
        if !id_ok(&m.id) {
            return Err(format!(
                "{MANIFEST}: id {:?} is not [a-z0-9_]{{1,64}}",
                m.id
            ));
        }
        for (i, pm) in m.mods.iter().enumerate() {
            let hex = pm.sha256.len() == 64
                && pm
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !id_ok(&pm.id) || !hex || pm.version.is_empty() {
                return Err(format!(
                    "{MANIFEST}: mod {:?} needs an id, a version and a lowercase hex sha256",
                    pm.id
                ));
            }
            if m.mods[..i].iter().any(|other| other.id == pm.id) {
                return Err(format!("{MANIFEST}: mod {} is listed twice", pm.id));
            }
        }
        Ok(m)
    }
}

/// A `.hpack` as read from disk: its manifest and its override files, by
/// path under `overrides/`.
#[derive(Debug)]
pub struct Modpack {
    pub manifest: Manifest,
    pub overrides: Vec<String>,
}

impl Modpack {
    pub fn read(path: &Path) -> Result<Modpack, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let entry = zip
            .by_name(MANIFEST)
            .map_err(|_| format!("{MANIFEST}: missing"))?;
        let text = crate::manifest::read_bounded_text(entry, MANIFEST, 1 << 20)?;
        let manifest = Manifest::parse(&text)?;
        if zip.has_duplicate_names() {
            return Err("a modpack holds duplicate entries".to_owned());
        }
        let (mut overrides, mut total) = (Vec::new(), 0u64);
        let mut seen = std::collections::HashSet::new();
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            if name == MANIFEST || entry.is_dir() {
                continue;
            }
            let Some(rest) = name.strip_prefix(OVERRIDES) else {
                return Err(format!(
                    "{name}: a modpack holds only {MANIFEST} and overrides/"
                ));
            };
            check_override(rest, &manifest)?;
            if !seen.insert(rest.to_ascii_lowercase()) {
                return Err(format!("{OVERRIDES}{rest}: listed twice"));
            }
            if entry.size() > MAX_OVERRIDE {
                return Err(format!("{name} is over {} MiB", MAX_OVERRIDE >> 20));
            }
            total += entry.size();
            overrides.push(rest.to_owned());
        }
        if total > MAX_OVERRIDES {
            return Err(format!("overrides are over {} MiB", MAX_OVERRIDES >> 20));
        }
        overrides.sort();
        Ok(Modpack {
            manifest,
            overrides,
        })
    }

    /// Writes the overrides of the pack at `path` into the folder `home`,
    /// each checked again. A file already there is never written over: it
    /// refuses the pack, and what was written of it goes again, so nothing
    /// it didn't write is touched.
    pub fn extract_overrides(path: &Path, home: &Path) -> Result<Vec<PathBuf>, String> {
        Self::extract_overrides_with_limits(path, home, MAX_OVERRIDE, MAX_OVERRIDES)
    }

    fn extract_overrides_with_limits(
        path: &Path,
        home: &Path,
        max_override: u64,
        max_overrides: u64,
    ) -> Result<Vec<PathBuf>, String> {
        let pack = Modpack::read(path)?;
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let mut written = Vec::new();
        let mut total = 0u64;
        for name in &pack.overrides {
            // A zip's declared sizes are the pack's own claim, so the limits
            // are counted again on the bytes actually inflated.
            let result = Self::extract_one(
                &mut zip,
                name,
                home,
                &mut total,
                max_override,
                max_overrides,
            );
            match result {
                Ok(target) => written.push(target),
                Err(e) => {
                    for target in &written {
                        let _ = std::fs::remove_file(target);
                    }
                    return Err(e);
                }
            }
        }
        Ok(written)
    }

    fn extract_one(
        zip: &mut zip::ZipArchive<std::fs::File>,
        name: &str,
        home: &Path,
        total: &mut u64,
        max_override: u64,
        max_overrides: u64,
    ) -> Result<PathBuf, String> {
        let mut entry = zip
            .by_name(&format!("{OVERRIDES}{name}"))
            .map_err(|e| format!("{name}: {e}"))?;
        let target = home.join(name);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        let copied = std::io::copy(&mut (&mut entry).take(max_override + 1), &mut out);
        // Close the file handle before removing it on failure (required on Windows).
        drop(out);
        let copied = match copied {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&target);
                return Err(format!("{}: {e}", target.display()));
            }
        };
        *total = total.saturating_add(copied);
        if copied > max_override || *total > max_overrides {
            let _ = std::fs::remove_file(&target);
            return Err(if copied > max_override {
                format!("{name} is over {} MiB", MAX_OVERRIDE >> 20)
            } else {
                format!("overrides are over {} MiB", MAX_OVERRIDES >> 20)
            });
        }
        Ok(target)
    }
}

/// An override's path under `overrides/`: a settings file, a resource pack
/// zip, or the stored settings of one of the pack's mods. Plain parts only.
fn check_override(path: &str, manifest: &Manifest) -> Result<(), String> {
    let bad = || {
        format!(
            "overrides/{path}: only {}, resourcepacks/<name>.zip and horizon-mods/{STORAGE_DIR}/<a listed mod>/ may be overridden",
            SETTINGS.join(", ")
        )
    };
    let parts: Vec<&str> = path.split('/').collect();
    let plain = |p: &&str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+ ".contains(&b))
    };
    let ok = match parts.as_slice() {
        [file] => SETTINGS.contains(file),
        ["resourcepacks", name] => plain(name) && name.ends_with(".zip"),
        ["horizon-mods", dir, id, rest @ ..] => {
            *dir == STORAGE_DIR
                && manifest.mods.iter().any(|m| m.id == *id)
                && !rest.is_empty()
                && rest.iter().all(plain)
        }
        _ => false,
    };
    if ok { Ok(()) } else { Err(bad()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const PACK: &str = r#"
format = 1
id = "cozy"
name = "Cozy"
version = "1.0.0"
game = "26.3"
[[mods]]
id = "coords_hud"
version = "0.1.0"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
"#;

    fn write_pack(dir: &Path, manifest: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("cozy.hpack");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-hpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_a_manifest_instead_of_dropping_a_trailing_mod() {
        let dir = tempfile::tempdir().unwrap();
        let mut text = PACK.to_owned();
        text.push_str(&" ".repeat((1 << 20) - text.len()));
        let path = write_pack(dir.path(), &text, &[]);
        assert_eq!(Modpack::read(&path).unwrap().manifest.mods.len(), 1);

        text.push_str(&format!(
            "\n[[mods]]\nid = 'other'\nversion = '1'\nsha256 = '{}'\n",
            "a".repeat(64)
        ));
        let path = write_pack(dir.path(), &text, &[]);
        let error = Modpack::read(&path).unwrap_err();
        assert!(
            error.contains(MANIFEST) && error.contains("over"),
            "{error}"
        );
    }

    #[test]
    fn reads_a_pack_and_writes_its_overrides() {
        let dir = scratch("read");
        let storage = format!("overrides/horizon-mods/{STORAGE_DIR}/coords_hud/corner.txt");
        let path = write_pack(
            &dir,
            PACK,
            &[
                ("overrides/options.txt", b"renderDistance:8\n"),
                ("overrides/resourcepacks/Cozy Look.zip", b"zip"),
                (&storage, b"top-left"),
            ],
        );
        let pack = Modpack::read(&path).unwrap();
        assert_eq!(pack.manifest.mods[0].id, "coords_hud");
        assert!(pack.manifest.mods[0].on);
        assert_eq!(pack.overrides.len(), 3);
        let home = dir.join("home");
        Modpack::extract_overrides(&path, &home).unwrap();
        let options = std::fs::read_to_string(home.join("options.txt")).unwrap();
        assert_eq!(options, "renderDistance:8\n");
        let corner = home.join(format!("horizon-mods/{STORAGE_DIR}/coords_hud/corner.txt"));
        assert!(corner.is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file already where an override goes isn't written over, and the
    /// error that refuses the pack doesn't take it away either.
    #[test]
    fn an_override_never_writes_over_a_file_there() {
        let dir = scratch("there");
        let path = write_pack(
            &dir,
            PACK,
            &[("overrides/options.txt", b"renderDistance:8\n")],
        );
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("options.txt"), "the player's").unwrap();
        assert!(Modpack::extract_overrides(&path, &home).is_err());
        let options = std::fs::read_to_string(home.join("options.txt")).unwrap();
        assert_eq!(options, "the player's");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_what_a_pack_may_not_hold() {
        let dir = scratch("refuse");
        for name in [
            "mods/evil.jar",
            "overrides/../../.bashrc",
            "overrides/horizon-mods/evil.hmod",
            "overrides/resourcepacks/../options.txt",
            "overrides/servers.dat",
            "overrides/horizon-mods/.horizon-mod-data/other_mod/x",
            "overrides/resourcepacks/.hidden.zip",
        ] {
            let path = write_pack(&dir, PACK, &[(name, b"x")]);
            assert!(Modpack::read(&path).is_err(), "{name} was accepted");
        }
        let twice = format!("{PACK}{}", &PACK[PACK.find("[[mods]]").unwrap()..]);
        assert!(Manifest::parse(&twice).unwrap_err().contains("twice"));
        let newer = PACK.replace("format = 1", "format = 2");
        assert!(Manifest::parse(&newer).unwrap_err().contains("format 2"));
        let short = PACK.replace("0000000000000000", "00");
        assert!(Manifest::parse(&short).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_refuses_duplicate_override_entries() {
        let dir = scratch("dup");
        let case_dup = write_pack(
            &dir,
            PACK,
            &[
                ("overrides/resourcepacks/Pack.zip", b"a"),
                ("overrides/resourcepacks/pack.zip", b"b"),
            ],
        );
        assert!(
            Modpack::read(&case_dup)
                .unwrap_err()
                .contains("listed twice"),
            "case-colliding duplicate should be rejected"
        );
        let exact_dup = write_pack(
            &dir,
            PACK,
            &[
                ("overrides/options.txt", b"a"),
                ("overrides/options.uxt", b"b"),
            ],
        );
        let mut raw = std::fs::read(&exact_dup).unwrap();
        let needle = b"overrides/options.uxt";
        let replacement = b"overrides/options.txt";
        for start in 0..=raw.len() - needle.len() {
            if &raw[start..start + needle.len()] == needle {
                raw[start..start + needle.len()].copy_from_slice(replacement);
            }
        }
        std::fs::write(&exact_dup, &raw).unwrap();
        assert!(
            Modpack::read(&exact_dup)
                .unwrap_err()
                .contains("duplicate entries"),
            "exact duplicate ZIP entries should be rejected"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extract_overrides_removes_oversized_file_on_limit_refusal() {
        let dir = scratch("oversized");
        let path = write_pack(
            &dir,
            PACK,
            &[
                ("overrides/horizon-graphics.txt", b"small"),
                ("overrides/options.txt", &[b'x'; 64]),
            ],
        );
        let home = dir.join("home");
        assert!(Modpack::extract_overrides_with_limits(&path, &home, 16, 128).is_err());
        assert!(!home.join("horizon-graphics.txt").exists());
        assert!(!home.join("options.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extract_overrides_removes_partial_file_on_corrupt_entry() {
        let dir = scratch("corrupt");
        let path = dir.join("corrupt.hpack");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let deflated = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(MANIFEST, deflated).unwrap();
            zip.write_all(PACK.as_bytes()).unwrap();
            // Sorted order extracts `horizon-graphics.txt` first, then `options.txt`.
            zip.start_file("overrides/horizon-graphics.txt", deflated)
                .unwrap();
            zip.write_all(b"ok\n").unwrap();
            zip.start_file("overrides/options.txt", deflated).unwrap();
            zip.write_all(&b"renderDistance:8\n".repeat(32)).unwrap();
            zip.finish().unwrap();
        }
        // Corrupt a byte inside the deflated payload of `overrides/options.txt`.
        let mut raw = std::fs::read(&path).unwrap();
        let needle = b"overrides/options.txt";
        let local_name_pos = raw
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("local header for options.txt");
        let payload_byte = local_name_pos + needle.len() + 4;
        raw[payload_byte] ^= 0xff;
        std::fs::write(&path, &raw).unwrap();

        let home = dir.join("home");
        assert!(Modpack::extract_overrides(&path, &home).is_err());
        assert!(!home.join("horizon-graphics.txt").exists());
        assert!(!home.join("options.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
