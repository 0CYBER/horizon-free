//! An instance's resource packs and shader packs, as the game finds and picks them.
//!
//! - Resource packs: `resourcepacks/` in the game folder, each a `.zip` or a folder with a
//!   `pack.mcmeta`. The ones turned on are `options.txt`'s `resourcePacks` list (vanilla's
//!   format, `"file/<name>"`, the bottom first), so the game's Resource Packs screen shows the
//!   same choice. A pack turned on here goes on top, as the screen puts a newly picked one.
//! - Shader packs: `shaderpacks/`, Horizon's own (a folder with `horizon-shaders.toml`, or a
//!   `.hshader`) and those in the `shaders/` format (a `.zip`, or a folder with `shaders/`), as
//!   the game's Shader Packs page lists them (`shader_pack_list`). One at most is on:
//!   `pickedShaderPack` in `horizon-graphics.txt`.
//!
//! Every other line of both files is written back as it was.
use crate::i18n::trf;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const OPTIONS: &str = "options.txt";
const GRAPHICS: &str = "horizon-graphics.txt";
const SHADER_MANIFEST: &str = "horizon-shaders.toml";
const SHADER_PACKAGE: &str = "hshader";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Resource,
    Shader,
}

impl Kind {
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Resource => "resourcepacks",
            Kind::Shader => "shaderpacks",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pack {
    pub kind: Kind,
    /// Its file or folder name in the pack folder: the id commands take.
    pub file: String,
    pub path: PathBuf,
    /// A Horizon shader pack's own name, else the file's.
    pub title: String,
    /// `pack.mcmeta`'s description as plain text; a shader pack's format.
    pub description: String,
    /// `pack.png`, a resource pack's picture, as PNG made small ([`crate::pictures::list_picture`]).
    pub icon: Option<Vec<u8>>,
    pub enabled: bool,
    /// Why the game can't run it: a Horizon shader pack made for another shader API.
    pub unsupported: Option<String>,
}

fn shader_key(path: &Path) -> Option<String> {
    if !horizon_shader_api::package::is_pack(path) {
        return None;
    }
    let manifest = if path.is_dir() {
        horizon_shader_api::Pack::read_manifest(path)
    } else {
        let mut zip = horizon_port_pack::zip_intake::open(fs::File::open(path).ok()?).ok()?;
        horizon_shader_api::Pack::read_zip_manifest(&mut zip)
    }
    .ok()?;
    Some(format!("horizon:{}", manifest.id))
}

fn migrate_shader_values(home: &Path, pack: &Path, key: &str) -> std::io::Result<()> {
    let Some(id) = key.strip_prefix("horizon:") else {
        return Ok(());
    };
    let dir = home.join(Kind::Shader.folder());
    let target = dir.join(".horizon-options").join(format!("{id}.txt"));
    if target.exists() {
        return Ok(());
    }
    let previous =
        line_value(&read_text(home.join(GRAPHICS)), "pickedShaderPack").filter(|picked| {
            !picked.starts_with("horizon:")
                && (shader_key(&dir.join(picked)).as_deref() == Some(key)
                    || (!dir.join(picked).exists()
                        && picked
                            .strip_prefix(&format!("{id}-"))
                            .is_some_and(|version| {
                                version.len() > ".hshader".len() && version.ends_with(".hshader")
                            })))
        });
    // Changing the selection would discard the old filename needed to import its sidecar.
    for source in previous
        .map(|name| dir.join(name))
        .into_iter()
        .chain(std::iter::once(pack.to_path_buf()))
    {
        let mut sidecar = source.into_os_string();
        sidecar.push(".txt");
        let mut source = match fs::File::open(sidecar) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        fs::create_dir_all(target.parent().unwrap())?;
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
            Err(e) => return Err(e),
        };
        std::io::copy(&mut source, &mut file)?;
        return Ok(());
    }
    Ok(())
}

/// The packs of `kind` in the game folder `home`, by name: turning one on or off leaves it where
/// it is.
pub fn list(home: &Path, kind: Kind) -> Vec<Pack> {
    let _game = crate::game_shader_api::for_home(home);
    let on = enabled(home, kind);
    let mut packs: Vec<Pack> = fs::read_dir(home.join(kind.folder()))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read(&e.path(), kind, &on, true))
        .collect();
    packs.sort_by(|a, b| a.file.cmp(&b.file));
    let mut keys = std::collections::HashSet::new();
    packs.retain(|p| {
        kind != Kind::Shader || keys.insert(shader_key(&p.path).unwrap_or_else(|| p.file.clone()))
    });
    packs.sort_by_key(|p| p.title.to_lowercase());
    packs
}

/// The file names turned on, bottom first.
fn enabled(home: &Path, kind: Kind) -> Vec<String> {
    match kind {
        Kind::Resource => option_list(&read_text(home.join(OPTIONS)))
            .into_iter()
            .filter_map(|id| id.strip_prefix("file/").map(str::to_string))
            .collect(),
        Kind::Shader => {
            let picked = line_value(&read_text(home.join(GRAPHICS)), "pickedShaderPack")
                .filter(|v| !v.is_empty());
            let dir = home.join(Kind::Shader.folder());
            picked
                .map(|p| {
                    shader_key(&dir.join(&p))
                        .or_else(|| {
                            if dir.join(&p).exists() {
                                return None;
                            }
                            let stem = p.strip_suffix(".hshader")?;
                            let mut paths: Vec<_> = fs::read_dir(&dir)
                                .ok()?
                                .flatten()
                                .map(|e| e.path())
                                .collect();
                            paths.sort();
                            paths
                                .iter()
                                .filter_map(|path| shader_key(path))
                                .find(|key| {
                                    stem.strip_prefix(key.strip_prefix("horizon:").unwrap())
                                        .is_some_and(|v| v.starts_with('-') && v.len() > 1)
                                })
                        })
                        .unwrap_or(p)
                })
                .into_iter()
                .collect()
        }
    }
}

/// The pack at `path`; its picture made only when `picture` is set (a list draws it, an add
/// doesn't, and decoding one is slow).
fn read(path: &Path, kind: Kind, on: &[String], picture: bool) -> Option<Pack> {
    let file = path.file_name()?.to_str()?.to_string();
    if file.starts_with('.') {
        return None;
    }
    let ext =
        |x: &str| path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case(x));
    let mut unsupported = None;
    let (title, description, icon) = match kind {
        Kind::Resource => {
            let meta = entry(path, "pack.mcmeta")?;
            let meta: serde_json::Value = serde_json::from_slice(&meta).ok()?;
            (
                file.clone(),
                plain(&meta["pack"]["description"]),
                picture
                    .then(|| entry(path, "pack.png"))
                    .flatten()
                    .and_then(crate::pictures::list_picture),
            )
        }
        Kind::Shader if path.join(SHADER_MANIFEST).is_file() || ext(SHADER_PACKAGE) => {
            let manifest =
                entry(path, SHADER_MANIFEST).and_then(|t| toml::from_slice::<toml::Table>(&t).ok());
            let name = manifest
                .as_ref()
                .and_then(|t| t.get("name")?.as_str().map(str::to_string));
            unsupported = manifest
                .as_ref()
                .and_then(|t| t.get("api")?.as_str())
                .filter(|api| {
                    !crate::game_shader_api::served()
                        .iter()
                        .any(|line| line == api)
                })
                .map(crate::browser::horizon::made_for_other_shader_api);
            (
                name.unwrap_or_else(|| file.clone()),
                "Horizon shader pack".into(),
                None,
            )
        }
        Kind::Shader if ext("zip") || path.join("shaders").is_dir() => {
            (file.clone(), "shaders/ format".into(), None)
        }
        Kind::Shader => return None,
    };
    Some(Pack {
        kind,
        enabled: on.contains(&file)
            || (kind == Kind::Shader && shader_key(path).is_some_and(|k| on.contains(&k))),
        path: path.to_path_buf(),
        file,
        title,
        description,
        icon,
        unsupported,
    })
}

/// A file at the root of a pack folder or zip, at most 4 MB.
pub(crate) fn entry(path: &Path, name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if path.is_dir() {
        fs::File::open(path.join(name))
            .ok()?
            .take(4 << 20)
            .read_to_end(&mut out)
            .ok()?;
    } else {
        let mut zip = horizon_port_pack::zip_intake::open(fs::File::open(path).ok()?).ok()?;
        let entry = zip.by_name(name).ok()?;
        entry.take(4 << 20).read_to_end(&mut out).ok()?;
    }
    Some(out)
}

/// A text component as plain text: its strings, without `§` formatting codes.
pub(crate) fn plain(component: &serde_json::Value) -> String {
    fn walk(v: &serde_json::Value, out: &mut String) {
        match v {
            serde_json::Value::String(s) => out.push_str(s),
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(o) => {
                if let Some(t) = o.get("text").or_else(|| o.get("translate")) {
                    walk(t, out);
                }
                if let Some(extra) = o.get("extra") {
                    walk(extra, out);
                }
            }
            _ => {}
        }
    }
    let mut raw = String::new();
    walk(component, &mut raw);
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '§' => {
                chars.next();
            }
            '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// `key:value` in a `key:value` per line file.
fn line_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .map(str::to_string)
}

/// `resourcePacks:["vanilla","file/x.zip"]` in options.txt.
fn option_list(options: &str) -> Vec<String> {
    line_value(options, "resourcePacks")
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// A settings file's text, empty when it is missing, unreadable or implausibly large.
fn read_text(path: impl AsRef<Path>) -> String {
    crate::instances::read_text_capped(path.as_ref(), crate::instances::MAX_TEXT_FILE)
        .unwrap_or_default()
}

/// `path` with any links followed to the file they name: renaming over a link
/// itself would replace the link and leave the shared settings it points at
/// unchanged (the write beside it must also be on the target's folder).
fn resolve_link(path: &Path) -> Result<PathBuf, String> {
    let mut current = path.to_path_buf();
    for _ in 0..16 {
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return Ok(current);
        };
        if !meta.file_type().is_symlink() {
            return Ok(current);
        }
        let link = fs::read_link(&current).map_err(|e| format!("{}: {e}", current.display()))?;
        current = if link.is_absolute() {
            link
        } else {
            current.parent().map_or(link.clone(), |dir| dir.join(&link))
        };
    }
    // Still a link after the limit (a longer chain, or a loop): refuse rather
    // than rename over the link itself and leave its target unchanged.
    if fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("{}: too many links", path.display()));
    }
    Ok(current)
}

/// Sets `key:value` in the file, or adds the line; every other line stays.
fn set_line(path: &Path, key: &str, value: &str) -> Result<(), String> {
    let resolved = resolve_link(path)?;
    let path = resolved.as_path();
    // Rewriting a file too large to read would replace it with one line.
    if fs::metadata(path).is_ok_and(|m| m.len() > crate::instances::MAX_TEXT_FILE) {
        return Err(trf(
            "{path}: file too large",
            &[("path", &path.display().to_string())],
        ));
    }
    // Only a missing file is empty text: a read that fails otherwise (say, a file that grew past
    // the cap since the check) must not end in rewriting the settings from nothing.
    let text = match crate::instances::read_text_capped(path, crate::instances::MAX_TEXT_FILE) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(trf(
                "{path}: {error}",
                &[
                    ("path", &path.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ));
        }
    };
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(
            |l| match l.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
                Some(_) if !found => {
                    found = true;
                    format!("{key}:{value}")
                }
                _ => l.to_string(),
            },
        )
        .collect();
    if !found {
        out.push(format!("{key}:{value}"));
    }
    let mut text = out.join("\n");
    text.push('\n');
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Beside the file, flushed, then renamed into place: truncating options.txt
    // in place would leave the game's settings half-written if the write is
    // interrupted, and a second writer's bytes could be mixed into it.
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("{}: {e}", path.display()))?;
    use std::io::Write as _;
    tmp.write_all(text.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    tmp.persist(path)
        .map(drop)
        .map_err(|e| format!("{}: {}", path.display(), e.error))
}

/// Turns a pack on or off. A resource pack turned on goes on top; a shader pack turned on
/// replaces the one that was.
pub fn set_enabled(home: &Path, pack: &Pack, on: bool) -> Result<(), String> {
    match pack.kind {
        Kind::Resource => {
            let options = home.join(OPTIONS);
            let text = read_text(&options);
            let id = format!("file/{}", pack.file);
            let mut list = option_list(&text);
            list.retain(|i| *i != id);
            if list.is_empty() {
                list.push("vanilla".into());
            }
            if on {
                list.push(id.clone());
            } else {
                // The game's "use it anyway" answer goes with it.
                let mut incompatible: Vec<String> = line_value(&text, "incompatibleResourcePacks")
                    .and_then(|v| serde_json::from_str(&v).ok())
                    .unwrap_or_default();
                if incompatible.contains(&id) {
                    incompatible.retain(|i| *i != id);
                    let value = serde_json::to_string(&incompatible).unwrap();
                    set_line(&options, "incompatibleResourcePacks", &value)?;
                }
            }
            set_line(
                &options,
                "resourcePacks",
                &serde_json::to_string(&list).unwrap(),
            )
        }
        Kind::Shader => {
            if let Some(previous) = line_value(&read_text(home.join(GRAPHICS)), "pickedShaderPack")
                .filter(|p| !p.is_empty() && !p.starts_with("horizon:"))
            {
                if let Some(key) = enabled(home, Kind::Shader).first() {
                    let path = home.join(Kind::Shader.folder()).join(previous);
                    migrate_shader_values(home, &path, key).map_err(|e| e.to_string())?;
                }
            }
            let key = shader_key(&pack.path).unwrap_or_else(|| pack.file.clone());
            migrate_shader_values(home, &pack.path, &key).map_err(|e| e.to_string())?;
            let value = if on { key.as_str() } else { "" };
            set_line(&home.join(GRAPHICS), "pickedShaderPack", value)
        }
    }
}

/// The pack a command names: its file name, or its title (any case).
pub fn find(home: &Path, kind: Kind, query: &str) -> Result<Pack, String> {
    let all = list(home, kind);
    all.iter()
        .find(|p| p.file == query)
        .or_else(|| all.iter().find(|p| p.title.eq_ignore_ascii_case(query)))
        .cloned()
        .ok_or_else(|| format!("No pack {query} in {}", home.join(kind.folder()).display()))
}

/// What a dropped or picked file is: a resource pack (a zip with `pack.mcmeta`), a Horizon
/// shader pack (`.hshader`), or a shader pack in the `shaders/` format (a zip with `shaders/`).
pub fn kind_of(file: &Path) -> Result<Kind, String> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some(SHADER_PACKAGE | "zip") => {}
        _ => {
            return Err(format!(
                "{name} is not a pack: packs are .zip or .hshader files."
            ))
        }
    }
    let archive = fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let zip = horizon_port_pack::zip_intake::open(archive)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if ext.as_deref() == Some(SHADER_PACKAGE) {
        Ok(Kind::Shader)
    } else if zip.index_for_name("pack.mcmeta").is_some() {
        Ok(Kind::Resource)
    } else if zip
        .file_names()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{name} has an entry whose name can't be read: {e}"))?
        .iter()
        .any(|n| n.starts_with("shaders/"))
    {
        Ok(Kind::Shader)
    } else {
        Err(format!(
            "{name} has neither a pack.mcmeta (a resource pack) nor a shaders folder (a shader pack)."
        ))
    }
}

/// Copies a pack file into the right folder of `home`, under a name not taken yet. Returns it,
/// turned off, without its picture: the list read after it makes that.
pub fn add(home: &Path, file: &Path) -> Result<Pack, String> {
    let kind = kind_of(file)?;
    let dir = home.join(kind.folder());
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = file.file_name().ok_or("A pack file has a name")?;
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy();
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let target = (1..)
        .map(|n| match n {
            1 => dir.join(name),
            n => dir.join(format!("{stem} ({n}){ext}")),
        })
        .find(|p| !p.exists())
        .unwrap();
    fs::copy(file, &target).map_err(|e| format!("Could not copy {}: {e}", file.display()))?;
    read(&target, kind, &[], false)
        .ok_or_else(|| format!("{} is not a pack the game reads", target.display()))
}

/// Turns the pack off and moves it to the system's trash.
pub fn remove(home: &Path, pack: &Pack) -> Result<(), String> {
    if pack.enabled {
        set_enabled(home, pack, false)?;
    }
    crate::desktop_seams::to_trash(&pack.path)
        .map_err(|e| format!("Could not move {} to the trash: {e}", pack.file))
}

#[cfg(test)]
#[path = "packs/tests.rs"]
mod tests;
