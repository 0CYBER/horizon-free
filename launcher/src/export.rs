//! Sharing an instance (or a port): its settings, packs and Horizon mods, and the worlds the
//! player picks, as a `.mrpack` (Modrinth's modpack format, from its published spec) or a plain
//! `.zip` of the game folder's layout.
//!
//! Only what makes the instance goes in, from a fixed list ([`FILES`], [`FOLDERS`]): never logs,
//! screenshots, backups, caches, or anything tied to the player's account. A world goes without
//! its per-player files (`players/`, `playerdata/`, `stats/`, `advancements/`) and its level files
//! ([`LEVELS`]) without the player's UUID; options.txt and servers.dat go without the servers
//! the player typed in Direct Connection.
//!
//! In a `.mrpack`, a resource pack the browser installed from Modrinth, still the same file, is
//! listed by its download (`files`, with its SHA-1 and SHA-512) instead of being copied; the
//! rest goes under `overrides/`, which a launcher copies into the game folder.
use crate::browser::installed::{Entry, Installed};
use crate::browser::{FileRef, Kind, SourceId, GAME};
use horizon_platform::world::nbt::{self, Limits, Tag};
use horizon_platform::world::world_storage::NATIVE_LEVEL;
use sha2::Digest;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The game folder's own files that are the instance's settings.
pub const FILES: [&str; 6] = [
    "options.txt",
    "horizon-graphics.txt",
    "horizon-extras.txt",
    "horizon-controller.txt",
    "horizon-mods.txt",
    "servers.dat",
];
/// Its folders of packs, mods and their settings.
pub const FOLDERS: [&str; 4] = ["resourcepacks", "shaderpacks", "horizon-mods", "config"];
/// What a world keeps per player: left out. 26.3 keeps the per-player files under `players/`
/// (`data/<uuid>.dat`, `stats/`, `advancements/`); older worlds keep them at the top.
const PER_PLAYER: [&str; 5] = [
    "players",
    "playerdata",
    "stats",
    "advancements",
    "session.lock",
];
/// The files that name a world's single player; `level.horizon.dat` is a native save's own.
const LEVELS: [&str; 3] = ["level.dat", "level.dat_old", NATIVE_LEVEL];

const INDEX: &str = "modrinth.index.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Mrpack,
    Zip,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Mrpack => "mrpack",
            Format::Zip => "zip",
        }
    }
}

/// A file of the instance that its source serves, listed in a `.mrpack` rather than copied.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    /// Relative to the game folder: `resourcepacks/<name>`.
    pub path: String,
    pub file: FileRef,
}

/// What an export wrote.
#[derive(Debug, PartialEq)]
pub struct Exported {
    pub path: PathBuf,
    /// Files copied in (overrides, for a `.mrpack`).
    pub copied: usize,
    /// Files listed by their download.
    pub linked: usize,
    /// The worlds in it, by folder.
    pub worlds: Vec<String>,
}

/// Writes the instance whose game folder is `home` to `out`. `worlds` are folders of its
/// `saves/`; `linked` comes from [`linkable`] (empty for a zip).
pub fn export(
    home: &Path,
    name: &str,
    format: Format,
    worlds: &[String],
    linked: &[Linked],
    out: &Path,
) -> Result<Exported, String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for f in FILES {
        let path = home.join(f);
        if let Some(kind) = optional_kind(home, &path)? {
            if !kind.is_file() {
                return Err(path_error(&path, crate::i18n::tr("Expected a file.")));
            }
            files.push((f.to_string(), path));
        }
    }
    for folder in FOLDERS {
        let path = home.join(folder);
        if let Some(kind) = optional_kind(home, &path)? {
            if !kind.is_dir() {
                return Err(path_error(&path, crate::i18n::tr("Expected a folder.")));
            }
            walk(home, &path, &[], &mut files)?;
        }
    }
    // Each picked world's lock, held until the zip is in place: the game writes
    // an open world in place, and reading it file by file without the lock
    // would export a half-old/half-new copy that only fails when opened.
    let mut locks = Vec::new();
    for world in worlds {
        let saves = home.join("saves");
        let dir = saves.join(world);
        let mut parts = Path::new(world).components();
        if world.contains(['/', '\\'])
            || !matches!(parts.next(), Some(std::path::Component::Normal(_)))
            || parts.next().is_some()
            || !optional_kind(home, &saves)?.is_some_and(|kind| kind.is_dir())
            || !optional_kind(home, &dir)?.is_some_and(|kind| kind.is_dir())
            || !["level.dat", "level.dat_old"]
                .iter()
                .map(|level| optional_kind(home, &dir.join(level)))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .any(|kind| kind.is_file())
        {
            return Err(format!("{name} has no world {world}."));
        }
        // The lock itself is not exported, but opening it must not follow a link either.
        optional_kind(home, &dir.join("session.lock"))?;
        locks.push(crate::worlds::lock_world(&dir).map_err(|e| path_error(&dir, e))?);
        walk(home, &dir, &PER_PLAYER, &mut files)?;
    }
    let linked: Vec<&Linked> = match format {
        Format::Mrpack => linked.iter().collect(),
        Format::Zip => Vec::new(),
    };
    files.retain(|(rel, _)| !linked.iter().any(|l| l.path == *rel));
    if files.is_empty() && linked.is_empty() {
        return Err(format!(
            "{name} has nothing to share yet: no settings, packs, mods or worlds."
        ));
    }
    let dir = out
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".horizon-export-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Match File::create, including the player's umask, when the archive is published.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut part = builder
        .tempfile_in(dir)
        .map_err(|e| format!("Could not export {name}: {e}"))?;
    if let Err(e) = write(part.as_file_mut(), name, format, &files, &linked) {
        drop(locks);
        return Err(format!("Could not export {name}: {e}"));
    }
    let done = part.persist(out).map(drop);
    drop(locks);
    done.map_err(|e| format!("Could not export {name}: {}", e.error))?;
    Ok(Exported {
        path: out.to_path_buf(),
        copied: files.len(),
        linked: linked.len(),
        worlds: worlds.to_vec(),
    })
}

fn write(
    archive: &mut fs::File,
    name: &str,
    format: Format,
    files: &[(String, PathBuf)],
    linked: &[&Linked],
) -> Result<(), String> {
    let mut zip = zip::ZipWriter::new(archive);
    let options = zip::write::SimpleFileOptions::default();
    let prefix = match format {
        Format::Mrpack => {
            zip.start_file(INDEX, options).map_err(|e| e.to_string())?;
            let index = serde_json::to_vec_pretty(&index(name, linked)).unwrap();
            zip.write_all(&index).map_err(|e| e.to_string())?;
            "overrides/"
        }
        Format::Zip => "",
    };
    for (rel, file) in files {
        let bytes = match rel.as_str() {
            rel if is_level(rel) => shareable_level(file)?,
            "options.txt" => shareable_options(file)?,
            "servers.dat" => shareable_servers(file)?,
            _ => fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?,
        };
        zip.start_file(format!("{prefix}{rel}"), options)
            .map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// `modrinth.index.json`: format 1, the files by their downloads, and the Minecraft version.
fn index(name: &str, linked: &[&Linked]) -> serde_json::Value {
    let files: Vec<serde_json::Value> = linked
        .iter()
        .map(|l| {
            serde_json::json!({
                "path": l.path,
                "hashes": { "sha1": l.file.sha1, "sha512": l.file.sha512 },
                "env": { "client": "required", "server": "unsupported" },
                "downloads": [l.file.url],
                "fileSize": l.file.size,
            })
        })
        .collect();
    serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1",
        "name": name,
        "summary": format!("{name}, exported from Horizon."),
        "files": files,
        "dependencies": { "minecraft": GAME },
    })
}

fn path_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

/// Profiles may share the top-level pack directories. Everything inside them
/// follows the same no-links rule as the rest of the instance. On Windows,
/// is_symlink covers junctions too, but leaves ordinary cloud placeholders alone.
fn checked_kind(home: &Path, path: &Path) -> std::io::Result<fs::FileType> {
    let kind = fs::symlink_metadata(path)?.file_type();
    if kind.is_symlink() {
        if path.parent() == Some(home)
            && matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("resourcepacks" | "shaderpacks")
            )
        {
            // A dangling link is an export error, not an absent optional directory.
            let target = fs::metadata(path).map_err(std::io::Error::other)?;
            if target.is_dir() {
                return Ok(target.file_type());
            }
        }
        return Err(std::io::Error::other(crate::i18n::tr(
            "Cannot export this symbolic link or junction.",
        )));
    }
    if !kind.is_file() && !kind.is_dir() {
        return Err(std::io::Error::other(crate::i18n::tr(
            "Only regular files and folders can be exported.",
        )));
    }
    Ok(kind)
}

/// Settings and pack folders need not exist yet; other inspection errors must reach the player.
fn optional_kind(home: &Path, path: &Path) -> Result<Option<fs::FileType>, String> {
    match checked_kind(home, path) {
        Ok(kind) => Ok(Some(kind)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(path_error(path, e)),
    }
}

/// Every file under `dir`, relative to `home` with `/`, leaving out the names in `skip` at
/// `dir`'s top and dot files. An unreadable entry or folder cannot silently disappear from
/// the archive.
fn walk(
    home: &Path,
    dir: &Path,
    skip: &[&str],
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries = fs::read_dir(dir)
        .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
        .map_err(|e| path_error(dir, e))?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || skip.contains(&name.as_str()) {
            continue;
        }
        let path = e.path();
        if checked_kind(home, &path)
            .map_err(|e| path_error(&path, e))?
            .is_dir()
        {
            walk(home, &path, &[], out)?;
        } else {
            let rel = path.strip_prefix(home).map_err(|e| path_error(&path, e))?;
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
    Ok(())
}

/// Whether an exported path is a world's own level file: `saves/<world>/<one of LEVELS>`.
fn is_level(rel: &str) -> bool {
    matches!(rel.split('/').collect::<Vec<_>>()[..], ["saves", _, file] if LEVELS.contains(&file))
}

/// options.txt without `lastServer`, the address the player last typed in Direct Connection: the
/// only server address the game keeps there. Every other byte goes as it is.
fn shareable_options(file: &Path) -> Result<Vec<u8>, String> {
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(option_lines(&bytes)
        .into_iter()
        .filter(|line| !line.starts_with(b"lastServer:"))
        .flatten()
        .copied()
        .collect())
}

/// options.txt's lines, each with its end, split where the game splits them
/// (`BufferedReader.lines()`): at `\n`, `\r\n` and a lone `\r`.
fn option_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let end = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => Some(i + 2),
            b'\r' | b'\n' => Some(i + 1),
            _ => None,
        };
        match end {
            Some(end) => {
                lines.push(&bytes[start..end]);
                start = end;
                i = end;
            }
            None => i += 1,
        }
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

/// servers.dat with only the servers the Multiplayer screen shows: the hidden entries are the
/// servers joined through Direct Connection. A list that can't be read goes as an empty one, as
/// the game reads it.
fn shareable_servers(file: &Path) -> Result<Vec<u8>, String> {
    crate::server_list::List::load(file.parent().unwrap_or(Path::new(""))).shown_file()
}

/// A world's level.dat without the player's UUID (`Data.Player.UUID`, and `Data.singleplayer_uuid`
/// that 26.3 keeps instead); unreadable, it goes as it is.
fn shareable_level(file: &Path) -> Result<Vec<u8>, String> {
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut raw = Vec::new();
    if flate2::read::GzDecoder::new(&bytes[..])
        .take(64 << 20)
        .read_to_end(&mut raw)
        .is_err()
    {
        return Ok(bytes);
    }
    let Ok((mut root, _)) = nbt::read_named(&raw, Limits::default()) else {
        return Ok(bytes);
    };
    if let Some(Tag::Compound(data)) = root.tag.get_mut("Data") {
        data.remove(&"singleplayer_uuid".into());
        if let Some(Tag::Compound(player)) = data.get_mut(&"Player".into()) {
            player.remove(&"UUID".into());
        }
    }
    let raw = nbt::write_named(&root, Limits::default()).map_err(|e| e.to_string())?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).map_err(|e| e.to_string())?;
    gz.finish().map_err(|e| e.to_string())
}

/// Check every component of an installed pack's relative path before reading it to prepare
/// the download list. That happens before the export walks the instance to report a bad link.
fn pack_file(home: &Path, file: &str) -> Option<PathBuf> {
    let mut relative = std::ffi::OsString::new();
    let mut parts = Path::new(file).components().peekable();
    while let Some(std::path::Component::Normal(part)) = parts.next() {
        // A normal component within the path could be a drive prefix on its own on Windows.
        if !matches!(
            Path::new(part).components().next(),
            Some(std::path::Component::Normal(_))
        ) {
            return None;
        }
        // Join the whole relative prefix, not each component as a path of its own.
        if !relative.is_empty() {
            relative.push(std::path::MAIN_SEPARATOR_STR);
        }
        relative.push(part);
        let path = home.join(&relative);
        let kind = checked_kind(home, &path).ok()?;
        if parts.peek().is_none() {
            return kind.is_file().then_some(path);
        }
        if !kind.is_dir() {
            return None;
        }
    }
    None
}

/// The resource packs the browser installed from Modrinth that are still the file it checked:
/// with `lookup` (the source's file for an entry), what a `.mrpack` can list by download.
pub fn linkable(home: &Path, lookup: &dyn Fn(&Entry) -> Option<FileRef>) -> Vec<Linked> {
    Installed::for_display(home)
        .entries
        .iter()
        .filter(|e| e.source == SourceId::Modrinth && e.kind == Kind::ResourcePack)
        .filter(|e| {
            let Some(path) = pack_file(home, &e.file) else {
                return false;
            };
            let Ok(bytes) = fs::read(path) else {
                return false;
            };
            let sum: String = sha2::Sha512::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            e.checksum.strip_prefix("SHA-512:") == Some(sum.as_str())
        })
        .filter_map(|e| {
            let file = lookup(e)?;
            let same = file.sha512.as_deref() == e.checksum.strip_prefix("SHA-512:");
            (same && file.sha1.is_some()).then(|| Linked {
                path: e.file.clone(),
                file,
            })
        })
        .collect()
}

/// An entry's file as Modrinth serves it (asks Modrinth: for [`linkable`]).
pub fn from_modrinth(e: &Entry) -> Option<FileRef> {
    let sum = e.checksum.strip_prefix("SHA-512:")?;
    crate::browser::modrinth::version_files(&e.version)
        .ok()?
        .into_iter()
        .find(|f| f.sha512.as_deref() == Some(sum))
}

/// A free path for `name.<extension>` in `dir`: "Name (2).mrpack" when taken.
pub fn free_path(dir: &Path, name: &str, format: Format) -> PathBuf {
    let ext = format.extension();
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c => c,
        })
        .collect();
    (1..)
        .map(|n| match n {
            1 => dir.join(format!("{clean}.{ext}")),
            n => dir.join(format!("{clean} ({n}).{ext}")),
        })
        .find(|p| !p.exists())
        .unwrap()
}

#[cfg(test)]
#[path = "export/tests.rs"]
mod tests;
