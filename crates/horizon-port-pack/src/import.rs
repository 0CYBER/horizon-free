//! Step 1, import: a Modrinth `.mrpack`, a CurseForge zip, a Prism / MultiMC zip,
//! an instance folder, or a Crash Assistant `modlist.json` to `pack.json`.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Pack {
    pub name: String,
    /// `mrpack`, `curseforge`, `prism` or `instance`.
    pub format: String,
    pub minecraft: String,
    /// `neoforge`, `forge`, `fabric` or `quilt`.
    pub loader: String,
    pub loader_version: String,
    pub files: Vec<PackFile>,
    /// Override files by top folder (`config`, `kubejs`, ...).
    pub overrides: BTreeMap<String, usize>,
    /// A CurseForge zip's files by project and file id only: how many its
    /// manifest lists, when the files came from the pack's own mod list.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub curseforge_files: usize,
    /// A Tectonic config we could not stage from the imported source. Prevents Port from treating
    /// a missing staged file as the user's defaults (or reusing a stale staged config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tectonic_config_error: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Where Crash Assistant keeps its list in an instance (and in the
/// overrides of packs that ship it, such as All the Mods 10).
pub const MODLIST: &str = "config/crash_assistant/modlist.json";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PackFile {
    /// Path in the instance (`mods/create-1.21.1-6.0.4.jar`).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    /// `required`, `optional` or `unsupported`; empty when not stated.
    pub client: String,
    pub server: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<String>,
    /// CurseForge project and file ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curseforge: Option<(u64, u64)>,
    /// The mod id, name and version a mod list states (`modlist.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The jar on disk, from an instance or staged from a Prism archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jar: Option<PathBuf>,
}

impl PackFile {
    /// `mods`, `resourcepacks`, `shaderpacks`, `datapacks`...
    pub fn kind(&self) -> &str {
        self.path.split('/').next().unwrap_or("")
    }
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

const LOADERS: [(&str, &str); 4] = [
    ("neoforge", "neoforge"),
    ("forge", "forge"),
    ("fabric-loader", "fabric"),
    ("quilt-loader", "quilt"),
];

pub fn import(path: &Path) -> Result<Pack, String> {
    import_with_jars(path, None)
}

pub(crate) fn import_with_jars(path: &Path, work: Option<&Path>) -> Result<Pack, String> {
    if path.is_dir() {
        return instance(path);
    }
    if path.extension().is_some_and(|e| e == "json") {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let list: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        return modlist(&list);
    }
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = crate::zip_intake::open(file).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(index) = read_json(&mut zip, "modrinth.index.json")? {
        return Ok(mrpack(&index, &names(&zip)?));
    }
    if let Some(manifest) = read_json(&mut zip, "manifest.json")? {
        let mut pack = curseforge(&manifest, &names(&zip)?);
        // The manifest names files only by CurseForge ids, which need a key
        // to resolve; the pack's own mod list names them and gives their
        // SHA-1s, so Modrinth can answer for most.
        let root = manifest["overrides"].as_str().unwrap_or("overrides");
        if let Some(list) = read_json(&mut zip, &format!("{root}/{MODLIST}"))? {
            pack.curseforge_files = pack.files.len();
            pack.files = modlist(&list)?.files;
        }
        return Ok(pack);
    }
    let names = names(&zip)?;
    if let Some((root, game)) = prism_archive_layout(&names)? {
        return prism_archive(path, &mut zip, &names, root, &game, work);
    }
    Err(format!(
        "{}: no Modrinth, CurseForge or Prism pack metadata",
        path.display()
    ))
}

const MAX_TECTONIC_CONFIG: u64 = 1 << 20;

/// Stages only the world-generation config used by the Tectonic data-pack conversion.
/// Pack import deliberately does not copy arbitrary config overrides into the work folder.
pub(crate) fn stage_tectonic_config(source: &Path, work: &Path, pack: &Pack) -> Result<(), String> {
    // Read before touching the destination: `source` and `work` may be the same instance.
    let bytes = if source.is_dir() {
        read_instance_tectonic_config(source)?
    } else {
        read_archive_tectonic_config(source, pack)?
    };
    let out = work.join("config/tectonic.json");
    let parent = out.parent().ok_or("config/tectonic.json: no parent")?;
    match fs::symlink_metadata(parent) {
        Ok(_) => crate::resourcepacks::directory(work, parent)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", parent.display())),
    }
    match fs::symlink_metadata(&out) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(format!(
                "{}: expected an ordinary config file",
                out.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", out.display())),
    }

    let Some(bytes) = bytes else {
        match fs::remove_file(&out) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", out.display())),
        }
        return Ok(());
    };
    crate::resourcepacks::directory(work, parent)?;
    fs::write(&out, bytes).map_err(|e| format!("{}: {e}", out.display()))
}

fn read_instance_tectonic_config(source: &Path) -> Result<Option<Vec<u8>>, String> {
    let source_meta =
        fs::symlink_metadata(source).map_err(|error| format!("{}: {error}", source.display()))?;
    if !source_meta.is_dir() || source_meta.file_type().is_symlink() {
        return Err(format!(
            "{}: expected an ordinary instance folder",
            source.display()
        ));
    }
    let game = game_dir(source)?;
    for directory in [game.clone(), game.join("config")] {
        match fs::symlink_metadata(&directory) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(format!(
                    "{}: symbolic links and non-directories are not allowed in config selection",
                    directory.display()
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", directory.display())),
        }
    }
    let path = game.join("config/tectonic.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!(
            "{}: expected an ordinary config file",
            path.display()
        ));
    }
    if meta.len() > MAX_TECTONIC_CONFIG {
        return Err(format!("{}: config exceeds 1 MiB", path.display()));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?
        .take(MAX_TECTONIC_CONFIG + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_TECTONIC_CONFIG {
        return Err(format!("{}: config exceeds 1 MiB", path.display()));
    }
    Ok(Some(bytes))
}

fn read_archive_tectonic_config(source: &Path, pack: &Pack) -> Result<Option<Vec<u8>>, String> {
    if !matches!(pack.format.as_str(), "mrpack" | "curseforge" | "prism") {
        return Ok(None);
    }
    let file = fs::File::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let mut zip =
        crate::zip_intake::open(file).map_err(|e| format!("{}: {e}", source.display()))?;
    crate::resourcepacks::reject_duplicate_entries(&zip)?;
    let names = names(&zip)?;
    let roots: Vec<String> = match pack.format.as_str() {
        "mrpack" => ["overrides/", "client-overrides/", "server-overrides/"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "curseforge" => {
            let manifest = read_json(&mut zip, "manifest.json")?
                .ok_or("CurseForge archive has no manifest.json")?;
            let root = manifest["overrides"].as_str().unwrap_or("overrides");
            crate::resourcepacks::check_path(root.trim_end_matches('/'))?;
            vec![format!("{}/", root.trim_end_matches('/'))]
        }
        "prism" => {
            let (_, game) = prism_archive_layout(&names)?.ok_or("missing Prism instance")?;
            vec![game]
        }
        _ => Vec::new(),
    };

    let mut selected = None;
    for root in roots {
        let expected = format!("{root}config/tectonic.json");
        let matches: Vec<usize> = names
            .iter()
            .enumerate()
            .filter(|(_, raw)| raw.replace('\\', "/") == expected)
            .map(|(index, _)| index)
            .collect();
        if matches.len() > 1 {
            return Err(format!("{expected}: duplicate normalized config paths"));
        }
        let Some(index) = matches.first().copied() else {
            continue;
        };
        let mut entry = zip.by_index(index).map_err(|e| e.to_string())?;
        let raw = entry
            .name()
            .map_err(|error| error.to_string())?
            .replace('\\', "/");
        crate::resourcepacks::check_path(raw.trim_end_matches('/'))?;
        if entry
            .unix_mode()
            .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
        {
            return Err(format!("{raw}: config symlink refused"));
        }
        if entry.size() > MAX_TECTONIC_CONFIG {
            return Err(format!("{raw}: config exceeds 1 MiB"));
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry
            .by_ref()
            .take(MAX_TECTONIC_CONFIG + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{raw}: {e}"))?;
        if bytes.len() as u64 > MAX_TECTONIC_CONFIG {
            return Err(format!("{raw}: config exceeds 1 MiB"));
        }
        // Later override roots take precedence, as in the existing staging order.
        selected = Some(bytes);
    }
    Ok(selected)
}

/// The archive prefix of the instance and its game directory. Prism exports may
/// put the instance at the archive root or inside one named directory.
pub fn prism_archive_layout<S: AsRef<str>>(names: &[S]) -> Result<Option<(&str, String)>, String> {
    let mut roots = names.iter().filter_map(|name| {
        let root = name.as_ref().strip_suffix("mmc-pack.json")?;
        if root.is_empty() {
            return Some(root);
        }
        let folder = root.strip_suffix('/')?;
        (!folder.is_empty() && !folder.contains('/')).then_some(root)
    });
    let Some(root) = roots.next() else {
        return Ok(None);
    };
    if roots.next().is_some() {
        return Err("the archive contains more than one Prism instance".into());
    }
    if !root.is_empty() {
        crate::resourcepacks::check_path(root.trim_end_matches('/'))?;
    }
    let game = [".minecraft/", "minecraft/", ""]
        .into_iter()
        .map(|folder| format!("{root}{folder}"))
        .find(|prefix| {
            names.iter().any(|name| {
                name.as_ref().strip_prefix(prefix).is_some_and(|rest| {
                    rest.starts_with("mods/") || rest.starts_with("resourcepacks/")
                })
            })
        })
        .unwrap_or_else(|| root.to_owned());
    Ok(Some((root, game)))
}

fn prism_archive(
    source: &Path,
    zip: &mut crate::zip_intake::Archive<fs::File>,
    names: &[String],
    root: &str,
    game: &str,
    work: Option<&Path>,
) -> Result<Pack, String> {
    let mmc = read_json(zip, &format!("{root}mmc-pack.json"))?
        .ok_or("Prism archive has no readable mmc-pack.json")?;
    let name = if root.is_empty() {
        source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        root.trim_end_matches('/').to_owned()
    };
    let mut pack = Pack {
        name,
        format: "prism".into(),
        ..Pack::default()
    };
    prism_components(&mut pack, &mmc);
    if pack.minecraft.is_empty() {
        return Err("mmc-pack.json does not name a Minecraft version".into());
    }
    if work.is_some() {
        crate::resourcepacks::reject_duplicate_entries(zip)?;
    }
    let prefix = format!("{game}mods/");
    let mut budget = crate::entry::Budget::archive();
    for raw in names {
        let Some(name) = raw
            .strip_prefix(&prefix)
            .filter(|name| name.ends_with(".jar") && !name.contains('/'))
        else {
            continue;
        };
        crate::resourcepacks::check_path(name)?;
        let mut file = PackFile {
            path: format!("mods/{name}"),
            ..PackFile::default()
        };
        if let Some(work) = work {
            let entry = zip.by_name(raw).map_err(|e| format!("{raw}: {e}"))?;
            if entry
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
            {
                return Err(format!("{raw}: expected a regular mod jar"));
            }
            let size = entry.size();
            let bytes = budget
                .read(entry, size, crate::fetch::MAX_JAR)
                .map_err(|e| format!("{raw}: {e}"))?;
            let sha1 = sha1_hex(&bytes);
            // A reimport can reuse identical jars without overwriting a different pack version.
            let folder = work.join("jars").join(&sha1);
            crate::resourcepacks::directory(work, &folder)?;
            let dest = folder.join(name);
            crate::fetch::store_download(bytes.as_slice(), Some(&sha1), &dest, true)
                .map_err(|e| format!("{}: {e}", dest.display()))?;
            file.sha1 = Some(sha1);
            file.jar = Some(dest);
        }
        pack.files.push(file);
    }
    pack.files.sort_by(|a, b| a.path.cmp(&b.path));
    for top in ["config", "kubejs", "defaultconfigs", "datapacks"] {
        let prefix = format!("{game}{top}/");
        let count = names
            .iter()
            .filter(|name| name.starts_with(&prefix) && !name.ends_with('/'))
            .count();
        if count > 0 {
            pack.overrides.insert(top.into(), count);
        }
    }
    Ok(pack)
}

fn names(zip: &crate::zip_intake::Archive<fs::File>) -> Result<Vec<String>, String> {
    zip.file_names()
        .map(|name| name.map(|name| name.into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
}

fn read_json(
    zip: &mut crate::zip_intake::Archive<fs::File>,
    name: &str,
) -> Result<Option<Value>, String> {
    let Ok(entry) = zip.by_name(name) else {
        return Ok(None);
    };
    let declared = entry.size();
    let text = crate::entry::read_text(entry, declared, crate::entry::MAX_TEXT)
        .map_err(|e| format!("{name}: {e}"))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map(Some)
        .map_err(|e| format!("{name}: {e}"))
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Override files by top folder, below any of `roots`.
fn overrides(names: &[String], roots: &[&str]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for name in names.iter().filter(|n| !n.ends_with('/')) {
        for root in roots {
            if let Some(rest) = name.strip_prefix(root).and_then(|r| r.strip_prefix('/')) {
                let top = rest.split('/').next().unwrap_or(rest);
                *out.entry(top.to_owned()).or_default() += 1;
            }
        }
    }
    out
}

pub fn mrpack(index: &Value, names: &[String]) -> Pack {
    let deps = &index["dependencies"];
    let (loader, loader_version) = LOADERS
        .iter()
        .find_map(|(key, name)| Some((name.to_string(), deps.get(*key)?.as_str()?.to_owned())))
        .unwrap_or_default();
    let files = index["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| PackFile {
            path: str_of(f, "path"),
            sha1: f["hashes"]["sha1"].as_str().map(str::to_owned),
            client: str_of(&f["env"], "client"),
            server: str_of(&f["env"], "server"),
            downloads: f["downloads"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str().map(str::to_owned))
                .collect(),
            ..PackFile::default()
        })
        .collect();
    Pack {
        name: str_of(index, "name"),
        format: "mrpack".into(),
        minecraft: str_of(deps, "minecraft"),
        loader,
        loader_version,
        files,
        overrides: overrides(
            names,
            &["overrides", "client-overrides", "server-overrides"],
        ),
        ..Pack::default()
    }
}

pub fn curseforge(manifest: &Value, names: &[String]) -> Pack {
    let primary = manifest["minecraft"]["modLoaders"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|l| l["primary"].as_bool().unwrap_or(true))
        .map(|l| str_of(l, "id"))
        .unwrap_or_default();
    let (loader, loader_version) = primary.split_once('-').unwrap_or((&primary, ""));
    let files = manifest["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let (p, id) = (f["projectID"].as_u64(), f["fileID"].as_u64());
            PackFile {
                path: format!("mods/curseforge-{}-{}", p.unwrap_or(0), id.unwrap_or(0)),
                // CurseForge states no side; its API needs a key, so names
                // come from the user's installed instance (import that).
                curseforge: p.zip(id),
                ..PackFile::default()
            }
        })
        .collect();
    let root = manifest["overrides"].as_str().unwrap_or("overrides");
    Pack {
        name: str_of(manifest, "name"),
        format: "curseforge".into(),
        minecraft: str_of(&manifest["minecraft"], "version"),
        loader: loader.to_owned(),
        loader_version: loader_version.to_owned(),
        files,
        overrides: overrides(names, &[root]),
        ..Pack::default()
    }
}

/// Crash Assistant's `config/crash_assistant/modlist.json`: jar name → mod
/// id, name, version and Modrinth SHA-1, with the loader as an entry of its
/// own. NeoForge `21.1.x` runs Minecraft 1.21.1, `26.3.0.x` runs 26.3.
pub fn modlist(list: &Value) -> Result<Pack, String> {
    let entries = list.as_object().ok_or("modlist.json: not an object")?;
    let mut pack = Pack {
        name: "modlist".into(),
        format: "modlist".into(),
        ..Pack::default()
    };
    for (key, e) in entries {
        let jar = e["jarName"].as_str().unwrap_or(key);
        if jar.ends_with("(modloader)") {
            let version = str_of(e, "version");
            let (loader, v) = version.split_once('-').unwrap_or(("", &version));
            pack.loader = loader.to_owned();
            pack.loader_version = v.to_owned();
            if loader == "neoforge"
                && let Some(minecraft) = neoforge_minecraft(v)
            {
                pack.minecraft = minecraft;
            }
            continue;
        }
        let folder = if jar.ends_with(".zip") {
            "datapacks"
        } else {
            "mods"
        };
        let text = |k: &str| e[k].as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        pack.files.push(PackFile {
            path: format!("{folder}/{jar}"),
            sha1: text("modrinthHash"),
            mod_id: text("modId"),
            name: text("name"),
            version: text("version"),
            ..PackFile::default()
        });
    }
    pack.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(pack)
}

/// The Minecraft version a NeoForge version plays. Before Minecraft's year versions NeoForge is
/// `{minor}.{patch}.{build}` (`21.1.259` plays 1.21.1, `21.0.167` plays 1.21); since them it is
/// `{year}.{drop}.{patch}.{build}` (`26.3.0.115` plays 26.3, `26.1.2.7` plays 26.1.2), as the
/// launcher's `neoforge_prefix` writes it.
fn neoforge_minecraft(version: &str) -> Option<String> {
    let mut parts = version.split('.');
    let (a, b) = (parts.next()?, parts.next()?);
    if a.parse::<u32>().is_ok_and(|year| year >= 26) {
        return Some(match parts.next() {
            Some(patch) if patch != "0" => format!("{a}.{b}.{patch}"),
            _ => format!("{a}.{b}"),
        });
    }
    Some(if b == "0" {
        format!("1.{a}")
    } else {
        format!("1.{a}.{b}")
    })
}

fn prism_components(pack: &mut Pack, mmc: &Value) {
    for c in mmc["components"].as_array().into_iter().flatten() {
        let version = str_of(c, "version");
        match c["uid"].as_str().unwrap_or("") {
            "net.minecraft" => pack.minecraft = version,
            "net.neoforged" => (pack.loader, pack.loader_version) = ("neoforge".into(), version),
            "net.minecraftforge" => (pack.loader, pack.loader_version) = ("forge".into(), version),
            "net.fabricmc.fabric-loader" => {
                (pack.loader, pack.loader_version) = ("fabric".into(), version)
            }
            "org.quiltmc.quilt-loader" => {
                (pack.loader, pack.loader_version) = ("quilt".into(), version)
            }
            _ => {}
        }
    }
}

/// A Prism / MultiMC instance (`mmc-pack.json`), a game folder, or a
/// folder of jars: the jars on disk, hashed.
fn instance(dir: &Path) -> Result<Pack, String> {
    let mut pack = Pack {
        name: dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        format: "instance".into(),
        ..Pack::default()
    };
    if let Ok(text) = fs::read_to_string(dir.join("mmc-pack.json")) {
        let mmc: Value = serde_json::from_str(&text).map_err(|e| format!("mmc-pack.json: {e}"))?;
        prism_components(&mut pack, &mmc);
    }
    // A CurseForge app instance has no `mmc-pack.json`; fill only when that
    // file gave no Minecraft version, so Prism behaviour is unchanged.
    if pack.minecraft.is_empty()
        && let Some((minecraft, loader, loader_version)) = curseforge_instance_target(dir)
    {
        (pack.minecraft, pack.loader, pack.loader_version) = (minecraft, loader, loader_version);
    }
    let game = game_dir(dir)?;
    let mods = if game.join("mods").is_dir() {
        game.join("mods")
    } else {
        game.clone()
    };
    let mut jars: Vec<PathBuf> = fs::read_dir(&mods)
        .map_err(|e| format!("{}: {e}", mods.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jar"))
        .collect();
    jars.sort();
    for jar in jars {
        let bytes = fs::read(&jar).map_err(|e| format!("{}: {e}", jar.display()))?;
        pack.files.push(PackFile {
            path: format!(
                "mods/{}",
                jar.file_name().unwrap_or_default().to_string_lossy()
            ),
            sha1: Some(sha1_hex(&bytes)),
            jar: Some(jar),
            ..PackFile::default()
        });
    }
    for top in ["config", "kubejs", "defaultconfigs", "datapacks"] {
        let n = count_files(&game.join(top));
        if n > 0 {
            pack.overrides.insert(top.into(), n);
        }
    }
    Ok(pack)
}

/// The Minecraft version, loader and loader version a CurseForge app
/// instance records, or `None` when it has neither file or they are
/// unreadable. `minecraftinstance.json` is the app's record of what the
/// instance runs and wins over `manifest.json`, the pack author's copy,
/// which goes stale when the player changes the game version or loader in the
/// app (and which a custom profile never has). The triple comes from one
/// file, never mixed.
pub fn curseforge_instance_target(dir: &Path) -> Option<(String, String, String)> {
    let read = |name: &str| -> Option<Value> {
        let text = fs::read_to_string(dir.join(name)).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    };
    let from_instance = read("minecraftinstance.json").map(|v| {
        let minecraft = str_of(&v, "gameVersion");
        let id = str_of(&v["baseModLoader"], "name");
        let (loader, version) = id.split_once('-').unwrap_or((&id, ""));
        // Fabric and Quilt ids end in the Minecraft version
        // (`fabric-0.16.14-1.21.5`); it is not part of the loader's own.
        let version = version
            .strip_suffix(minecraft.as_str())
            .and_then(|v| v.strip_suffix('-'))
            .unwrap_or(version);
        (minecraft, loader.to_owned(), version.to_owned())
    });
    let from_manifest = || {
        read("manifest.json").map(|m| {
            let pack = curseforge(&m, &[]);
            (pack.minecraft, pack.loader, pack.loader_version)
        })
    };
    from_instance
        .filter(|(minecraft, ..)| !minecraft.is_empty())
        .or_else(|| from_manifest().filter(|(minecraft, ..)| !minecraft.is_empty()))
}

/// Resolve the game root for both mod and resource-pack instance imports.
pub(crate) fn game_dir(dir: &Path) -> Result<PathBuf, String> {
    [".minecraft", "minecraft", "."]
        .iter()
        .map(|g| dir.join(g))
        .find(|g| g.join("mods").is_dir() || g.join("resourcepacks").is_dir())
        .or_else(|| dir.read_dir().is_ok().then(|| dir.to_path_buf()))
        .ok_or_else(|| format!("{}: no game folder", dir.display()))
}

fn count_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let p = e.path();
            if p.is_dir() { count_files(&p) } else { 1 }
        })
        .sum()
}

pub fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::Digest;
    sha1::Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stages_only_the_highest_priority_tectonic_config_and_removes_stale_config() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root =
            std::env::temp_dir().join(format!("port-pack-tectonic-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("pack.mrpack");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        for (path, text) in [
            (
                "overrides/config/tectonic.json",
                r#"{"general":{"snow_start_offset":160}}"#,
            ),
            (
                "client-overrides/config/tectonic.json",
                r#"{"general":{"snow_start_offset":180}}"#,
            ),
            (
                "server-overrides/config/tectonic.json",
                r#"{"general":{"snow_start_offset":200}}"#,
            ),
            ("overrides/config/other.json", "{}"),
        ] {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let work = root.join("work");
        let pack = Pack {
            format: "mrpack".into(),
            ..Pack::default()
        };
        stage_tectonic_config(&archive, &work, &pack).unwrap();
        let config: Value =
            serde_json::from_slice(&fs::read(work.join("config/tectonic.json")).unwrap()).unwrap();
        assert_eq!(config["general"]["snow_start_offset"], 200);
        assert!(!work.join("config/other.json").exists());

        let empty = root.join("empty.mrpack");
        let mut zip = ZipWriter::new(fs::File::create(&empty).unwrap());
        zip.start_file("overrides/config/other.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        stage_tectonic_config(&empty, &work, &pack).unwrap();
        assert!(!work.join("config/tectonic.json").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staging_an_instance_into_itself_keeps_its_tectonic_config() {
        let root = std::env::temp_dir().join(format!(
            "port-pack-tectonic-self-import-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let expected = br#"{"general":{"snow_start_offset":240}}"#;
        fs::write(root.join("config/tectonic.json"), expected).unwrap();
        stage_tectonic_config(
            &root,
            &root,
            &Pack {
                format: "instance".into(),
                ..Pack::default()
            },
        )
        .unwrap();
        assert_eq!(
            fs::read(root.join("config/tectonic.json")).unwrap(),
            expected
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_config_rejects_duplicate_normalized_paths_without_replacing_staged_config() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = std::env::temp_dir().join(format!(
            "port-pack-tectonic-duplicate-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work/config")).unwrap();
        let old = br#"{"general":{"snow_start_offset":100}}"#;
        fs::write(root.join("work/config/tectonic.json"), old).unwrap();
        let archive = root.join("duplicate.mrpack");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        for (path, value) in [
            ("overrides/config/tectonic.json", b"{}".as_slice()),
            (
                "overrides\\config\\tectonic.json",
                br#"{"general":{"mod_enabled":false}}"#,
            ),
        ] {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(value).unwrap();
        }
        zip.finish().unwrap();
        let error = stage_tectonic_config(
            &archive,
            &root.join("work"),
            &Pack {
                format: "mrpack".into(),
                ..Pack::default()
            },
        )
        .unwrap_err();
        assert!(
            error.contains("duplicate normalized config paths"),
            "{error}"
        );
        assert_eq!(
            fs::read(root.join("work/config/tectonic.json")).unwrap(),
            old
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn import_persists_a_rejected_config_for_the_port_step() {
        let source = instance_with("rejected-tectonic-config", &[]);
        fs::create_dir_all(source.join("config")).unwrap();
        fs::write(
            source.join("config/tectonic.json"),
            vec![b' '; MAX_TECTONIC_CONFIG as usize + 1],
        )
        .unwrap();
        let work = source.with_file_name(format!(
            "{}-work",
            source.file_name().unwrap().to_string_lossy()
        ));
        let pack = crate::pipeline::import(&source, &work, &|_| {}).unwrap();
        assert!(
            pack.tectonic_config_error
                .as_deref()
                .is_some_and(|error| error.contains("config exceeds 1 MiB"))
        );
        let saved: Pack = crate::pipeline::read_json(&work.join("pack.json")).unwrap();
        assert_eq!(saved.tectonic_config_error, pack.tectonic_config_error);
        fs::remove_dir_all(source).unwrap();
        fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn prism_zip_feeds_the_native_port_inventory() {
        use std::io::{Cursor, Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = instance_with("prism-zip", &[]);
        let archive = root.join("pack.zip");
        let mut jar = ZipWriter::new(Cursor::new(Vec::new()));
        jar.start_file("mcmod.info", SimpleFileOptions::default())
            .unwrap();
        jar.write_all(br#"[{"modid":"example","version":"1.0"}]"#)
            .unwrap();
        let jar = jar.finish().unwrap().into_inner();
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        let metadata = json!({"components": [
            {"uid": "net.minecraft", "version": "1.7.10"},
            {"uid": "net.minecraftforge", "version": "10.13.4.1614"}
        ]});
        for (path, bytes) in [
            (
                "Example Pack/mmc-pack.json",
                metadata.to_string().as_bytes(),
            ),
            ("Example Pack/.minecraft/mods/example.jar", jar.as_slice()),
            (
                "Example Pack/.minecraft/config/example/settings.cfg",
                b"settings",
            ),
            (
                "Example Pack/.minecraft/resourcepacks/Example/pack.mcmeta",
                b"{}",
            ),
            ("Example Pack/libraries/loader.jar", b"not a mod"),
        ] {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();

        let work = root.join("work");
        let log = &|_| {};
        let preview = import(&archive).unwrap();
        assert_eq!(preview.name, "Example Pack");
        assert!(preview.files[0].jar.is_none());
        let pack = crate::pipeline::import(&archive, &work, log).unwrap();
        assert_eq!(pack.minecraft, "1.7.10");
        assert_eq!(pack.loader, "forge");
        assert_eq!(pack.loader_version, "10.13.4.1614");
        assert_eq!(pack.overrides, BTreeMap::from([("config".into(), 1)]));
        assert_eq!(pack.files.len(), 1);
        assert_eq!(pack.files[0].path, "mods/example.jar");
        assert_eq!(pack.files[0].sha1.as_deref(), Some(sha1_hex(&jar).as_str()));
        assert_eq!(fs::read(pack.files[0].jar.as_ref().unwrap()).unwrap(), jar);
        let rows = crate::pipeline::inventory(&work, true, log).unwrap();
        assert_eq!(rows[0].key, "example");
        assert!(work.join("resourcepacks/Example/pack.mcmeta").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prism_zip_refuses_unsafe_mod_basenames_before_staging() {
        use std::io::{Cursor, Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        for (tag, name) in [
            ("backslash", "nested\\example.jar"),
            ("drive-colon", "C:example.jar"),
            ("dot-components", "..\\example.jar"),
        ] {
            let root = instance_with(&format!("prism-zip-{tag}"), &[]);
            let archive = root.join("pack.zip");
            let mut jar = ZipWriter::new(Cursor::new(Vec::new()));
            jar.start_file("mcmod.info", SimpleFileOptions::default())
                .unwrap();
            jar.write_all(br#"[{"modid":"example","version":"1.0"}]"#)
                .unwrap();
            let jar = jar.finish().unwrap().into_inner();
            let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
            let metadata = json!({"components": [
                {"uid": "net.minecraft", "version": "1.7.10"},
                {"uid": "net.minecraftforge", "version": "10.13.4.1614"}
            ]});
            let mod_path = format!("Example Pack/.minecraft/mods/{name}");
            for (path, bytes) in [
                (
                    "Example Pack/mmc-pack.json",
                    metadata.to_string().as_bytes(),
                ),
                (mod_path.as_str(), jar.as_slice()),
            ] {
                zip.start_file(path, SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();

            let original = fs::read(&archive).unwrap();
            let work = root.join("work");
            let error = crate::pipeline::import(&archive, &work, &|_| {}).unwrap_err();
            assert!(
                error.contains("unsafe resource-pack path"),
                "{tag}: {error}"
            );
            assert_eq!(count_files(&work), 0, "{tag}: staged a file");
            // Outside work only the archive and the fixture's own empty mods folder exist, both
            // unchanged by the refusal.
            let fixture_mods = root.join("mods");
            assert_eq!(count_files(&fixture_mods), 0, "{tag}: wrote into mods");
            for entry in fs::read_dir(&root).unwrap() {
                let path = entry.unwrap().path();
                assert!(
                    path == archive || path == work || path == fixture_mods,
                    "{tag}: {path:?}"
                );
            }
            assert_eq!(fs::read(&archive).unwrap(), original, "{tag}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn prism_archive_layout_rejects_ambiguous_or_unsafe_roots() {
        assert!(prism_archive_layout(&["a/mmc-pack.json", "b/mmc-pack.json"]).is_err());
        assert!(prism_archive_layout(&["../mmc-pack.json"]).is_err());
        assert_eq!(
            prism_archive_layout(&["mmc-pack.json", "minecraft/mods/example.jar"]).unwrap(),
            Some(("", "minecraft/".into())),
        );
    }

    #[test]
    fn reads_an_mrpack_index() {
        let index = json!({"name": "Small", "dependencies": {"minecraft": "1.21.1", "neoforge": "21.1.233"},
            "files": [{"path": "mods/create.jar", "hashes": {"sha1": "ab"}, "env": {"client": "required", "server": "required"},
                "downloads": ["https://cdn.modrinth.com/create.jar"]},
                {"path": "resourcepacks/look.zip", "hashes": {"sha1": "cd"}}]});
        let names = [
            "overrides/config/a.toml",
            "overrides/config/b/c.toml",
            "client-overrides/kubejs/x.js",
            "overrides/",
        ]
        .map(String::from);
        let p = mrpack(&index, &names);
        assert_eq!(
            (
                p.minecraft.as_str(),
                p.loader.as_str(),
                p.loader_version.as_str()
            ),
            ("1.21.1", "neoforge", "21.1.233")
        );
        assert_eq!(p.files.len(), 2);
        assert_eq!(
            (p.files[0].kind(), p.files[0].file_name()),
            ("mods", "create.jar")
        );
        assert_eq!(p.files[0].sha1.as_deref(), Some("ab"));
        assert_eq!(p.files[1].kind(), "resourcepacks");
        assert_eq!(
            p.overrides,
            BTreeMap::from([("config".into(), 2), ("kubejs".into(), 1)])
        );
    }

    #[test]
    fn reads_a_crash_assistant_mod_list() {
        let list = serde_json::json!({
            "neoforge-21.1.259 (modloader)": {"jarName": "neoforge-21.1.259 (modloader)",
                "modId": "neoforge", "version": "neoforge-21.1.259"},
            "mcw-doors-1.1.2.jar": {"jarName": "mcw-doors-1.1.2.jar", "modId": "mcwdoors",
                "modrinthHash": "0123456789abcdef0123456789abcdef01234567"},
            "sawmill.zip": {"jarName": "sawmill.zip"}
        });
        let pack = modlist(&list).unwrap();
        assert_eq!(
            (
                pack.minecraft.as_str(),
                pack.loader.as_str(),
                pack.loader_version.as_str()
            ),
            ("1.21.1", "neoforge", "21.1.259")
        );
        let paths: Vec<&str> = pack.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["datapacks/sawmill.zip", "mods/mcw-doors-1.1.2.jar"]);
        assert!(pack.files[1].sha1.is_some());
        assert_eq!(pack.files[1].mod_id.as_deref(), Some("mcwdoors"));
    }

    /// NeoForge's year versions play Minecraft's year versions: `26.3.0.115` is 26.3, not 1.26.3.
    #[test]
    fn a_neoforge_mod_list_names_the_minecraft_its_version_plays() {
        for (neoforge, minecraft) in [
            ("21.1.259", "1.21.1"),
            ("21.0.167", "1.21"),
            ("26.3.0.115", "26.3"),
            ("26.1.2.7", "26.1.2"),
            ("26.1.0.3", "26.1"),
        ] {
            let key = format!("neoforge-{neoforge} (modloader)");
            let mut list = serde_json::Map::new();
            list.insert(
                key.clone(),
                json!({"jarName": key, "modId": "neoforge", "version": format!("neoforge-{neoforge}")}),
            );
            let pack = modlist(&Value::Object(list)).unwrap();
            assert_eq!(pack.minecraft, minecraft, "{neoforge}");
            assert_eq!(pack.loader_version, neoforge);
        }
    }

    #[test]
    fn reads_a_curseforge_manifest() {
        let manifest = json!({"name": "CF", "overrides": "overrides",
            "minecraft": {"version": "1.21.1", "modLoaders": [{"id": "neoforge-21.1.259", "primary": true}]},
            "files": [{"projectID": 238222, "fileID": 5101366, "required": true}]});
        let p = curseforge(&manifest, &["overrides/kubejs/server_scripts/a.js".into()]);
        assert_eq!(
            (p.loader.as_str(), p.loader_version.as_str()),
            ("neoforge", "21.1.259")
        );
        assert_eq!(p.files[0].curseforge, Some((238222, 5101366)));
        assert_eq!(p.overrides["kubejs"], 1);
    }

    /// An instance folder holding the given files and an empty `mods/`.
    fn instance_with(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-cf-inst-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        for (name, text) in files {
            fs::write(dir.join(name), text).unwrap();
        }
        dir
    }

    fn target(pack: &Pack) -> (&str, &str, &str) {
        (&pack.minecraft, &pack.loader, &pack.loader_version)
    }

    #[test]
    fn a_curseforge_instance_names_its_version_and_loader() {
        let neo = instance_with(
            "neo",
            &[(
                "minecraftinstance.json",
                r#"{"gameVersion": "1.21.1", "baseModLoader": {"name": "neoforge-21.1.133"}}"#,
            )],
        );
        // Fabric's id ends in the Minecraft version, which is not the loader's.
        let fabric = instance_with(
            "fabric",
            &[(
                "minecraftinstance.json",
                r#"{"gameVersion": "1.21.5", "baseModLoader": {"name": "fabric-0.16.14-1.21.5"}}"#,
            )],
        );
        // Only a manifest, with a byte order mark.
        let manifest = instance_with(
            "manifest",
            &[(
                "manifest.json",
                "\u{feff}{\"minecraft\": {\"version\": \"1.20.1\", \"modLoaders\": [{\"id\": \"forge-47.2.0\", \"primary\": true}]}}",
            )],
        );
        assert_eq!(
            target(&import(&neo).unwrap()),
            ("1.21.1", "neoforge", "21.1.133")
        );
        assert_eq!(
            target(&import(&fabric).unwrap()),
            ("1.21.5", "fabric", "0.16.14")
        );
        assert_eq!(
            target(&import(&manifest).unwrap()),
            ("1.20.1", "forge", "47.2.0")
        );
        for dir in [neo, fabric, manifest] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn loader_ids_without_a_minecraft_suffix_or_loader_are_kept_whole() {
        let cases = [
            (
                "1.21.5",
                r#"{"name": "fabric-0.16.14"}"#,
                ("1.21.5", "fabric", "0.16.14"),
            ),
            (
                "1.21.5",
                r#"{"name": "quilt-0.26.0-1.21.5"}"#,
                ("1.21.5", "quilt", "0.26.0"),
            ),
            ("1.21.5", "null", ("1.21.5", "", "")),
        ];
        for (i, (game, loader, expected)) in cases.into_iter().enumerate() {
            let dir = instance_with(
                &format!("edge{i}"),
                &[(
                    "minecraftinstance.json",
                    &format!(r#"{{"gameVersion": "{game}", "baseModLoader": {loader}}}"#),
                )],
            );
            assert_eq!(target(&import(&dir).unwrap()), expected);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn minecraftinstance_wins_over_a_stale_manifest() {
        let dir = instance_with(
            "both",
            &[
                (
                    "manifest.json",
                    r#"{"minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-47.2.0"}]}}"#,
                ),
                (
                    "minecraftinstance.json",
                    r#"{"gameVersion": "1.21.1", "baseModLoader": {"name": "neoforge-21.1.133"}}"#,
                ),
            ],
        );
        assert_eq!(
            target(&import(&dir).unwrap()),
            ("1.21.1", "neoforge", "21.1.133")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn broken_curseforge_files_leave_the_import_working() {
        // A broken minecraftinstance.json falls back to the manifest; a
        // broken manifest too leaves the target empty but the jars imported.
        let fallback = instance_with(
            "fallback",
            &[
                ("minecraftinstance.json", "{not json"),
                (
                    "manifest.json",
                    r#"{"minecraft": {"version": "1.21.1", "modLoaders": [{"id": "neoforge-21.1.133"}]}}"#,
                ),
            ],
        );
        let broken = instance_with(
            "broken",
            &[
                ("minecraftinstance.json", "{not json"),
                ("manifest.json", ""),
            ],
        );
        fs::write(broken.join("mods/a.jar"), b"jar").unwrap();
        assert_eq!(
            target(&import(&fallback).unwrap()),
            ("1.21.1", "neoforge", "21.1.133")
        );
        let pack = import(&broken).unwrap();
        assert_eq!(target(&pack), ("", "", ""));
        assert_eq!(pack.files.len(), 1);
        for dir in [fallback, broken] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn mmc_pack_still_wins_over_curseforge_files() {
        let dir = instance_with(
            "mmc",
            &[
                (
                    "mmc-pack.json",
                    r#"{"components": [{"uid": "net.minecraft", "version": "1.20.4"},
                        {"uid": "net.fabricmc.fabric-loader", "version": "0.15.0"}]}"#,
                ),
                (
                    "minecraftinstance.json",
                    r#"{"gameVersion": "1.21.1", "baseModLoader": {"name": "neoforge-21.1.133"}}"#,
                ),
            ],
        );
        assert_eq!(
            target(&import(&dir).unwrap()),
            ("1.20.4", "fabric", "0.15.0")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_curseforge_zip_takes_names_from_its_mod_list() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("horizon-cf-zip-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let manifest = json!({"name": "Pack", "overrides": "overrides",
            "minecraft": {"version": "1.21.1", "modLoaders": [{"id": "neoforge-21.1.259"}]},
            "files": [{"projectID": 1, "fileID": 2}, {"projectID": 3, "fileID": 4}]});
        zip.start_file("manifest.json", opts).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        zip.start_file(format!("overrides/{MODLIST}"), opts)
            .unwrap();
        let list = json!({"mcw-doors-1.1.2.jar": {"jarName": "mcw-doors-1.1.2.jar",
            "modId": "mcwdoors", "modrinthHash": "0123456789abcdef0123456789abcdef01234567"}});
        // Crash Assistant writes a byte order mark.
        zip.write_all(format!("\u{feff}{list}").as_bytes()).unwrap();
        zip.finish().unwrap();
        let pack = import(&path).unwrap();
        assert_eq!(
            (pack.format.as_str(), pack.name.as_str()),
            ("curseforge", "Pack")
        );
        assert_eq!(pack.curseforge_files, 2);
        assert_eq!(pack.files.len(), 1);
        assert_eq!(pack.files[0].path, "mods/mcw-doors-1.1.2.jar");
        assert_eq!(pack.overrides["config"], 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
