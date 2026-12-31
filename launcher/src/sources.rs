//! Where the player's own Minecraft files are: the folder they chose, the official launcher's,
//! or another launcher's (Prism Launcher, MultiMC, Modrinth App, ATLauncher, GDLauncher, Dawn
//! Client), #434.
//! horizon-prepare reads the official launcher's layout and pins the version JSON's own sha1, so
//! files found elsewhere are linked into that layout in the launcher's data folder, with the
//! pinned version JSON from Mojang when the other launcher keeps its own rewrite of it.

use serde_json::Value;
use sha1::{Digest, Sha1};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;

/// What a version's research-lock.json pins about the game files.
pub struct Pins {
    pub version: String,
    pub client_sha1: String,
    /// The version JSON's sha1, then the earlier ones Mojang republished.
    pub manifests: Vec<String>,
}

impl Pins {
    pub fn read(lock: &Value) -> Option<Pins> {
        let game = &lock["minecraft"];
        let text = |key: &str| game[key].as_str().map(String::from);
        let mut manifests = vec![text("manifest_sha1")?];
        if let Some(list) = game["accepted_manifest_sha1"].as_array() {
            manifests.extend(list.iter().filter_map(Value::as_str).map(String::from));
        }
        Some(Pins {
            version: text("version")?,
            client_sha1: text("client_sha1")?,
            manifests,
        })
    }

    /// Any version from Mojang's version list, by its id and its version file's sha1 (the
    /// list's): the client's sha1 then comes from that checked version file.
    pub fn for_version(id: &str, manifest_sha1: &str) -> Pins {
        Pins {
            version: id.to_string(),
            client_sha1: String::new(),
            manifests: vec![manifest_sha1.to_string()],
        }
    }

    pub(crate) fn manifest_accepted(&self, path: &Path) -> bool {
        sha1_file(path).is_some_and(|sha1| self.manifests.contains(&sha1))
    }
}

/// A launcher's copy of the pinned version.
#[derive(Debug, PartialEq)]
pub struct Found {
    /// The folder holding the launcher's `libraries` and `assets`.
    pub base: PathBuf,
    /// The client jar, checked against the pin.
    pub client: PathBuf,
    /// The launcher's version JSON when it is one Horizon pins.
    pub manifest: Option<PathBuf>,
}

impl Found {
    /// Whether `base` is in the official launcher's layout, so horizon-prepare reads it as is.
    fn official_layout(&self, version: &str) -> bool {
        let dir = self.base.join("versions").join(version);
        self.client == dir.join(format!("{version}.jar"))
            && self.manifest == Some(dir.join(format!("{version}.json")))
    }
}

pub struct Folders {
    pub home: PathBuf,
    /// `dirs::data_dir()`: ~/.local/share (XDG_DATA_HOME), ~/Library/Application Support,
    /// %APPDATA%.
    pub data: PathBuf,
    /// `dirs::config_dir()`: ~/.config (XDG_CONFIG_HOME), the same as `data` elsewhere.
    pub config: PathBuf,
}

impl Folders {
    pub fn current() -> Option<Folders> {
        Some(Folders {
            home: dirs::home_dir()?,
            data: dirs::data_dir()?,
            config: dirs::config_dir()?,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

const OFFICIAL: &str = "the official launcher";

/// Every launcher's default game folder on `os`, the official launcher's first. MultiMC on
/// macOS and Windows has none (it lives where it was unzipped): it is chosen by hand.
pub fn known_folders(os: Os, f: &Folders) -> Vec<(&'static str, PathBuf)> {
    let flatpak = |app: &str, rest: &str| f.home.join(".var/app").join(app).join(rest);
    let mut list = match os {
        Os::Linux => vec![
            (OFFICIAL, f.home.join(".minecraft")),
            (OFFICIAL, flatpak("com.mojang.Minecraft", ".minecraft")),
            ("Prism Launcher", f.data.join("PrismLauncher")),
            (
                "Prism Launcher",
                flatpak("org.prismlauncher.PrismLauncher", "data/PrismLauncher"),
            ),
            ("MultiMC", f.data.join("multimc")),
            ("Modrinth App", f.data.join("ModrinthApp")),
            (
                "Modrinth App",
                flatpak("com.modrinth.ModrinthApp", "data/ModrinthApp"),
            ),
            ("ATLauncher", f.data.join("atlauncher")),
            (
                "ATLauncher",
                flatpak("com.atlauncher.ATLauncher", "data/atlauncher"),
            ),
            ("Dawn Client", f.home.join(".dawn")),
            (
                "the CurseForge app",
                f.home.join("Documents/curseforge/minecraft/Install"),
            ),
        ],
        Os::MacOs => vec![
            (OFFICIAL, f.data.join("minecraft")),
            ("Prism Launcher", f.data.join("PrismLauncher")),
            ("MultiMC", f.data.join("MultiMC")),
            ("Modrinth App", f.data.join("ModrinthApp")),
            ("ATLauncher", f.data.join("ATLauncher")),
            ("Dawn Client", f.data.join(".dawn")),
            (
                "the CurseForge app",
                f.home.join("Documents/curseforge/minecraft/Install"),
            ),
        ],
        Os::Windows => vec![
            (OFFICIAL, f.data.join(".minecraft")),
            ("Prism Launcher", f.data.join("PrismLauncher")),
            ("Modrinth App", f.data.join("ModrinthApp")),
            ("ATLauncher", f.data.join("ATLauncher")),
            ("Dawn Client", f.data.join(".dawn")),
            (
                "the CurseForge app",
                f.home.join("curseforge/minecraft/Install"),
            ),
        ],
    };
    // Names every system shares: the Modrinth App before its rename, GDLauncher and its
    // previous version (GDLauncher Next).
    list.extend([
        ("Modrinth App", f.data.join("com.modrinth.theseus")),
        ("GDLauncher", f.data.join("gdlauncher_carbon")),
        ("GDLauncher", f.config.join("gdlauncher_next")),
    ]);
    list
}

/// The client jar's path in a Maven repository: `com.mojang:minecraft:26.3:client` is
/// `com/mojang/minecraft/26.3/minecraft-26.3-client.jar`.
pub fn maven_path(name: &str) -> Option<String> {
    let (name, extension) = name.split_once('@').unwrap_or((name, "jar"));
    let parts: Vec<&str> = name.split(':').collect();
    let (group, artifact, version) = match parts[..] {
        [group, artifact, version] | [group, artifact, version, _] => (group, artifact, version),
        _ => return None,
    };
    let classifier = parts.get(3).map(|c| format!("-{c}")).unwrap_or_default();
    let unsafe_part = |p: &str| p.is_empty() || p.contains(['/', '\\']) || p.contains("..");
    if parts.iter().any(|p| unsafe_part(p)) || unsafe_part(extension) {
        return None;
    }
    Some(format!(
        "{}/{artifact}/{version}/{artifact}-{version}{classifier}.{extension}",
        group.replace('.', "/")
    ))
}

/// The client jar Prism Launcher's and MultiMC's metadata name (`meta/net.minecraft/<v>.json`,
/// their own format, `mainJar` a Maven name in `libraries`).
fn meta_client_jar(base: &Path, version: &str) -> Option<String> {
    let meta = fs::read_to_string(base.join(format!("meta/net.minecraft/{version}.json"))).ok()?;
    let meta: Value = serde_json::from_str(&meta).ok()?;
    maven_path(meta["mainJar"]["name"].as_str()?).map(|path| format!("libraries/{path}"))
}

/// Where launchers keep the client jar, relative to the folder holding their `libraries`.
fn client_jars(base: &Path, version: &str) -> Vec<String> {
    let v = version;
    let mut jars: Vec<String> = meta_client_jar(base, v).into_iter().collect();
    for jar in [
        // The official launcher; the Modrinth App, in meta/.
        format!("versions/{v}/{v}.jar"),
        // Prism Launcher and MultiMC.
        format!("libraries/com/mojang/minecraft/{v}/minecraft-{v}-client.jar"),
        // ATLauncher and GDLauncher.
        format!("libraries/net/minecraft/client/{v}/client-{v}.jar"),
    ] {
        if !jars.contains(&jar) {
            jars.push(jar);
        }
    }
    jars.extend(loader_jars(base, version));
    jars
}

/// The client jars the Modrinth App keeps for a mod loader's profile: `versions/<v>-<loader>/`,
/// the vanilla jar under the loader's name, when only a Fabric or Quilt profile of the version
/// was ever played (#1783). The jar is checked against the pin like the others.
fn loader_jars(base: &Path, version: &str) -> Vec<String> {
    let prefix = format!("{version}-");
    let mut jars: Vec<String> = fs::read_dir(base.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix))
        .map(|name| format!("versions/{name}/{name}.jar"))
        .collect();
    jars.sort();
    jars
}

pub(crate) fn sha1_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hash = Sha1::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer).ok()? {
            0 => break,
            n => hash.update(&buffer[..n]),
        }
    }
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The Prism or MultiMC launcher root above `dir` (#693). Their instances live in
/// `instances/<name>/` (Prism's game folder is `minecraft`, MultiMC's `.minecraft`) and the
/// shared `libraries` and assets sit in the launcher root above `instances`, two or three
/// folders above what players naturally pick.
fn instance_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| {
            a.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("instances"))
        })
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// The Dawn Client root above `dir`: Dawn stores its shared official cache in `cache/minecraft/`
/// directly below `.dawn/`.
fn dawn_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| a.file_name() == Some(std::ffi::OsStr::new(".dawn")))
        .map(Path::to_path_buf)
}

/// The launcher whose tree `path` is inside, when its folder name is one Horizon knows, so the
/// not-found message can name it (#693).
fn launcher_of(path: &Path) -> Option<&'static str> {
    path.ancestors()
        .filter_map(Path::file_name)
        .filter_map(|name| name.to_str())
        .find_map(|name| match name {
            "PrismLauncher" => Some("Prism Launcher"),
            "multimc" | "MultiMC" => Some("MultiMC"),
            "ModrinthApp" | "com.modrinth.theseus" => Some("the Modrinth App"),
            "atlauncher" | "ATLauncher" => Some("ATLauncher"),
            "gdlauncher_carbon" | "gdlauncher_next" => Some("GDLauncher"),
            ".dawn" | "dawn" => Some("Dawn Client"),
            name if name.eq_ignore_ascii_case("curseforge") => Some("the CurseForge app"),
            _ => None,
        })
}

/// The pinned version in one launcher folder, or what the folder lacks. The folder holding
/// `libraries` is the folder itself or its `meta` (Modrinth App), `data` (GDLauncher) or
/// `datastore` (GDLauncher Next) or `cache/minecraft` (Dawn Client).
pub fn find(dir: &Path, pins: &Pins) -> Result<Found, String> {
    if !dir.is_dir() {
        return Err("the folder doesn't exist".into());
    }
    let v = &pins.version;
    let mut other = None;
    let bases: Vec<PathBuf> = [dir.to_path_buf()]
        .into_iter()
        .chain(["Install", "meta", "data", "datastore", "cache/minecraft"].map(|sub| dir.join(sub)))
        .collect();
    for base in bases.iter().cloned() {
        for jar in client_jars(&base, v) {
            let client = base.join(&jar);
            if !client.is_file() {
                continue;
            }
            if sha1_file(&client).as_ref() != Some(&pins.client_sha1) {
                other.get_or_insert(client);
                continue;
            }
            let manifest = [
                base.join(format!("versions/{v}/{v}.json")),
                base.join(format!("configs/json/minecraft/{v}.json")),
            ]
            .into_iter()
            .find(|path| pins.manifest_accepted(path));
            return Ok(Found {
                base,
                client,
                manifest,
            });
        }
    }
    // The official launcher writes a version's file before its game: a version picked but never
    // played, or whose download stopped, has only that, and playing it once is the fix (#14286).
    let listed = bases
        .iter()
        .map(|base| base.join(format!("versions/{v}/{v}.json")))
        .find(|file| file.is_file());
    Err(match (other, listed) {
        (Some(jar), _) => format!(
            "{} is not the {v} release Horizon was made for",
            jar.strip_prefix(dir).unwrap_or(&jar).display()
        ),
        (None, Some(file)) => format!(
            "{} is here but not the game itself: play {v} once in that launcher to download it",
            // `meta\versions/…` on Windows otherwise: one separator, as the jar paths above.
            file.strip_prefix(dir)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/")
        ),
        (None, None) => format!("no Minecraft {v} client jar"),
    })
}

/// The error when no folder has the pinned version: every folder looked in with what it
/// lacks, and what the player can do about it (#419, #693). When the chosen folder is inside a
/// launcher Horizon knows, the advice names it: a Prism or MultiMC instance downloads the game
/// only when it is launched once.
pub fn not_found(version: &str, checked: &[(PathBuf, String)], chosen: &Path) -> String {
    let mut text = format!("Minecraft {version} was not found. Horizon looked in:");
    for (dir, missing) in checked {
        text += &format!("\n  {} ({missing})", dir.display());
    }
    text += "\nTo fix it:";
    text += &match launcher_of(chosen) {
        Some(launcher) => format!(
            "\n  • Launch the {version} instance once in {launcher} so it downloads the game, \
             then prepare again.\n  \
             • Or choose the folder {launcher} keeps Minecraft {version} in (Minecraft folder › \
             Choose… in the launcher, --minecraft on the command line)."
        ),
        None => format!(
            "\n  • Play {version} once in the official Minecraft launcher, or in Prism Launcher, \
             MultiMC, the Modrinth App, ATLauncher, GDLauncher or Dawn Client, then prepare again.\n  \
             • Or choose the folder where your launcher keeps Minecraft {version} (Minecraft \
             folder › Choose… in the launcher, --minecraft on the command line)."
        ),
    };
    text
}

/// Fetches a URL's body (from several threads for a download).
pub type Fetch<'a> = &'a (dyn Fn(&str) -> Result<Vec<u8>, String> + Sync);

/// Where the pinned version is.
#[derive(Debug, PartialEq)]
pub enum Resolved {
    /// A folder in the official launcher's layout.
    Folder(PathBuf),
    /// In none of these folders; each with what it lacks. Then the file name of a library missing
    /// from the first folder that had the game but not all its libraries, as an official download
    /// that stopped halfway leaves it.
    NotFound(Vec<(PathBuf, String)>, Option<String>),
}

/// The library missing from `found`, when its version file is the pinned one and lists one its
/// `libraries` lack and that isn't already imported, checksum-valid, into `imported` (Prepare
/// keeps such a copy, so the folder still prepares offline). A folder whose version file Horizon
/// can't read here (another launcher's rewrite, fetched from Mojang later) is kept, as before:
/// the import names what it lacks.
fn missing_library(found: &Found, imported: &Path) -> Option<PathBuf> {
    let manifest = found.manifest.as_ref()?;
    horizon_platform::prepare::artifacts::missing_library(
        &found.base.join("libraries"),
        manifest,
        Some(imported),
    )
}

/// What Home says when the only folders with the game lack one of its libraries (`file`).
pub fn incomplete(version: &str, file: &str) -> String {
    crate::i18n::trf(
        "Your Minecraft {version} files are incomplete ({file} is missing).",
        &[("version", version), ("file", file)],
    )
}

/// A Minecraft folder in the official launcher's layout holding the pinned version: the
/// chosen folder when it is one, else the files found in the chosen folder, a folder above it
/// (a launcher's instance folder may be chosen, and the launcher root above a Prism or MultiMC
/// `instances` folder is looked in too) or any launcher's default folder, linked into `linked`.
/// With `whole` (the folder the version's import keeps its files in), a folder whose pinned
/// version file lists a library it lacks, and that import doesn't already hold, is passed over
/// for the next one, as Prepare prefers a complete folder (#13872): the official launcher's
/// download that stopped after the jar would otherwise be the one handed to Prepare, which then
/// fails. None when the game's files are reused and only the assets are needed.
pub fn resolve(
    chosen: &Path,
    pins: &Pins,
    known: &[(&'static str, PathBuf)],
    linked: &Path,
    whole: Option<&Path>,
    fetch: Fetch,
    log: &dyn Fn(String),
) -> Result<Resolved, String> {
    let mut checked = Vec::new();
    let mut found = None;
    let mut incomplete = None;
    // Another launcher's folder missing a library is linked when no folder is complete: its
    // libraries are then downloaded (`download_libraries`), not the whole game.
    let mut repairable = None;
    let mut look = |name: &'static str, dir: &Path| {
        let found = find(dir, pins)?;
        let Some(library) = whole.and_then(|imported| missing_library(&found, imported)) else {
            return Ok(found);
        };
        let file = library.file_name().unwrap_or_default().to_string_lossy();
        let missing = format!("its libraries are incomplete: {file} is missing");
        incomplete.get_or_insert_with(|| file.into_owned());
        if !found.official_layout(&pins.version) {
            repairable.get_or_insert((name, found));
        }
        Err(missing)
    };
    // The chosen folder, the folders above it (an instance's own folder may be chosen), and,
    // when it is inside a Prism or MultiMC instance tree or a Dawn Client folder, the launcher
    // root that holds their shared `libraries` (#693).
    let mut dirs: Vec<PathBuf> = chosen.ancestors().take(4).map(Path::to_path_buf).collect();
    if let Some(root) = instance_root(chosen).or_else(|| dawn_root(chosen)) {
        if !dirs.contains(&root) {
            dirs.push(root);
        }
    }
    for dir in dirs {
        match look("the chosen folder", &dir) {
            Ok(f) => {
                found = Some(("the chosen folder", f));
                break;
            }
            Err(missing) if dir.as_path() == chosen => checked.push((dir, missing)),
            Err(_) => {}
        }
    }
    let same = |a: &Path, b: &Path| a == b || fs::canonicalize(a).ok() == fs::canonicalize(b).ok();
    for (name, dir) in known.iter().filter(|(_, d)| d.is_dir() && !same(d, chosen)) {
        if found.is_some() {
            break;
        }
        match look(name, dir) {
            Ok(f) => found = Some((name, f)),
            Err(missing) => checked.push((dir.clone(), format!("{name}: {missing}"))),
        }
    }
    let Some((name, found)) = found.or(repairable) else {
        return Ok(Resolved::NotFound(checked, incomplete));
    };
    log(format!(
        "Using Minecraft {} from {name} ({})",
        pins.version,
        found.base.display()
    ));
    if found.official_layout(&pins.version) {
        return Ok(Resolved::Folder(found.base));
    }
    link_official_layout(&found, pins, linked, fetch, log)?;
    if let Some(imported) = whole {
        download_libraries(linked, pins, imported, fetch, log);
    }
    Ok(Resolved::Folder(linked.to_path_buf()))
}

/// The client libraries the version file in `linked` lists that the other launcher's folder
/// lacks or keeps another build of (Prism Launcher's Mojang-patched LWJGL, #21403), each from the
/// version file's URL and checked against its size and sha1, into the version's import
/// (`imported`), which Prepare then keeps. The launcher's own folder is left as it is. A download
/// that fails is a line in the log: Prepare then names the library and the download that has it.
/// Like the version file's, these few files don't wait on a cancel. The URLs and checksums come
/// only from the version file's bytes read once and checked against the pins: one changed
/// after it was linked downloads nothing.
fn download_libraries(
    linked: &Path,
    pins: &Pins,
    imported: &Path,
    fetch: Fetch,
    log: &dyn Fn(String),
) {
    let v = &pins.version;
    let manifest = linked.join("versions").join(v).join(format!("{v}.json"));
    let Ok(manifest) = fs::read(&manifest) else {
        return;
    };
    if !pins.manifests.contains(&sha1_hex(&manifest)) {
        log(format!(
            "{} is not the pinned {v} version file: no libraries are downloaded",
            linked.join("versions").join(v).display()
        ));
        return;
    }
    let files: Vec<crate::downloads::Artifact> =
        horizon_platform::prepare::artifacts::libraries_to_download(
            &linked.join("libraries"),
            &manifest,
            imported,
        )
        .into_iter()
        .map(|library| crate::downloads::Artifact {
            url: library.url,
            path: library.destination,
            sha1: library.sha1,
            size: library.size,
        })
        .collect();
    if files.is_empty() {
        return;
    }
    log(format!(
        "Downloading {} libraries the folder lacks or has another build of from Mojang",
        files.len()
    ));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    if let Err(e) = crate::mojang::fetch_all(&files, crate::mojang::JOBS, fetch, &cancel, log) {
        log(format!("A library could not be downloaded: {e}"));
    }
}

/// The pinned version JSON at `path`, from piston-meta (by its sha1) unless it is there; its
/// bytes, as checked, for the caller to read instead of the path again.
pub(crate) fn fetch_manifest(
    pins: &Pins,
    path: &Path,
    fetch: Fetch,
    log: &dyn Fn(String),
) -> Result<Vec<u8>, String> {
    if let Some(bytes) = fs::read(path)
        .ok()
        .filter(|bytes| pins.manifests.contains(&sha1_hex(bytes)))
    {
        return Ok(bytes);
    }
    let (v, sha1) = (&pins.version, &pins.manifests[0]);
    log(format!("Downloading the {v} version file from Mojang"));
    let url = format!("https://piston-meta.mojang.com/v1/packages/{sha1}/{v}.json");
    let body =
        fetch_checked(fetch, &url, sha1).map_err(|e| format!("Mojang's {v} version file {e}"))?;
    write_file(path, &body)?;
    Ok(body)
}

pub(crate) fn sha1_hex(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A download checked against its sha1; the error says how it differs.
pub(crate) fn fetch_checked(fetch: Fetch, url: &str, sha1: &str) -> Result<Vec<u8>, String> {
    let body = fetch(url)?;
    match sha1_hex(&body) {
        actual if actual == sha1 => Ok(body),
        actual => Err(format!("is not the one Horizon pins (sha1 {actual})")),
    }
}

/// Writes a file whole: a partial one never takes its place. The partial file is this write's
/// own, created new beside it, so two preparations downloading the same file at once never
/// truncate or rename each other's.
pub(crate) fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    write_file_with(path, data, &WRITES)
}

/// [`write_file`], numbering its partial files from `writes`.
fn write_file_with(path: &Path, data: &[u8], writes: &AtomicUsize) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::Ordering::Relaxed;
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(path.parent().unwrap()).map_err(error)?;
    let name = path.file_name().unwrap().to_string_lossy();
    let (partial, mut file) = loop {
        let partial = path.with_file_name(format!(
            ".{name}.partial-{}-{}",
            std::process::id(),
            writes.fetch_add(1, Relaxed)
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
        {
            Ok(file) => break (partial, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(error(e)),
        }
    };
    file.write_all(data)
        .and_then(|_| {
            drop(file);
            fs::rename(&partial, path)
        })
        .map_err(|e| {
            // A full disk leaves no half-written file behind.
            let _ = fs::remove_file(&partial);
            error(e)
        })
}

/// The folder in the launcher's data that other launchers' files are linked into.
pub(crate) const LINKED: &str = "linked-minecraft";

/// The links preparing makes in `launcher`'s [`LINKED`] folder: to another launcher's files,
/// remade by every prepare, so a move of the launcher's data leaves them out. None is followed,
/// and a real file or folder at one of these paths is not listed (it is the player's to keep).
pub(crate) fn linked_layout_links(launcher: &Path) -> Vec<PathBuf> {
    // Each folder on the way must be a folder itself: a linked one is the copy's to refuse.
    let plain_dir = |dir: &Path| fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    // Symlinks and junctions only (name-surrogate reparse points on Windows): a cloud
    // placeholder folder is a reparse point too, and is the player's.
    let is_link =
        |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let linked = launcher.join(LINKED);
    if !(plain_dir(launcher) && plain_dir(linked.as_path())) {
        return Vec::new();
    }
    let mut links = vec![linked.join("libraries"), linked.join("assets")];
    // Only Unix links the client jar; Windows hard-links or copies it.
    #[cfg(unix)]
    {
        let versions = linked.join("versions");
        if plain_dir(versions.as_path()) {
            for entry in fs::read_dir(&versions).into_iter().flatten().flatten() {
                let version = entry.path();
                if plain_dir(version.as_path()) {
                    let mut jar = entry.file_name();
                    jar.push(".jar");
                    links.push(version.join(jar));
                }
            }
        }
    }
    links.retain(|path| is_link(path.as_path()));
    links
}

/// Links a launcher's files into the official layout in `linked`: the client jar as
/// `versions/<v>/<v>.jar`, its `libraries` and `assets`, and the pinned version JSON, the
/// launcher's own when it keeps it, else Mojang's.
fn link_official_layout(
    found: &Found,
    pins: &Pins,
    linked: &Path,
    fetch: Fetch,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let v = &pins.version;
    let versions = linked.join("versions").join(v);
    fs::create_dir_all(&versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let manifest = versions.join(format!("{v}.json"));
    // The launcher's own version file, read once and written only when those bytes are pinned.
    let pinned = found
        .manifest
        .as_ref()
        .and_then(|source| fs::read(source).ok())
        .filter(|bytes| pins.manifests.contains(&sha1_hex(bytes)));
    match pinned {
        Some(bytes) => write_file(&manifest, &bytes)?,
        None => {
            fetch_manifest(pins, &manifest, fetch, log)?;
        }
    }
    link(&found.client, &versions.join(format!("{v}.jar")))?;
    for dir in ["libraries", "assets"] {
        let source = found.base.join(dir);
        let target = linked.join(dir);
        if source.is_dir() {
            link(&source, &target)?;
        } else {
            unlink(&target)?;
        }
    }
    Ok(())
}

/// Removes a link left by an earlier preparation; never a real folder's contents.
fn unlink(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    // A Windows junction, or a directory symlink, is removed as a directory.
    fs::remove_file(path)
        .or_else(|_| fs::remove_dir(path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `link` pointing at `target`, replacing an earlier one.
fn link(target: &Path, link: &Path) -> Result<(), String> {
    unlink(link)?;
    make_link(target, link).map_err(|e| format!("{} → {}: {e}", link.display(), target.display()))
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Symlinks need developer mode on Windows: a junction for a folder, a hard link for a file (a
/// copy on another volume).
#[cfg(windows)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    if !target.is_dir() {
        return fs::hard_link(target, link).or_else(|_| fs::copy(target, link).map(|_| ()));
    }
    junction(target, link)
}

/// Makes `link` a junction to the folder `target` (no admin rights needed, unlike a symlink). The
/// error carries cmd's own message when cmd fails ("Access is denied", "The system cannot find the
/// path…"), and the reason a path cmd would expand, or can't take, is refused.
#[cfg(windows)]
pub(crate) fn junction(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // `/D` skips cmd's AutoRun registry command (for example, ANSICon), which
    // can otherwise change or fail the junction command before it runs.
    // Always quoted: cmd reads `&`, `^` or `(` in an unquoted path (a user
    // folder may have them) as its own syntax. Quotes are not enough for
    // everything: cmd expands `%NAME%` and takes `"` as its own syntax inside
    // them too, so a path holding either would silently link elsewhere (or
    // nowhere) with a success exit code (#18411). Such paths are refused, as
    // the server installer refuses them.
    let quoted = |path: &Path| -> std::io::Result<String> {
        let text = path.to_str().ok_or_else(|| {
            std::io::Error::other(format!("{}: not a path cmd can take", path.display()))
        })?;
        if text.contains(['%', '"']) {
            return Err(std::io::Error::other(format!(
                "{text}: a folder whose path holds % or \" can't be linked; move the game folder \
                 elsewhere"
            )));
        }
        Ok(format!("\"{text}\""))
    };
    let out = crate::process::command("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .raw_arg(quoted(link)?)
        .raw_arg(quoted(target)?)
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    Err(std::io::Error::other(match why.trim() {
        "" => "mklink /J failed".to_string(),
        why => format!("mklink /J failed: {why}"),
    }))
}

#[cfg(test)]
#[path = "sources_tests.rs"]
mod tests;
