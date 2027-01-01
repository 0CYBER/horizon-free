//! `.hpack`, a Horizon modpack (docs/modding/src/reference/registry-index.md): registry mods
//! played together as a profile. A zip holding `horizon-modpack.toml`, which
//! names each mod by id, version and SHA-256 (the files themselves come from
//! the registry), and optionally `overrides/`: settings and resource packs
//! copied into the profile's game folder.
use crate::manifest::STORAGE_DIR;
use mod_vocab::{CONFIG_FILE_MAX, ConfigPath};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

/// The manifest's file name in a `.hpack`.
pub const MANIFEST: &str = "horizon-modpack.toml";
/// The manifest formats this build reads.
pub const FORMAT: u32 = 1;
const OVERRIDES: &str = "overrides/";
/// A listed mod's config files, and the files its `Host::data_files()` reads.
const CONFIG: &str = "config/";
const MOD_DATA: &str = "horizon-mod-data/";
/// Bytes per override file and in all, unpacked. They keep mod data within the
/// game's own 64 MiB per file and 1 GiB per mod.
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

struct DefaultEntry {
    spelling: String,
    directory: Option<usize>,
}

/// What one mod's defaults take of its limits under `config/` or `horizon-mod-data/`.
#[derive(Default)]
struct DefaultUsage {
    bytes: u64,
    // Parent index and folded name -> original spelling and directory index
    // (None for files). Store components, not every prefix of a deep path.
    entries: HashMap<(usize, String), DefaultEntry>,
}

impl DefaultUsage {
    /// Counts `path`, relative to `root` ([`CONFIG`] or [`MOD_DATA`]).
    fn charge(&mut self, root: &str, path: &str, size: u64) -> Result<(), String> {
        self.bytes = self.bytes.saturating_add(size);
        if root == CONFIG && (size > CONFIG_FILE_MAX || self.bytes > crate::CONFIG_BYTES_MAX) {
            return Err(format!(
                "{root}{path}: config exceeds 4 MiB per file or 32 MiB per mod"
            ));
        }
        let entries_max = if root == CONFIG {
            crate::CONFIG_ENTRIES_MAX
        } else {
            crate::DATA_ENTRIES_MAX
        };
        // Count the mod's own directory, but not the shared root.
        let mut parent = 0;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let directory = parts.peek().is_some();
            let next = self.entries.len() + 1;
            let entry = self
                .entries
                .entry((parent, part.to_ascii_lowercase()))
                .or_insert_with(|| DefaultEntry {
                    spelling: part.to_owned(),
                    directory: directory.then_some(next),
                });
            if entry.spelling != part || directory != entry.directory.is_some() {
                return Err(format!("{root}{path}: conflicting paths"));
            }
            if let Some(id) = entry.directory {
                parent = id;
            }
            if self.entries.len() > entries_max {
                return Err(format!("{root}{path}: too many entries for one mod"));
            }
        }
        Ok(())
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
    /// Whether the override `name` is a default: a config or data file that the
    /// player or the mod may change. Installs and updates add missing ones and
    /// never replace a file that is there.
    pub fn is_default(name: &str) -> bool {
        name.starts_with(CONFIG) || name.starts_with(MOD_DATA)
    }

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
        let mut seen = HashSet::new();
        let mut defaults = HashMap::<(&str, String), DefaultUsage>::new();
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            if name.strip_prefix(OVERRIDES).is_some_and(Self::is_default) && entry.is_symlink() {
                return Err(format!("{name}: config and data overrides cannot be links"));
            }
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
            for root in [CONFIG, MOD_DATA] {
                if let Some(path) = rest.strip_prefix(root) {
                    // check_override established ownership. None of these delimiters occur in an id.
                    let id = path.split(['/', '.', '-']).next().unwrap();
                    defaults.entry((root, id.to_owned())).or_default().charge(
                        root,
                        path,
                        entry.size(),
                    )?;
                }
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

    /// Before publishing mods, reject blocked default destinations without
    /// creating any directories. Check again at extraction time.
    pub fn check_default_destinations(&self, home: &Path) -> Result<(), String> {
        for name in self.overrides.iter().filter(|name| Self::is_default(name)) {
            Self::default_destination(home, name, false)?;
        }
        Ok(())
    }

    /// Create the directories of the default `name` one component at a time,
    /// refusing links both when extracting and when the launcher publishes
    /// staged files.
    pub fn prepare_default_parent(home: &Path, name: &str) -> Result<(), String> {
        Self::default_destination(home, name, true)
    }

    fn default_destination(home: &Path, name: &str, create: bool) -> Result<(), String> {
        let path = ConfigPath::new(name).map_err(|_| format!("invalid path: {name}"))?;
        if create {
            std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
        }
        let mut dir = home.to_owned();
        let mut parts = path.as_str().split('/').peekable();
        while let Some(part) = parts.next() {
            dir.push(part);
            let leaf = parts.peek().is_none();
            if create && !leaf {
                match std::fs::create_dir(&dir) {
                    Ok(()) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("{}: {e}", dir.display())),
                }
            }
            let meta = match std::fs::symlink_metadata(&dir) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && (!create || leaf) => {
                    return Ok(());
                }
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(format!("{}: reparse point", dir.display()));
                }
            }
            if leaf {
                return if meta.is_file() {
                    Ok(())
                } else {
                    Err(format!("{}: expected a regular file", dir.display()))
                };
            }
            if !meta.is_dir() {
                return Err(format!("{}: expected a directory", dir.display()));
            }
        }
        Ok(())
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
        if Self::is_default(name) {
            Self::prepare_default_parent(home, name)?;
        } else if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        // For defaults the declared size also contributes to the mod's quota.
        let declared = entry.size();
        let limit = if name.starts_with(CONFIG) {
            max_override.min(declared).min(CONFIG_FILE_MAX)
        } else if Self::is_default(name) {
            max_override.min(declared)
        } else {
            max_override
        };
        let copied = std::io::copy(&mut (&mut entry).take(limit + 1), &mut out);
        // Close the file handle before removing it on failure (required on Windows).
        drop(out);
        let copied = match copied {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&target);
                return Err(format!("{}: {e}", target.display()));
            }
        };
        if Self::is_default(name) && copied != declared {
            let _ = std::fs::remove_file(&target);
            return Err(format!("{name}: size differs from the archive"));
        }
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
/// zip, or the config files, data files or stored settings of one of the
/// pack's mods. Plain parts only.
fn check_override(path: &str, manifest: &Manifest) -> Result<(), String> {
    let bad = || {
        format!(
            "overrides/{path}: only {}, resourcepacks/<name>.zip, config files of listed mods, {MOD_DATA}<a listed mod>/ and horizon-mods/{STORAGE_DIR}/<a listed mod>/ may be overridden",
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
    // Keep the pack's plain-name restriction on top of the game's own path check.
    let portable = |parts: &[&str]| {
        // Windows also treats "NUL .txt" as a device.
        parts
            .iter()
            .all(|part| plain(part) && !part.split('.').next().unwrap_or_default().ends_with(' '))
            && ConfigPath::new(&parts.join("/")).is_ok()
    };
    let listed = |id: &str| manifest.mods.iter().any(|m| m.id == id);
    let ok = match parts.as_slice() {
        [file] => SETTINGS.contains(file),
        ["resourcepacks", name] => plain(name) && name.ends_with(".zip"),
        ["config", first, rest @ ..] => {
            // The bare id is a directory, never a file.
            portable(&parts[1..])
                && ConfigPath::new(&path[CONFIG.len()..]).is_ok_and(|config| {
                    manifest
                        .mods
                        .iter()
                        .any(|m| (!rest.is_empty() || *first != m.id) && config.owned_by(&m.id))
                })
        }
        // Unlike config, mod data has no files beside the mod's own directory.
        ["horizon-mod-data", id, rest @ ..] => listed(id) && !rest.is_empty() && portable(rest),
        ["horizon-mods", dir, id, rest @ ..] => {
            *dir == STORAGE_DIR && listed(id) && !rest.is_empty() && rest.iter().all(plain)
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

    #[test]
    fn config_defaults_share_the_override_limits() {
        let dir = tempfile::tempdir().unwrap();
        let files: &[(&str, &[u8])] = &[
            ("overrides/config/coords_hud/quests/start.json", b"quest"),
            ("overrides/config/coords_hud.json", b"hud"),
            ("overrides/config/coords_hud-common.toml", b"cfg"),
        ];
        let path = write_pack(dir.path(), PACK, files);
        let home = dir.path().join("home");
        for (one, total) in [(4, 11), (5, 10)] {
            assert!(Modpack::extract_overrides_with_limits(&path, &home, one, total).is_err());
            for (name, _) in files {
                assert!(!home.join(name.strip_prefix(OVERRIDES).unwrap()).exists());
            }
        }
        Modpack::extract_overrides_with_limits(&path, &home, 5, 11).unwrap();
        for (name, bytes) in files {
            assert_eq!(
                std::fs::read(home.join(name.strip_prefix(OVERRIDES).unwrap())).unwrap(),
                *bytes
            );
        }
    }

    #[test]
    fn config_paths_are_portable_and_owned_by_a_listed_mod() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = PACK.replace("coords_hud", "coords");
        let valid = write_pack(
            dir.path(),
            &manifest,
            &[
                ("overrides/config/coords/a", b"1"),
                ("overrides/config/coords.toml", b"2"),
                ("overrides/config/coords-common.toml", b"3"),
            ],
        );
        Modpack::read(&valid).unwrap();
        for name in [
            "coords_hud/a",
            "coords_hud.toml",
            "coords_hud-common.toml",
            "coords.toml/a",
            "coords-common/a",
            "coords",
            "Coords/a",
            "COORDS.toml",
            "coords/../a",
            "coords//a",
            "coords/.a",
            "coords/a/.hidden/b",
            "coords/./a",
            "/coords/a",
            "C:/coords/a",
            r"coords/a\b",
            "coords/CON.json",
            "coords/NUL .txt",
            "coords/lPt1",
            "coords/a.",
            "coords/a ",
            "coords/a:b",
        ] {
            let path = write_pack(
                dir.path(),
                &manifest,
                &[(&format!("overrides/config/{name}"), b"x")],
            );
            assert!(Modpack::read(&path).is_err(), "{name}");
        }
        let path = write_pack(
            dir.path(),
            &manifest,
            &[
                ("overrides/config/coords/a", b"1"),
                ("overrides/config/coords/A", b"2"),
            ],
        );
        assert!(Modpack::read(&path).is_err());
    }

    #[test]
    fn config_files_cannot_also_be_directories() {
        let dir = tempfile::tempdir().unwrap();
        let child = ("overrides/config/coords_hud/quests/start.json", &b"x"[..]);
        let sibling = ("overrides/config/coords_hud/quests.json", &b"x"[..]);
        let parent = ("overrides/config/coords_hud/quests", &b"x"[..]);
        let alias = ("overrides/config/coords_hud/Quests", &b"x"[..]);
        let mixed = ("overrides/config/coords_hud/Quests/end.json", &b"x"[..]);
        Modpack::read(&write_pack(dir.path(), PACK, &[child, sibling])).unwrap();
        for files in [[parent, child], [child, alias], [child, mixed]] {
            assert!(Modpack::read(&write_pack(dir.path(), PACK, &files)).is_err());
        }
    }

    #[test]
    fn config_quota_counts_shared_directories_and_standalone_files() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..4094)
            .map(|i| format!("overrides/config/coords_hud/quests/{i}"))
            .collect();
        let mut files: Vec<_> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
        Modpack::read(&write_pack(dir.path(), PACK, &files)).unwrap();
        files.push(("overrides/config/coords_hud.json", b""));
        assert!(Modpack::read(&write_pack(dir.path(), PACK, &files)).is_err());
    }

    #[test]
    fn config_byte_limits_apply_per_file_and_per_mod() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = vec![0; (4 << 20) + 1];
        let names: Vec<_> = (0..8)
            .map(|i| format!("overrides/config/coords_hud/{i}"))
            .collect();
        let mut files: Vec<_> = names
            .iter()
            .map(|n| (n.as_str(), &bytes[..4 << 20]))
            .collect();
        Modpack::read(&write_pack(dir.path(), PACK, &files)).unwrap();
        files.push(("overrides/config/coords_hud.json", b"x"));
        assert!(Modpack::read(&write_pack(dir.path(), PACK, &files)).is_err());
        assert!(
            Modpack::read(&write_pack(
                dir.path(),
                PACK,
                &[("overrides/config/coords_hud.json", &bytes)]
            ))
            .is_err()
        );
    }

    /// Files for `Host::data_files()` (#32865): only a listed mod's, past the config size limits.
    #[test]
    fn mod_data_goes_to_the_folder_its_mod_reads() {
        let dir = tempfile::tempdir().unwrap();
        let large = vec![b'x'; (4 << 20) + 1];
        let path = write_pack(
            dir.path(),
            PACK,
            &[
                ("overrides/horizon-mod-data/coords_hud/server.toml", b"cfg"),
                ("overrides/horizon-mod-data/coords_hud/tiles/0.bin", &large),
            ],
        );
        let home = dir.path().join("home");
        Modpack::extract_overrides(&path, &home).unwrap();
        let data = home.join("horizon-mod-data/coords_hud");
        assert_eq!(std::fs::read(data.join("server.toml")).unwrap(), b"cfg");
        assert_eq!(std::fs::read(data.join("tiles/0.bin")).unwrap(), large);
        for name in [
            "other_mod/a",
            "coords_hud",
            "coords_hud.toml",
            "coords_hud-common.toml",
            "Coords_hud/a",
            "coords_hud/../other_mod/a",
            "coords_hud/.a",
            "coords_hud//a",
            "coords_hud/CON.json",
            "coords_hud/NUL .txt",
            "coords_hud/a.",
        ] {
            let name = format!("overrides/horizon-mod-data/{name}");
            let path = write_pack(dir.path(), PACK, &[(&name, b"x")]);
            assert!(Modpack::read(&path).is_err(), "{name}");
        }
    }

    #[test]
    fn mod_data_entries_are_limited_per_mod() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..4095)
            .map(|i| format!("overrides/horizon-mod-data/coords_hud/{i}"))
            .collect();
        let mut files: Vec<_> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
        // The mod's config files have a limit of their own.
        files.push(("overrides/config/coords_hud.json", b""));
        Modpack::read(&write_pack(dir.path(), PACK, &files)).unwrap();
        files.push(("overrides/horizon-mod-data/coords_hud/last", b""));
        assert!(Modpack::read(&write_pack(dir.path(), PACK, &files)).is_err());
    }

    #[test]
    fn rejects_config_and_data_links_in_the_archive() {
        for name in [
            "overrides/config/coords_hud.json",
            "overrides/horizon-mod-data/coords_hud/a",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let regular = write_pack(dir.path(), PACK, &[(name, b"x")]);
            Modpack::read(&regular).unwrap();
            let path = dir.path().join("link.hpack");
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(MANIFEST, options).unwrap();
            zip.write_all(PACK.as_bytes()).unwrap();
            zip.add_symlink(name, "../options.txt", options).unwrap();
            zip.finish().unwrap();
            assert!(Modpack::read(&path).is_err(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn extraction_refuses_linked_config_and_data_directories() {
        for root in ["config", "horizon-mod-data"] {
            let dir = tempfile::tempdir().unwrap();
            let name = format!("overrides/{root}/coords_hud/a/b");
            let path = write_pack(dir.path(), PACK, &[(&name, b"x")]);
            let home = dir.path().join("home");
            std::fs::create_dir_all(home.join(root)).unwrap();
            Modpack::extract_overrides(&path, &dir.path().join("regular")).unwrap();
            std::os::unix::fs::symlink(dir.path(), home.join(root).join("coords_hud")).unwrap();
            assert!(Modpack::extract_overrides(&path, &home).is_err(), "{root}");
            assert!(!dir.path().join("a").exists());
        }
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
