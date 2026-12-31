//! The player's own game files: the pinned version JSON, client jar and libraries from their
//! official launcher or ATLauncher install, and the server jar they downloaded, each checked against
//! research-lock.json before it is copied to `.local/minecraft/<version>` (tools/lab.py's
//! `prepare`, which the Python preparer ran first), then checked again on every run
//! (tools/test_rust_parity.py's `verify_artifacts`).

use crate::pyjson::{self, Value};
use crate::{digest, read_json, relative_display, write_json, Log};
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

const LAUNCHER_HINT: &str =
    "Horizon does not download the game: play {version} once in the launcher you play \
Minecraft Java Edition with so it downloads the game's files, then rerun. Horizon reads the \
official launcher's folder, ATLauncher's and the CurseForge app's; for Prism Launcher or MultiMC, \
pass --prism-dir with its folder; for the Modrinth App or GDLauncher, prepare from the Horizon \
launcher, which finds their files. If your launcher keeps \
them in another folder, pass --minecraft-dir or set HORIZON_MINECRAFT_DIR, or name the files with \
--version-json, --client-jar, --libraries-dir and --assets-dir. Or, signed in with an account that \
owns the game, prepare with downloading: Download and prepare in the Horizon launcher, or \
horizon-launcher prepare --download, fetches every file {version} needs from Mojang.";
const SERVER_HINT: &str = "Horizon does not download the game: download the {version} server jar yourself (minecraft.net/download/server \
while {version} is the current release, otherwise the downloads.server.url in your launcher's \
versions/{version}/{version}.json), then pass --server-jar PATH or set HORIZON_SERVER_JAR.";

fn hint(text: &str, version: &str) -> String {
    text.replace("{version}", version)
}

/// research-lock.json and the folder the pinned version's files go to.
pub struct Lock {
    pub json: Value,
    pub version: String,
    pub java_major: i64,
    pub directory: PathBuf,
}

impl Lock {
    pub fn read(root: &Path) -> Result<Lock, String> {
        let json = read_json(&root.join("research-lock.json"))?;
        let game = json
            .get("minecraft")
            .ok_or("research-lock.json has no minecraft")?;
        let version = game
            .get("version")
            .and_then(Value::as_str)
            .ok_or("research-lock.json has no minecraft version")?
            .to_string();
        if version.is_empty()
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || version == "."
            || version == ".."
        {
            return Err("Unsafe version identifier in lock file".into());
        }
        let java_major = game
            .get("java_major")
            .and_then(Value::as_i64)
            .ok_or("research-lock.json has no java_major")?;
        let directory = root.join(".local/minecraft").join(&version);
        Ok(Lock {
            json,
            version,
            java_major,
            directory,
        })
    }

    fn pin(&self, key: &str) -> Result<&str, String> {
        self.json
            .get("minecraft")
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("research-lock.json has no minecraft {key}"))
    }

    /// Mojang republishes a version JSON for asset-index changes; every known one is accepted.
    fn manifest_accepted(&self, checksum: &str) -> bool {
        self.pin("manifest_sha1").is_ok_and(|pin| pin == checksum)
            || self.listed("accepted_manifest_sha1", checksum)
    }

    /// The asset indexes of those republished version JSONs: a launcher keeps one
    /// `indexes/<id>.json`, the last it downloaded, whichever version JSON it reads.
    pub(crate) fn asset_index_accepted(&self, checksum: &str) -> bool {
        self.listed("accepted_asset_index_sha1", checksum)
    }

    fn listed(&self, key: &str, checksum: &str) -> bool {
        self.json
            .get("minecraft")
            .and_then(|g| g.get(key))
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(checksum)))
    }
}

fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Python's `Path.expanduser` for the forms players type: `~` and `~/...`.
fn expand_user(path: &Path) -> PathBuf {
    let mut components = path.components();
    match components.next() {
        Some(Component::Normal(first)) if first == "~" => home().join(components.as_path()),
        _ => path.to_path_buf(),
    }
}

/// The official launcher's game directory, which holds the player's own copy of the game.
pub fn minecraft_dir(chosen: Option<&Path>) -> PathBuf {
    if let Some(dir) = chosen.filter(|d| !d.as_os_str().is_empty()) {
        return expand_user(dir);
    }
    if let Some(dir) = std::env::var_os("HORIZON_MINECRAFT_DIR").filter(|d| !d.is_empty()) {
        return expand_user(Path::new(&dir));
    }
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/minecraft")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home)
            .join(".minecraft")
    } else {
        home().join(".minecraft")
    }
}

/// One launcher's copy of the pinned version: its version JSON (Mojang's file, checked by its
/// sha1), the client jar, and the folder holding its `libraries` (at the version JSON's paths)
/// and `assets`.
pub struct GameFiles {
    pub folder: PathBuf,
    pub manifest: PathBuf,
    pub client: PathBuf,
    /// Where the client's libraries are (`folder`'s `libraries`, or `--libraries-dir`).
    pub libraries: PathBuf,
    /// The asset store: `indexes/` and `objects/` (`folder`'s `assets`, or `--assets-dir`).
    pub assets: PathBuf,
    /// Mojang's Java runtimes the launcher downloaded (java::minecraft_runtimes).
    pub runtimes: PathBuf,
    /// The Prism Launcher (or MultiMC) root and instance these files came from, whose rewritten
    /// version JSON and component metadata are merged into Mojang's layout on import.
    pub prism: Option<PrismFiles>,
    /// The folders looked in, each with its launcher, when none held the version.
    searched: Vec<(&'static str, PathBuf)>,
}

/// A Prism Launcher or MultiMC root and the instance that has the pinned version. Their
/// `minecraft` folder holds a rewritten version JSON, the client jar is a Maven artifact in the
/// root's `libraries`, and the LWJGL libraries are a separate component (`meta/org.lwjgl3/...`).
#[derive(Clone, Debug)]
pub struct PrismFiles {
    pub root: PathBuf,
    pub instance: Option<PathBuf>,
}

/// Files named one by one (`--version-json`, `--client-jar`, `--libraries-dir`, `--assets-dir`),
/// for launchers whose layout is not one `game_files` knows: each replaces what it names.
/// `--prism-dir` names a Prism Launcher or MultiMC root (or an instance) to read as a whole.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub version_json: Option<PathBuf>,
    pub client_jar: Option<PathBuf>,
    pub libraries_dir: Option<PathBuf>,
    pub assets_dir: Option<PathBuf>,
    pub prism_dir: Option<PathBuf>,
}

impl GameFiles {
    /// These files with what `inputs` names instead.
    pub fn with(mut self, inputs: &Inputs, version: &str) -> Self {
        if let Some(prism) = inputs
            .prism_dir
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
        {
            let expanded = expand_user(prism);
            if let Some(found) = prism_game_files(&expanded, version) {
                self = found;
            } else {
                self.folder = expanded.clone();
                self.manifest = expanded.join(format!("meta/net.minecraft/{version}.json"));
                self.client = expanded.join(format!(
                    "libraries/com/mojang/minecraft/{version}/minecraft-{version}-client.jar"
                ));
                self.libraries = expanded.join("libraries");
                self.assets = expanded.join("assets");
                self.runtimes = expanded.join("runtimes");
                self.prism = None;
                self.searched = vec![("Prism Launcher / MultiMC (--prism-dir)", expanded)];
            }
        }
        let pick = |given: &Option<PathBuf>, found: &mut PathBuf| {
            if let Some(given) = given.as_ref().filter(|p| !p.as_os_str().is_empty()) {
                *found = expand_user(given);
            }
        };
        pick(&inputs.version_json, &mut self.manifest);
        pick(&inputs.client_jar, &mut self.client);
        pick(&inputs.libraries_dir, &mut self.libraries);
        pick(&inputs.assets_dir, &mut self.assets);
        self
    }
    /// What to do when these files are missing, with the folders looked in.
    pub(crate) fn hint(&self, version: &str) -> String {
        let mut text = hint(LAUNCHER_HINT, version);
        if !self.searched.is_empty() {
            text += &format!(" Horizon looked for {version} in:");
            for (launcher, folder) in &self.searched {
                text += &format!("\n  {} ({launcher})", folder.display());
            }
        }
        text
    }
}

/// The layouts horizon-prepare reads in `folder`: the official launcher's, then ATLauncher's,
/// which saves Mojang's version JSON as is in `configs/json/minecraft` and the client jar as
/// the library `net.minecraft:client:<version>`.
fn layouts(folder: &Path, version: &str) -> [GameFiles; 2] {
    let files = |manifest: String, client: String, runtimes: &str| GameFiles {
        folder: folder.to_path_buf(),
        manifest: folder.join(manifest),
        client: folder.join(client),
        libraries: folder.join("libraries"),
        assets: folder.join("assets"),
        runtimes: folder.join(runtimes),
        prism: None,
        searched: Vec::new(),
    };
    let v = version;
    [
        files(
            format!("versions/{v}/{v}.json"),
            format!("versions/{v}/{v}.jar"),
            "runtime",
        ),
        files(
            format!("configs/json/minecraft/{v}.json"),
            format!("libraries/net/minecraft/client/{v}/client-{v}.jar"),
            "runtimes/minecraft",
        ),
    ]
}

/// The launchers whose folders are looked in when none is chosen: the official launcher's
/// (`minecraft_dir`), ATLauncher's, then the CurseForge app's `Install` folder, where it runs
/// the official launcher (its default modding folder, `curseforge/minecraft`, is in the home
/// folder on Windows and in Documents elsewhere). ATLauncher keeps its files in its working folder:
/// where its Windows installer puts it, inside the macOS app, and the folders its Linux
/// packages and Flatpak start it in.
fn launcher_folders() -> Vec<(&'static str, PathBuf)> {
    let mut folders = vec![("the official launcher", minecraft_dir(None))];
    // The same folders as the Horizon launcher's (launcher/src/sources.rs `known_folders`).
    let atlauncher: Vec<PathBuf> = if cfg!(target_os = "macos") {
        let app = Path::new("Applications/ATLauncher.app/Contents/Java");
        vec![
            home().join("Library/Application Support/ATLauncher"),
            Path::new("/").join(app),
            home().join(app),
        ]
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(|d| PathBuf::from(d).join("ATLauncher"))
            .into_iter()
            .collect()
    } else {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map_or_else(|| home().join(".local/share"), PathBuf::from);
        let flatpak = home().join(".var/app/com.atlauncher.ATLauncher/data");
        vec![data.join("atlauncher"), flatpak.join("atlauncher"), flatpak]
    };
    folders.extend(atlauncher.into_iter().map(|dir| ("ATLauncher", dir)));
    let curseforge = if cfg!(windows) { "" } else { "Documents" };
    folders.push((
        "the CurseForge app",
        home().join(curseforge).join("curseforge/minecraft/Install"),
    ));
    folders
}

/// The pinned version's files in the chosen folder (`--minecraft-dir`, HORIZON_MINECRAFT_DIR),
/// or the launcher above it when an instance folder (`instances/<name>`) is chosen; with no
/// folder chosen, in the first launcher folder that has them. When none does, the official
/// layout of the first folder is returned, for the errors to name, with the folders looked in.
pub fn game_files(chosen: Option<&Path>, version: &str) -> GameFiles {
    let chosen = chosen
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HORIZON_MINECRAFT_DIR").map(PathBuf::from))
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| expand_user(&d));
    let folders = match chosen {
        Some(dir) => {
            let launcher = dir
                .ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == "instances"))
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            let mut folders = vec![("the folder chosen", dir)];
            folders.extend(launcher.map(|dir| ("the launcher above it", dir)));
            folders
        }
        None => launcher_folders(),
    };
    // A folder with both files and every library first, then one with both files: a launcher
    // folder whose libraries are incomplete (an official launcher that never finished the
    // download, beside a complete CurseForge copy, #13872) is used, for the error to name the
    // library, only when no folder has them all. A version JSON left without its jar comes
    // last, for the error to name the jar. A Prism/MultiMC tree is read as a whole: its
    // `minecraft` folder has the version JSON and its root has the client jar, libraries and
    // assets (#1487).
    let complete = |files: &GameFiles| files.manifest.is_file() && files.client.is_file();
    let libraries = |files: &GameFiles| complete(files) && has_libraries(files);
    let partial = |files: &GameFiles| files.manifest.is_file();
    let tiers: [&dyn Fn(&GameFiles) -> bool; 3] = [&libraries, &complete, &partial];
    for found in tiers {
        let mut all = Vec::new();
        for (_, folder) in &folders {
            all.extend(prism_game_files(folder, version));
            all.extend(layouts(folder, version));
        }
        if let Some(files) = all.into_iter().find(found) {
            return files;
        }
    }
    let [mut files, _] = layouts(&folders[0].1, version);
    files.searched = folders;
    files
}

/// Whether every client library `files`' version JSON lists for this OS is in its libraries
/// folder, as `import` looks for them (a Netty native transport the game runs without may be
/// missing). Checksums are left to the import.
fn has_libraries(files: &GameFiles) -> bool {
    let Ok(manifest) = read_json(&files.manifest) else {
        return false;
    };
    let Ok(artifacts) = client_library_artifacts(&manifest) else {
        return false;
    };
    artifacts.into_iter().all(|(name, artifact)| {
        runs_without(name)
            || artifact_fields(artifact)
                .ok()
                .and_then(|(path, _)| safe_relative(path))
                .is_some_and(|relative| library_in(&files.libraries, name, &relative).is_file())
    })
}

/// The first client library the version JSON at `manifest` lists for this OS that the folder
/// `libraries` lacks, looked for as [`has_libraries`] does, so a launcher choosing between
/// Minecraft folders never calls one incomplete that the import would take. A library already
/// imported, checksum-valid, into `imported` (a version's [`Lock::directory`]) counts as there:
/// the import keeps that copy without reading the folder. None when every one is there, and
/// when the file lists none this can read: a caller that can't tell keeps the folder.
pub fn missing_library(
    libraries: &Path,
    manifest: &Path,
    imported: Option<&Path>,
) -> Option<PathBuf> {
    let manifest = read_json(manifest).ok()?;
    let artifacts = client_library_artifacts(&manifest).ok()?;
    artifacts.into_iter().find_map(|(name, artifact)| {
        let (path, sha1) = artifact_fields(artifact).ok()?;
        let relative = safe_relative(path)?;
        let found = library_in(libraries, name, &relative);
        let kept = || {
            imported
                .map(|dir| dir.join("libraries/client").join(&relative))
                .is_some_and(|copy| {
                    copy.is_file() && digest(&copy, "sha1").ok().as_deref() == Some(sha1)
                })
        };
        (!runs_without(name) && !found.is_file() && !kept()).then_some(found)
    })
}

/// A client library to download from the version JSON's own URL.
#[derive(Debug, PartialEq)]
pub struct LibraryDownload {
    pub url: String,
    pub sha1: String,
    pub size: Option<u64>,
    /// Where the import keeps it (`<imported>/libraries/client/<path>`): the import takes a
    /// checksum-valid copy there without reading the launcher's folder.
    pub destination: PathBuf,
}

/// Every client library the version JSON `manifest` (its bytes, which the caller has checked
/// against the pinned sha1, so the URLs and checksums are the release's) lists for this OS that
/// the folder `libraries` can't give the import: missing, or there with another sha1 (Prism
/// Launcher keeps a Mojang-patched LWJGL build, #21403), and not already imported,
/// checksum-valid, into `imported`. The library is looked for where the import reads it, and a
/// Netty native transport the import leaves out is left out. Empty when the file lists none this
/// can read.
pub fn libraries_to_download(
    libraries: &Path,
    manifest: &[u8],
    imported: &Path,
) -> Vec<LibraryDownload> {
    let Some(manifest) = std::str::from_utf8(manifest)
        .ok()
        .and_then(|text| pyjson::loads(text).ok())
    else {
        return Vec::new();
    };
    let Ok(artifacts) = client_library_artifacts(&manifest) else {
        return Vec::new();
    };
    artifacts
        .into_iter()
        .filter_map(|(name, artifact)| {
            let (path, sha1) = artifact_fields(artifact).ok()?;
            let relative = safe_relative(path)?;
            let destination = imported.join("libraries/client").join(&relative);
            let source = library_source(libraries, name, &relative, sha1);
            if checksum_valid(&destination, sha1)
                || optional_and_absent(name, Some(&source), &destination, sha1)
                || checksum_valid(&source, sha1)
            {
                return None;
            }
            Some(LibraryDownload {
                url: artifact.get("url").and_then(Value::as_str)?.to_string(),
                sha1: sha1.to_string(),
                size: artifact
                    .get("size")
                    .and_then(Value::as_i64)
                    .and_then(|size| u64::try_from(size).ok()),
                destination,
            })
        })
        .collect()
}

/// A Maven name's path in a repository: `com.mojang:minecraft:26.3:client` is
/// `com/mojang/minecraft/26.3/minecraft-26.3-client.jar`. Prism Launcher keeps a native's
/// classifier in the artifact name (`org.lwjgl:lwjgl-freetype-natives-linux:3.4.3`), which this
/// path finds as it is; a Mojang-style `group:artifact:version:classifier` also works.
fn maven_relative(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    let (group, artifact, version, classifier) = match parts.as_slice() {
        [group, artifact, version] => (*group, *artifact, *version, None),
        [group, artifact, version, classifier] => (*group, *artifact, *version, Some(*classifier)),
        _ => return None,
    };
    let unsafe_part = |p: &str| p.is_empty() || p.contains(['/', '\\']) || p.contains("..");
    if [group, artifact, version].iter().any(|p| unsafe_part(p))
        || classifier.is_some_and(unsafe_part)
    {
        return None;
    }
    let classifier = classifier.map(|c| format!("-{c}")).unwrap_or_default();
    Some(format!(
        "{}/{artifact}/{version}/{artifact}-{version}{classifier}.jar",
        group.replace('.', "/")
    ))
}

/// The version JSON Prism keeps in an instance or its launcher root.
fn prism_manifest(root: &Path, instance: Option<&Path>, version: &str) -> Option<PathBuf> {
    let candidates = instance
        .into_iter()
        .flat_map(|instance| {
            [
                instance.join("minecraft/versions").join(version),
                instance.join(".minecraft/versions").join(version),
                instance.join("versions").join(version),
            ]
        })
        .chain([
            root.join("versions").join(version),
            root.join("meta/net.minecraft").join(version),
        ]);
    candidates
        .map(|dir| dir.join(format!("{version}.json")))
        // Prism Launcher's own layout: its Minecraft component is `meta/net.minecraft/<version>.json`.
        .chain([root
            .join("meta/net.minecraft")
            .join(format!("{version}.json"))])
        .find(|path| path.is_file())
}

/// The client jar Prism keeps: a Maven artifact named by the version JSON's `mainJar`.
fn prism_client_jar(
    root: &Path,
    instance: Option<&Path>,
    version: &str,
    manifest: &Value,
) -> Option<PathBuf> {
    let named = manifest
        .get("mainJar")
        .and_then(|jar| jar.get("name"))
        .and_then(Value::as_str)
        .and_then(maven_relative)
        .map(|path| root.join("libraries").join(path));
    let candidates = named
        .into_iter()
        .chain([
            root.join(format!(
                "libraries/com/mojang/minecraft/{version}/minecraft-{version}-client.jar"
            )),
            root.join(format!("versions/{version}/{version}.jar")),
        ])
        .chain(instance.into_iter().flat_map(|instance| {
            [
                instance.join(format!("minecraft/versions/{version}/{version}.jar")),
                instance.join(format!(".minecraft/versions/{version}/{version}.jar")),
            ]
        }));
    candidates.into_iter().find(|path| path.is_file())
}

/// The instance in `root` whose `mmc-pack.json` names `net.minecraft` at `version`.
fn prism_instance(root: &Path, version: &str) -> Option<PathBuf> {
    let mut instances: Vec<PathBuf> = fs::read_dir(root.join("instances"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("mmc-pack.json").is_file())
        .collect();
    instances.sort();
    instances.into_iter().find(|instance| {
        read_json(&instance.join("mmc-pack.json")).is_ok_and(|pack| {
            pack.get("components")
                .and_then(Value::as_array)
                .is_some_and(|components| {
                    components.iter().any(|component| {
                        component.get("uid").and_then(Value::as_str) == Some("net.minecraft")
                            && component.get("version").and_then(Value::as_str) == Some(version)
                    })
                })
        })
    })
}

/// A Prism Launcher or MultiMC tree holding the pinned version, read as a whole. `path` may be
/// the launcher root, an `instances/<name>` folder, or the game folder inside one.
pub fn prism_game_files(path: &Path, version: &str) -> Option<GameFiles> {
    let mut instance = None;
    let mut root = None;
    for dir in path.ancestors().take(5) {
        if dir.join("mmc-pack.json").is_file() {
            instance = Some(dir.to_path_buf());
            root = dir
                .ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == "instances"))
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .or_else(|| dir.parent().map(Path::to_path_buf));
            break;
        }
        if dir.join("instances").is_dir()
            || dir.join("prismlauncher.cfg").is_file()
            || dir.join("meta/net.minecraft").is_dir()
        {
            root = Some(dir.to_path_buf());
            break;
        }
    }
    if root
        .as_ref()
        .is_none_or(|root| !root.join("libraries").is_dir())
    {
        return None;
    }
    let root = root?;
    if !root.join("assets").is_dir() {
        return None;
    }
    if instance.is_none() {
        instance = prism_instance(&root, version);
    }
    let manifest = prism_manifest(&root, instance.as_deref(), version)?;
    let manifest_json = read_json(&manifest).ok()?;
    let client = prism_client_jar(&root, instance.as_deref(), version, &manifest_json)?;
    let folder = instance
        .as_ref()
        .map(|instance| instance.join("minecraft"))
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(|| root.clone());
    Some(GameFiles {
        folder,
        manifest,
        client,
        libraries: root.join("libraries"),
        assets: root.join("assets"),
        runtimes: root.join("java"),
        prism: Some(PrismFiles { root, instance }),
        searched: Vec::new(),
    })
}

/// Copy one file from the player's install, checked like a download; an existing verified
/// copy is kept.
pub(crate) fn import_copy(
    source: &Path,
    destination: &Path,
    checksum: &str,
    algorithm: &str,
    hint: &str,
) -> Result<PathBuf, String> {
    crate::files::Import::stage(source, destination, checksum, algorithm, false)
        .map_err(|error| {
            if !source.is_file() {
                format!("Missing {}. {hint}", source.display())
                    .trim()
                    .to_string()
            } else {
                error
            }
        })?
        .commit()
}

/// Whether a version file is a Prism Launcher/MultiMC component rather than Mojang's JSON:
/// it names the client jar as a Maven artifact (`mainJar`) and has no `downloads`.
fn prism_metadata(manifest: &Value) -> bool {
    manifest.get("mainJar").is_some()
        || manifest.get("uid").is_some()
        || manifest.get("formatVersion").is_some()
}

/// Whether a (possibly normalized) version file still describes the pinned release: its id,
/// both jars' SHA-1s and its Java version. Every jar and library is checked against its own
/// SHA-1 afterwards, so this is what lets a launcher's rewrite stand in for Mojang's JSON.
fn manifest_pins_match(lock: &Lock, manifest: &Value) -> bool {
    let download = |side: &str| {
        manifest
            .get("downloads")
            .and_then(|downloads| downloads.get(side))
            .and_then(|download| download.get("sha1"))
            .and_then(Value::as_str)
    };
    manifest.get("id").and_then(Value::as_str) == Some(lock.version.as_str())
        && download("client") == lock.pin("client_sha1").ok()
        && download("server") == lock.pin("server_sha1").ok()
        && manifest
            .get("javaVersion")
            .and_then(|java| java.get("majorVersion"))
            .and_then(Value::as_i64)
            == Some(lock.java_major)
}

/// Adds the Maven path to a library whose metadata only has a name and a download URL (Prism's
/// component metadata). Prism stores a native's classifier in the artifact name, so the name's
/// own path is where the launcher has the jar.
fn fill_library_path(library: &mut Value) {
    let Value::Object(fields) = library else {
        return;
    };
    let name = fields
        .iter()
        .find(|(key, _)| key == "name")
        .and_then(|(_, value)| value.as_str())
        .unwrap_or("")
        .to_string();
    let Some((_, Value::Object(downloads))) = fields.iter_mut().find(|(key, _)| key == "downloads")
    else {
        return;
    };
    let Some((_, Value::Object(artifact))) =
        downloads.iter_mut().find(|(key, _)| key == "artifact")
    else {
        return;
    };
    if artifact.iter().any(|(key, _)| key == "path") {
        return;
    }
    if let Some(path) = maven_relative(&name) {
        artifact.push(("path".into(), Value::Str(path)));
    }
}

/// The component metadata a Prism instance needs beside `net.minecraft` (its LWJGL libraries),
/// from the instance's `mmc-pack.json` or the version JSON's `requires`.
fn component_libraries(prism: &PrismFiles, manifest: &Value, libraries: &mut Vec<Value>) {
    let mut components: Vec<(String, String)> = Vec::new();
    if let Some(instance) = &prism.instance {
        if let Ok(pack) = read_json(&instance.join("mmc-pack.json")) {
            for component in pack
                .get("components")
                .and_then(Value::as_array)
                .unwrap_or(&[])
            {
                let uid = component.get("uid").and_then(Value::as_str);
                let version = component.get("version").and_then(Value::as_str);
                if let (Some(uid), Some(version)) = (uid, version) {
                    if uid != "net.minecraft" {
                        components.push((uid.to_string(), version.to_string()));
                    }
                }
            }
        }
    }
    // `requires` also names the LWJGL component when an instance's `mmc-pack.json` does not.
    for requires in manifest
        .get("requires")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        let uid = requires.get("uid").and_then(Value::as_str);
        let version = requires
            .get("suggests")
            .or_else(|| requires.get("equals"))
            .or_else(|| requires.get("version"))
            .and_then(Value::as_str);
        if let (Some(uid), Some(version)) = (uid, version) {
            if uid != "net.minecraft" && !components.iter().any(|(seen, _)| seen == uid) {
                components.push((uid.to_string(), version.to_string()));
            }
        }
    }
    for (uid, version) in components {
        // Vanilla's client libraries only: a mod loader's component brings its own.
        if uid != "org.lwjgl3" && uid != "org.lwjgl" {
            continue;
        }
        let Some(relative) = safe_relative(&format!("{uid}/{version}.json")) else {
            continue;
        };
        let Ok(meta) = read_json(&prism.root.join("meta").join(relative)) else {
            continue;
        };
        if let Some(extra) = meta.get("libraries").and_then(Value::as_array) {
            libraries.extend(extra.iter().cloned());
        }
    }
    let mut seen = std::collections::HashSet::new();
    libraries.retain(|library| {
        let name = library.get("name").and_then(Value::as_str).unwrap_or("");
        name.is_empty() || seen.insert(name.to_string())
    });
}

/// A Prism Launcher/MultiMC version file in Mojang's shape: the id, both jars' SHA-1s and the
/// Java version from research-lock.json, and the LWJGL component's libraries merged in.
fn normalize_prism_manifest(lock: &Lock, files: &GameFiles, mut manifest: Value) -> Value {
    manifest.insert("id", Value::str(&lock.version));
    let mut downloads = manifest
        .get("downloads")
        .cloned()
        .unwrap_or(Value::Object(Vec::new()));
    let main = manifest
        .get("mainJar")
        .and_then(|jar| jar.get("downloads"))
        .and_then(|downloads| downloads.get("artifact"))
        .cloned();
    let mut client = main.unwrap_or(Value::Object(Vec::new()));
    if let Ok(sha1) = lock.pin("client_sha1") {
        client.insert("sha1", Value::str(sha1));
    }
    downloads.insert("client", client);
    let mut server = downloads
        .get("server")
        .cloned()
        .unwrap_or(Value::Object(Vec::new()));
    if let Ok(sha1) = lock.pin("server_sha1") {
        server.insert("sha1", Value::str(sha1));
    }
    downloads.insert("server", server);
    manifest.insert("downloads", downloads);
    let mut java = manifest
        .get("javaVersion")
        .cloned()
        .unwrap_or(Value::Object(Vec::new()));
    java.insert("majorVersion", Value::Int(lock.java_major.to_string()));
    manifest.insert("javaVersion", java);

    let mut libraries: Vec<Value> = manifest
        .get("libraries")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .to_vec();
    if let Some(prism) = &files.prism {
        component_libraries(prism, &manifest, &mut libraries);
    }
    for library in &mut libraries {
        fill_library_path(library);
    }
    manifest.insert("libraries", Value::Array(libraries));
    manifest
}

/// The pinned version JSON from the launcher's install. The launcher's copy wins over the
/// cached one so the manifest matches the asset index installed alongside it.
pub(crate) fn read_manifest(lock: &Lock, files: &GameFiles) -> Result<(Value, Vec<u8>), String> {
    let version = &lock.version;
    let destination = lock.directory.join("manifest.json");
    let source = &files.manifest;
    let parse = |path: &Path, bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(pyjson::loads)
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let hash = |bytes: &[u8]| crate::hex(&<sha1::Sha1 as sha2::Digest>::digest(bytes));
    let cached = || {
        crate::read(&destination)
            .ok()
            .filter(|b| lock.manifest_accepted(&hash(b)))
    };
    let (manifest, bytes) = if source.is_file() {
        let bytes = crate::read(source)?;
        let manifest = parse(source, &bytes)?;
        if files.prism.is_some() && prism_metadata(&manifest) {
            let manifest = normalize_prism_manifest(lock, files, manifest);
            if !manifest_pins_match(lock, &manifest) {
                return Err(format!(
                    "{} does not describe the pinned {version} release",
                    source.display()
                ));
            }
            let bytes = (pyjson::dumps(&manifest, &pyjson::INDENT2) + "\n").into_bytes();
            return Ok((manifest, bytes));
        }
        let downloads = manifest.get("downloads");
        let sha1 = |side: &str| {
            downloads
                .and_then(|d| d.get(side))
                .and_then(|d| d.get("sha1"))
                .and_then(Value::as_str)
        };
        if manifest.get("id").and_then(Value::as_str) != Some(version)
            || sha1("client") != Some(lock.pin("client_sha1")?)
            || sha1("server") != Some(lock.pin("server_sha1")?)
        {
            return Err(format!(
                "{} does not describe the pinned {version} release",
                source.display()
            ));
        }
        let checksum = hash(&bytes);
        if !lock.manifest_accepted(&checksum) {
            // Another launcher's rewrite of Mojang's file (HMCL and PCL add their own fields to
            // the same jars, #1772), or one Mojang republished: Mojang's own copy saved as the
            // imported one is used instead.
            let pinned = lock.pin("manifest_sha1")?;
            let bytes = cached().ok_or_else(|| {
                format!(
                    "{} is not a {version} version file Horizon knows (sha1 {checksum}): your \
                     launcher may have rewritten it, or Mojang republished it. Prepare from the \
                     Horizon launcher, which downloads Mojang's own, or save \
                     https://piston-meta.mojang.com/v1/packages/{pinned}/{version}.json as {} \
                     and prepare again.",
                    source.display(),
                    destination.display()
                )
            })?;
            (parse(&destination, &bytes)?, bytes)
        } else {
            (manifest, bytes)
        }
    } else {
        let bytes = cached()
            .ok_or_else(|| format!("Missing {}. {}", source.display(), files.hint(version)))?;
        (parse(&destination, &bytes)?, bytes)
    };
    let java = manifest
        .get("javaVersion")
        .and_then(|j| j.get("majorVersion"))
        .and_then(Value::as_i64);
    if java != Some(lock.java_major) {
        return Err("Manifest Java version does not match lock file".into());
    }
    Ok((manifest, bytes))
}

/// Asset commands may seed the offline cache, but must never replace a library set's
/// manifest with the one that happens to accompany the asset index.
pub(crate) fn import_manifest(lock: &Lock, files: &GameFiles) -> Result<Value, String> {
    let (manifest, bytes) = read_manifest(lock, files)?;
    let cached = lock.directory.join("manifest.json");
    match fs::read_to_string(&cached) {
        Ok(text) if pyjson::loads(&text).is_ok() => {}
        Err(e)
            if !matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
            ) =>
        {
            return Err(format!("{}: {e}", cached.display()));
        }
        _ => publish_manifest(lock, &bytes)?,
    }
    Ok(manifest)
}

/// Under the preparation lock, retire the old source flags before switching manifests.
/// Without flags, only a pinned Mojang manifest and a real server jar can verify.
fn publish_manifest(lock: &Lock, bytes: &[u8]) -> Result<(), String> {
    let staged = crate::files::Import::stage_bytes(&lock.directory.join("manifest.json"), bytes)?;
    let prepared = lock.directory.join("prepared.json");
    match fs::remove_file(&prepared) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", prepared.display())),
    }
    staged.commit().map(|_| ())
}

/// The server jar, or `None` when a Prism install has none and the client jar stands in for it
/// (the client jar contains every server class, so the exporters and data generator run on it).
fn import_server(
    lock: &Lock,
    server_jar: Option<&Path>,
    client_fallback: bool,
) -> Result<Option<PathBuf>, String> {
    let version = &lock.version;
    let destination = lock.directory.join("jars/server.jar");
    let checksum = lock.pin("server_sha1")?;
    let hint = hint(SERVER_HINT, version);
    let source = server_jar
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HORIZON_SERVER_JAR").map(PathBuf::from));
    let Some(source) = source else {
        if destination.exists() && digest(&destination, "sha1")? == checksum {
            return Ok(Some(destination));
        }
        if client_fallback {
            return Ok(None);
        }
        return Err(format!("No {version} server jar. {hint}"));
    };
    import_copy(&expand_user(&source), &destination, checksum, "sha1", &hint).map(Some)
}

/// The launcher's `os.name` for this machine.
fn rule_system() -> &'static str {
    if cfg!(target_os = "macos") {
        "osx"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// This machine's architecture and its aliases, as Python's `platform.machine()` names them.
fn rule_architectures() -> Vec<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => vec!["x86_64", "amd64", "x64"],
        "aarch64" => vec!["arm64", "aarch64"],
        "x86" => vec!["i686"],
        other => vec![other],
    }
}

/// The kernel release Python's `platform.release()` reports (only old version JSONs ask).
fn os_release() -> String {
    #[cfg(unix)]
    {
        if let Ok(out) = std::process::Command::new("uname").arg("-r").output() {
            return String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
    }
    String::new()
}

/// The official launcher's rules: the last matching rule decides, no rules means allowed.
fn library_allowed(library: &Value) -> Result<bool, String> {
    let system = rule_system();
    let architectures = rule_architectures();
    let rules = library
        .get("rules")
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    let mut allowed = rules.is_empty();
    for rule in rules {
        let empty = Value::Object(Vec::new());
        let os = rule.get("os").unwrap_or(&empty);
        let name = os.get("name").and_then(Value::as_str).unwrap_or(system);
        // Prism's metadata names an ARM native's OS `osx-arm64` (`linux-arm64`, `windows-arm64`).
        let arm_name = name
            .strip_suffix("-arm64")
            .filter(|_| architectures.contains(&"arm64"));
        if arm_name.unwrap_or(name) != system {
            continue;
        }
        if let Some(arch) = os.get("arch") {
            let pattern = regex::Regex::new(&format!("^(?:{})$", arch.as_str().unwrap_or("")))
                .map_err(|e| e.to_string())?;
            if !architectures.iter().any(|name| pattern.is_match(name)) {
                continue;
            }
        }
        if let Some(version) = os.get("version") {
            let pattern =
                regex::Regex::new(version.as_str().unwrap_or("")).map_err(|e| e.to_string())?;
            if !pattern.is_match(&os_release()) {
                continue;
            }
        }
        if rule.get("features").is_some_and(|f| match f {
            Value::Object(o) => !o.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Null | Value::Bool(false) => false,
            Value::Str(s) => !s.is_empty(),
            _ => true,
        }) {
            continue;
        }
        allowed = rule.get("action").and_then(Value::as_str) == Some("allow");
    }
    Ok(allowed)
}

fn classifier_ends_with(classifier: &str, names: &[&str]) -> bool {
    names.iter().any(|name| {
        classifier == *name
            || classifier
                .strip_suffix(name)
                .is_some_and(|rest| rest.ends_with('-'))
    })
}

/// Modern manifests list x64 and ARM natives with OS-only rules; keep this machine's. A plain
/// natives-<os> jar is the x64 build when the manifest also lists an ARM variant of it. Prism's
/// metadata moves the classifier into the artifact name (`com.mojang:jtracy-natives-macos:1.14.38`).
fn native_library_matches(library: &Value, names: &[&str]) -> bool {
    let arm = rule_architectures().contains(&"arm64");
    let name = library.get("name").and_then(Value::as_str).unwrap_or("");
    let (classifier, variant) = match name.split(':').collect::<Vec<_>>()[..] {
        [group, artifact, version] if artifact.contains("-natives-") => {
            (artifact, format!("{group}:{artifact}-{{}}:{version}"))
        }
        [_, _, _, classifier, ..] => (classifier, format!("{name}-{{}}")),
        _ => ("", String::new()),
    };
    if classifier_ends_with(classifier, &["arm64", "aarch64", "aarch_64"]) {
        return arm;
    }
    if classifier_ends_with(classifier, &["x86_64", "x64"]) {
        return !arm;
    }
    if arm && classifier.contains("natives-") {
        return !["arm64", "aarch64"]
            .iter()
            .any(|suffix| names.contains(&variant.replace("{}", suffix).as_str()));
    }
    true
}

/// The client libraries the official launcher installs on this OS and architecture: each
/// library's Maven name and its download.
fn client_library_artifacts(manifest: &Value) -> Result<Vec<(&str, &Value)>, String> {
    let libraries = manifest
        .get("libraries")
        .and_then(Value::as_array)
        .ok_or("The version JSON has no libraries")?;
    let names: Vec<&str> = libraries
        .iter()
        .filter_map(|l| l.get("name").and_then(Value::as_str))
        .collect();
    let mut artifacts = Vec::new();
    for library in libraries {
        let Some(artifact) = library.get("downloads").and_then(|d| d.get("artifact")) else {
            continue;
        };
        if library_allowed(library)? && native_library_matches(library, &names) {
            let name = library.get("name").and_then(Value::as_str).unwrap_or("");
            artifacts.push((name, artifact));
        }
    }
    Ok(artifacts)
}

/// Netty's native transports (`io.netty:netty-transport-native-kqueue:4.2.16.Final:osx-aarch_64`,
/// the epoll ones on Linux): the game uses one when it loads and Netty NIO otherwise
/// (`EventLoopGroupHolder.remote` asks `KQueue.isAvailable()`, then `Epoll.isAvailable()`), and
/// Prism Launcher never downloads them (#1487). Preparing imports one when the launcher has it.
fn runs_without(name: &str) -> bool {
    let mut parts = name.split(':');
    parts.next() == Some("io.netty")
        && parts
            .next()
            .is_some_and(|artifact| artifact.starts_with("netty-transport-native-"))
        && parts.nth(1).is_some()
}

/// A relative path with only normal components and forward slashes, from a manifest or bundle.
pub(crate) fn safe_relative(path: &str) -> Option<PathBuf> {
    if path.contains('\\') || path.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    // A colon in any part is a Windows drive or alternate data stream, never a Maven path.
    if parts.is_empty() || parts.iter().any(|p| *p == ".." || p.contains(':')) {
        return None;
    }
    let path: PathBuf = parts.iter().collect();
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then_some(path)
}

/// A launcher's copy of the library `name`, whose path in the version JSON is `relative`, under
/// its game folder `minecraft`: at that path, else where Prism Launcher keeps it (#849). Prism's
/// metadata moves a native jar's classifier into its artifact name
/// (`com.mojang:jtracy:1.14.38:natives-windows` is its `com.mojang:jtracy-natives-windows:1.14.38`)
/// and Prism keeps libraries at their name's path, so the same jar, with the same sha1, is in
/// `com/mojang/jtracy-natives-windows/1.14.38/jtracy-natives-windows-1.14.38.jar`. The path the
/// version JSON gives is returned when neither exists, for the error to name.
pub fn launcher_library(minecraft: &Path, name: &str, relative: &Path) -> PathBuf {
    library_in(&minecraft.join("libraries"), name, relative)
}

/// `launcher_library` in a libraries folder of its own.
fn library_in(libraries: &Path, name: &str, relative: &Path) -> PathBuf {
    let official = libraries.join(relative);
    if official.is_file() {
        return official;
    }
    prism_library(libraries, name)
        .filter(|prism| prism.is_file())
        .unwrap_or(official)
}

/// Where Prism Launcher keeps a library with a classifier: at the path of its name with the
/// classifier moved into the artifact name.
fn prism_library(libraries: &Path, name: &str) -> Option<PathBuf> {
    let [group, artifact, version, classifier] = name.split(':').collect::<Vec<_>>()[..] else {
        return None;
    };
    let artifact = format!("{artifact}-{classifier}");
    let path = format!(
        "{}/{artifact}/{version}/{artifact}-{version}.jar",
        group.replace('.', "/")
    );
    safe_relative(&path).map(|p| libraries.join(p))
}

fn checksum_valid(path: &Path, sha1: &str) -> bool {
    path.is_file() && digest(path, "sha1").ok().as_deref() == Some(sha1)
}

/// The copy of a library the import reads: [`library_in`]'s, unless that is a jar at the version
/// JSON's path whose sha1 differs while Prism's copy at its name's path has the right one.
fn library_source(libraries: &Path, name: &str, relative: &Path, sha1: &str) -> PathBuf {
    let found = library_in(libraries, name, relative);
    match prism_library(libraries, name) {
        Some(prism)
            if prism != found
                && prism.is_file()
                && !checksum_valid(&found, sha1)
                && checksum_valid(&prism, sha1) =>
        {
            prism
        }
        _ => found,
    }
}

/// A Netty native transport the game runs without, missing from the launcher's folder (`source`;
/// None once imported) and with no checksum-valid import of it: the download plan, the import
/// and the check after it all leave it out rather than fail, and never put a corrupt copy on
/// the classpath.
fn optional_and_absent(name: &str, source: Option<&Path>, destination: &Path, sha1: &str) -> bool {
    runs_without(name)
        && source.is_none_or(|source| !source.is_file())
        && !checksum_valid(destination, sha1)
}

fn artifact_fields(artifact: &Value) -> Result<(&str, &str), String> {
    let path = artifact.get("path").and_then(Value::as_str);
    let sha1 = artifact.get("sha1").and_then(Value::as_str);
    path.zip(sha1)
        .ok_or_else(|| "A library in the version JSON has no path or sha1".to_string())
}

/// `(sha256, identifier, path)` lines of a server bundle's versions.list or libraries.list.
fn bundle_entries(
    archive: &mut crate::Jar,
    name: &str,
) -> Result<Vec<(String, String, PathBuf, String)>, String> {
    let text = crate::zip_text(archive, name)?;
    let mut entries = Vec::new();
    for line in crate::split_lines(&text) {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [checksum, identifier, relative] = fields[..] else {
            return Err(format!("Malformed line in {name}"));
        };
        let path =
            safe_relative(relative).ok_or_else(|| format!("Unsafe bundled path: {relative}"))?;
        // PurePosixPath's text: empty and `.` parts dropped.
        let posix = relative
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect::<Vec<_>>()
            .join("/");
        entries.push((checksum.to_string(), identifier.to_string(), path, posix));
    }
    Ok(entries)
}

fn extract_verified(
    archive: &mut crate::Jar,
    member: &str,
    destination: &Path,
    checksum: &str,
) -> Result<(), String> {
    let data = crate::zip_bytes(archive, member)?;
    if crate::sha256_hex(&data) != checksum {
        return Err(format!("Bundled artifact checksum mismatch: {member}"));
    }
    fs::create_dir_all(destination.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(destination, data).map_err(|e| format!("{}: {e}", destination.display()))
}

/// Modern server downloads are launchers: the game jar and its libraries are inside.
fn unpack_server(
    server: PathBuf,
    directory: &Path,
    version: &str,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let mut archive = crate::open_zip(&server)?;
    if archive.index_for_name("META-INF/versions.list").is_none() {
        return Ok((server, Vec::new()));
    }
    let versions = bundle_entries(&mut archive, "META-INF/versions.list")?;
    if versions.len() != 1 || versions[0].1 != version {
        return Err("Expected one bundled server matching the pinned version".into());
    }
    let (checksum, _, _, relative) = &versions[0];
    let game = directory.join("jars/server-game.jar");
    extract_verified(
        &mut archive,
        &format!("META-INF/versions/{relative}"),
        &game,
        checksum,
    )?;
    let entries = bundle_entries(&mut archive, "META-INF/libraries.list")?;
    let libraries = crate::pool::map(&entries, |(checksum, _, path, relative)| {
        let destination = directory.join("libraries/server").join(path);
        extract_verified(
            &mut archive.clone(),
            &format!("META-INF/libraries/{relative}"),
            &destination,
            checksum.as_str(),
        )?;
        Ok(destination)
    })?;
    Ok((game, libraries))
}

/// The import's library step: every client library `manifest` lists for this OS, copied from the
/// launcher's `libraries` folder into `directory`'s `libraries/client` (a version's
/// [`Lock::directory`]) and checked against its sha1, where a checksum-valid copy is kept.
pub fn import_client_libraries(
    libraries: &Path,
    manifest: &Value,
    directory: &Path,
    hint: &str,
    log: Log,
) -> Result<Vec<PathBuf>, String> {
    let mut imports = Vec::new();
    for (name, artifact) in client_library_artifacts(manifest)? {
        let (path, sha1) = artifact_fields(artifact)?;
        let relative = safe_relative(path).ok_or("Unsafe library path")?;
        let source = library_source(libraries, name, &relative, sha1);
        let destination = directory.join("libraries/client").join(&relative);
        if optional_and_absent(name, Some(&source), &destination, sha1) {
            log(&format!(
                "No {name} in {}: the game runs without it",
                libraries.display()
            ));
            continue;
        }
        imports.push((source, destination, sha1));
    }
    crate::pool::map(&imports, |(source, destination, sha1)| {
        import_copy(source, destination, sha1, "sha1", hint)
    })
}

/// Imports the player's own pinned game files into `.local/minecraft/<version>` and writes the
/// class inventories and prepared.json (tools/lab.py `prepare`). The decompiler lab.py also
/// fetches is a development tool, not something preparing needs; `tools/lab.py prepare` gets it.
pub fn import(
    root: &Path,
    lock: &Lock,
    minecraft: Option<&Path>,
    inputs: &Inputs,
    server_jar: Option<&Path>,
    log: Log,
) -> Result<(), String> {
    let files = game_files(minecraft, &lock.version).with(inputs, &lock.version);
    let (manifest, bytes) = read_manifest(lock, &files)?;
    let client = import_copy(
        &files.client,
        &lock.directory.join("jars/client.jar"),
        lock.pin("client_sha1")?,
        "sha1",
        &files.hint(&lock.version),
    )?;
    let downloads = manifest.get("downloads");
    if downloads.and_then(|d| d.get("client_mappings")).is_some()
        || downloads.and_then(|d| d.get("server_mappings")).is_some()
    {
        return Err(
            "This workflow targets unobfuscated releases. Older releases need a remapping stage."
                .into(),
        );
    }
    let id = manifest
        .get("id")
        .and_then(Value::as_str)
        .ok_or("The version JSON has no id")?;
    // The jar read, which --client-jar may have named outside the Minecraft folder.
    log(&format!(
        "Imported client {id} from {}",
        files.client.display()
    ));
    let client_libraries = import_client_libraries(
        &files.libraries,
        &manifest,
        &lock.directory,
        &files.hint(&lock.version),
        log,
    )?;
    // Prism Launcher never downloads the server jar. Its client jar contains every server class
    // (and Prism's libraries are a superset of the server bundle's), so the client jar is the
    // server side of exporters and the data generator instead.
    let (server, server_libraries, server_from_client) =
        match import_server(lock, server_jar, files.prism.is_some())? {
            Some(server) => {
                let (game, libraries) = unpack_server(server, &lock.directory, id)?;
                (game, libraries, false)
            }
            None => {
                log("Prism has no server jar: using its client jar for the server side");
                (client.clone(), client_libraries.clone(), true)
            }
        };
    publish_manifest(lock, &bytes)?;
    write_import_metadata(
        root,
        lock,
        &client,
        &server,
        &client_libraries,
        &server_libraries,
        files.prism.is_some(),
        server_from_client,
        log,
    )
}

fn write_import_metadata(
    root: &Path,
    lock: &Lock,
    client: &Path,
    server: &Path,
    client_libraries: &[PathBuf],
    server_libraries: &[PathBuf],
    manifest_from_prism: bool,
    server_from_client: bool,
    log: Log,
) -> Result<(), String> {
    let sides = [("client", client), ("server", server)];
    let inventories = crate::pool::map(&sides, |(_, jar)| crate::inventory::inventory(jar))?;
    for ((side, _), data) in sides.into_iter().zip(inventories) {
        let count = |key| data.get(key).cloned().unwrap_or(Value::Null);
        write_json(
            &lock
                .directory
                .join(format!("reports/{side}-inventory.json")),
            &data,
        )?;
        log(&format!(
            "{side}: {} classes, {} methods",
            pyjson::dumps(&count("class_count"), &pyjson::DEFAULT),
            pyjson::dumps(&count("method_count"), &pyjson::DEFAULT)
        ));
    }
    let paths = |list: &[PathBuf]| -> Result<Value, String> {
        Ok(Value::Array(
            list.iter()
                .map(|p| relative_display(p, root).map(Value::Str))
                .collect::<Result<_, _>>()?,
        ))
    };
    write_json(
        &lock.directory.join("prepared.json"),
        &Value::Object(vec![
            ("version".into(), Value::str(&lock.version)),
            (
                "manifest_source".into(),
                Value::str(if manifest_from_prism {
                    "prism"
                } else {
                    "mojang"
                }),
            ),
            (
                "server_source".into(),
                Value::str(if server_from_client { "client" } else { "jar" }),
            ),
            (
                "jars".into(),
                Value::Object(vec![
                    ("client".into(), Value::Str(relative_display(client, root)?)),
                    ("server".into(), Value::Str(relative_display(server, root)?)),
                ]),
            ),
            (
                "libraries".into(),
                Value::Object(vec![
                    ("client".into(), paths(client_libraries)?),
                    ("server".into(), paths(server_libraries)?),
                ]),
            ),
        ]),
    )?;
    log(&format!("Artifacts: {}", lock.directory.display()));
    Ok(())
}

/// The checked jars (`client`, `server` = the bundle's inner game jar) and the server
/// libraries, authenticated against the lock and the bundle's own checksums on every run.
pub struct Artifacts {
    pub manifest: Value,
    pub jars: HashMap<&'static str, PathBuf>,
    pub libraries: Vec<PathBuf>,
    /// The version JSON came from Prism's rewritten metadata (`prepared.json`'s
    /// `manifest_source`); its SHA-1 is not one Mojang published, so `verify` checks its pins.
    pub manifest_from_prism: bool,
    /// There was no server jar: the client jar is the server side (`server_source: "client"`).
    pub server_from_client: bool,
}

/// Reuses checked imports from this root or another installed version beside it.
pub fn reuse_imported(root: &Path, log: Log) -> Result<bool, String> {
    reuse_imported_with(root, log, None)
}

/// As [`reuse_imported`], letting the launcher cancel between lock attempts.
pub fn reuse_imported_with(
    root: &Path,
    log: Log,
    pause: Option<&dyn Fn() -> Result<(), String>>,
) -> Result<bool, String> {
    let _local_lock = crate::hold_lock_with(&root.join(".local"), log, pause)?;
    Ok(reuse_verified(root, log)?.is_some())
}

/// Keep this preparation's verified artifacts and client libraries for the exporters.
pub(crate) fn reuse_verified(
    root: &Path,
    log: Log,
) -> Result<Option<(Artifacts, Vec<PathBuf>)>, String> {
    let root = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let lock = Lock::read(&root)?;
    let checked = |directory: PathBuf| -> Result<(Artifacts, Vec<PathBuf>), String> {
        let candidate = Lock {
            json: lock.json.clone(),
            version: lock.version.clone(),
            java_major: lock.java_major,
            directory,
        };
        let found = verify(&candidate)?;
        let client = client_libraries(&candidate, &found.manifest)?;
        Ok((found, client))
    };
    if let Ok((found, client_libraries)) = checked(lock.directory.clone()) {
        if [
            "prepared.json",
            "reports/client-inventory.json",
            "reports/server-inventory.json",
        ]
        .iter()
        .any(|path| !lock.directory.join(path).is_file())
        {
            write_import_metadata(
                &root,
                &lock,
                &found.jars["client"],
                &found.jars["server"],
                &client_libraries,
                &found.libraries,
                found.manifest_from_prism,
                found.server_from_client,
                log,
            )?;
        }
        log(&format!("Using imported Minecraft {}", lock.version));
        return Ok(Some((found, client_libraries)));
    }
    let Some(versions) = root.parent() else {
        return Ok(None);
    };
    // Sibling discovery is intended for the launcher's versions/ folder.
    let mut siblings: Vec<_> = fs::read_dir(versions)
        .map_err(|e| format!("{}: {e}", versions.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path != &root && path.is_dir())
        .collect();
    siblings.sort();
    for sibling in siblings {
        let source = sibling.join(".local/minecraft").join(&lock.version);
        let Ok((found, client)) = checked(source.clone()) else {
            continue;
        };
        let mut files = vec![
            source.join("jars/client.jar"),
            source.join("jars/server.jar"),
            found.jars["server"].clone(),
        ];
        files.extend(found.libraries);
        files.extend(client);
        for file in files.into_iter().filter(|file| file.is_file()) {
            let relative = file.strip_prefix(&source).map_err(|e| e.to_string())?;
            import_copy(
                &file,
                &lock.directory.join(relative),
                &digest(&file, "sha256")?,
                "sha256",
                "",
            )?;
        }
        publish_manifest(&lock, &crate::read(&source.join("manifest.json"))?)?;
        // Never install a sibling's source flags until its copied files have verified.
        let copied =
            verify_with_sources(&lock, found.manifest_from_prism, found.server_from_client)?;
        if copied.manifest != found.manifest {
            return Err("Sibling manifest changed during preparation".into());
        }
        let found = copied;
        let client_libraries = client_libraries(&lock, &found.manifest)?;
        write_import_metadata(
            &root,
            &lock,
            &found.jars["client"],
            &found.jars["server"],
            &client_libraries,
            &found.libraries,
            found.manifest_from_prism,
            found.server_from_client,
            log,
        )?;
        log(&format!(
            "Reused imported Minecraft {} from {}",
            lock.version,
            sibling.display()
        ));
        return Ok(Some((found, client_libraries)));
    }
    Ok(None)
}

pub fn verify(lock: &Lock) -> Result<Artifacts, String> {
    let prepared = read_json(&lock.directory.join("prepared.json")).ok();
    let source = |key: &str| {
        prepared
            .as_ref()
            .and_then(|prepared| prepared.get(key))
            .and_then(Value::as_str)
    };
    let manifest_from_prism = source("manifest_source") == Some("prism");
    let server_from_client = source("server_source") == Some("client");
    verify_with_sources(lock, manifest_from_prism, server_from_client)
}

fn verify_with_sources(
    lock: &Lock,
    manifest_from_prism: bool,
    server_from_client: bool,
) -> Result<Artifacts, String> {
    let manifest_path = lock.directory.join("manifest.json");
    if !manifest_path.exists() {
        return Err(format!(
            "{} is missing: prepare with --prepare first",
            manifest_path.display()
        ));
    }
    // Hashed and parsed from one read: a file changed between two reads is never half trusted.
    let bytes = crate::read(&manifest_path)?;
    let accepted =
        lock.manifest_accepted(&crate::hex(&<sha1::Sha1 as sha2::Digest>::digest(&bytes)));
    let manifest = String::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(|text| pyjson::loads(&text))
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    if !accepted && !(manifest_from_prism && manifest_pins_match(lock, &manifest)) {
        return Err("Manifest checksum changed; prepare again with --prepare".into());
    }
    let id = manifest.get("id").and_then(Value::as_str).unwrap_or("");
    if id != lock.version {
        return Err("Manifest version differs from the lock".into());
    }
    let mut jars = HashMap::new();
    let client = lock.directory.join("jars/client.jar");
    let pinned = manifest
        .get("downloads")
        .and_then(|downloads| downloads.get("client"))
        .and_then(|download| download.get("sha1"))
        .and_then(Value::as_str);
    let good = pinned == Some(lock.pin("client_sha1")?)
        && client.exists()
        && Some(digest(&client, "sha1")?.as_str()) == pinned;
    if !good {
        return Err("client artifact checksum changed; prepare again with --prepare".into());
    }
    jars.insert("client", client.clone());
    if server_from_client {
        // Prism keeps no server jar: the client jar is the server side (its classes are a
        // superset of the bundled server's), and the client libraries are its classpath.
        jars.insert("server", client);
        let libraries = client_libraries(lock, &manifest)?;
        return Ok(Artifacts {
            manifest,
            jars,
            libraries,
            manifest_from_prism,
            server_from_client,
        });
    }
    let server = lock.directory.join("jars/server.jar");
    let pinned = manifest
        .get("downloads")
        .and_then(|downloads| downloads.get("server"))
        .and_then(|download| download.get("sha1"))
        .and_then(Value::as_str);
    let good = pinned == Some(lock.pin("server_sha1")?)
        && server.exists()
        && Some(digest(&server, "sha1")?.as_str()) == pinned;
    if !good {
        return Err("server artifact checksum changed; prepare again with --prepare".into());
    }
    let mut archive = crate::open_zip(&server)?;
    let versions = bundle_entries(&mut archive, "META-INF/versions.list")?;
    if versions.len() != 1 || versions[0].1 != id {
        return Err("Unexpected server bundle".into());
    }
    let game = lock.directory.join("jars/server-game.jar");
    if !game.exists() || digest(&game, "sha256")? != versions[0].0 {
        return Err("Inner server artifact checksum changed".into());
    }
    jars.insert("server", game);
    let entries = bundle_entries(&mut archive, "META-INF/libraries.list")?;
    let libraries = crate::pool::map(&entries, |(checksum, _, path, relative)| {
        let library = lock.directory.join("libraries/server").join(path);
        if !library.exists() || digest(&library, "sha256")? != *checksum {
            return Err(format!("Dependency checksum changed: {relative}"));
        }
        Ok(library)
    })?;
    Ok(Artifacts {
        manifest,
        jars,
        libraries,
        manifest_from_prism,
        server_from_client,
    })
}

/// The client libraries, checked against the version JSON (tools/test_model_baking_parity.py's
/// `client_libraries`); the client-side exporters compile against them. A native transport the
/// player's launcher did not have is left out.
pub fn client_libraries(lock: &Lock, manifest: &Value) -> Result<Vec<PathBuf>, String> {
    let artifacts = client_library_artifacts(manifest)?;
    let libraries = crate::pool::map(&artifacts, |(name, artifact)| {
        let (path, sha1) = artifact_fields(artifact)?;
        let relative = safe_relative(path).ok_or("Unsafe client library path")?;
        let library = lock.directory.join("libraries/client").join(&relative);
        if optional_and_absent(name, None, &library, sha1) {
            return Ok(None);
        }
        if !library.is_file() {
            return Err(format!(
                "Missing client library: {path}. Prepare again in the launcher or run horizon-prepare --prepare."
            ));
        }
        if digest(&library, "sha1")? != sha1 {
            return Err(format!("Client dependency checksum changed: {path}"));
        }
        Ok(Some(library))
    })?;
    Ok(libraries.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn jar(marker: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        archive
            .start_file("marker", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(marker).unwrap();
        archive.finish().unwrap().into_inner()
    }

    struct Imports {
        directory: PathBuf,
        source: PathBuf,
        target: PathBuf,
    }

    impl Imports {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let directory = std::env::temp_dir()
                .join(format!("horizon-import-reuse-{}-{n}", std::process::id()));
            let source = directory.join("old");
            let target = directory.join("new");
            fs::create_dir_all(&target).unwrap();
            let imported = source.join(".local/minecraft/9.9");
            let write = |path: &str, data: &[u8]| {
                let path = imported.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            };
            let client = jar(b"client");
            let game = jar(b"server game");
            write("jars/client.jar", &client);
            write("jars/server-game.jar", &game);
            write("libraries/server/server.jar", b"server library");
            write("libraries/client/client.jar", b"client library");
            write("reports/private.txt", b"not an imported artifact");
            let mut bundle =
                zip::ZipWriter::new(fs::File::create(imported.join("jars/server.jar")).unwrap());
            let entries = [
                (
                    "META-INF/versions.list",
                    format!("{}\t9.9\tgame.jar\n", crate::sha256_hex(&game)),
                ),
                (
                    "META-INF/libraries.list",
                    format!(
                        "{}\tserver:library:1\tserver.jar\n",
                        crate::sha256_hex(b"server library")
                    ),
                ),
            ];
            for (name, text) in entries {
                bundle
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                bundle.write_all(text.as_bytes()).unwrap();
            }
            for (name, bytes) in [
                ("META-INF/versions/game.jar", game.as_slice()),
                (
                    "META-INF/libraries/server.jar",
                    b"server library".as_slice(),
                ),
            ] {
                bundle
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                bundle.write_all(bytes).unwrap();
            }
            bundle.finish().unwrap();
            let client_sha1 = digest(&imported.join("jars/client.jar"), "sha1").unwrap();
            let server_sha1 = digest(&imported.join("jars/server.jar"), "sha1").unwrap();
            let library_sha1 =
                digest(&imported.join("libraries/client/client.jar"), "sha1").unwrap();
            let manifest = format!(
                "{{\"id\":\"9.9\",\"downloads\":{{\"client\":{{\"sha1\":\"{client_sha1}\"}},\"server\":{{\"sha1\":\"{server_sha1}\"}}}},\"libraries\":[{{\"name\":\"client:library:1\",\"downloads\":{{\"artifact\":{{\"path\":\"client.jar\",\"sha1\":\"{library_sha1}\"}}}}}}]}}"
            );
            write("manifest.json", manifest.as_bytes());
            let manifest_sha1 = digest(&imported.join("manifest.json"), "sha1").unwrap();
            let lock = format!(
                "{{\"minecraft\":{{\"version\":\"9.9\",\"java_major\":25,\"manifest_sha1\":\"{manifest_sha1}\",\"client_sha1\":\"{client_sha1}\",\"server_sha1\":\"{server_sha1}\"}}}}"
            );
            fs::write(target.join("research-lock.json"), lock).unwrap();
            Self {
                directory,
                source,
                target,
            }
        }

        fn imported(&self, root: &Path) -> PathBuf {
            root.join(".local/minecraft/9.9")
        }
    }

    impl Drop for Imports {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn imported_files_are_reused_without_the_official_install() {
        let fixture = Imports::new();
        fs::write(
            fixture.imported(&fixture.source).join("prepared.json"),
            b"stale source metadata",
        )
        .unwrap();
        assert!(reuse_imported(&fixture.target, &|_| {}).unwrap());
        let lock = Lock::read(&fixture.target).unwrap();
        let artifacts = verify(&lock).unwrap();
        assert_eq!(
            client_libraries(&lock, &artifacts.manifest).unwrap().len(),
            1
        );
        assert_eq!(artifacts.libraries.len(), 1);
        let prepared = read_json(&lock.directory.join("prepared.json")).unwrap();
        assert_eq!(prepared.get("version").and_then(Value::as_str), Some("9.9"));
        for side in ["client", "server"] {
            assert_eq!(
                prepared
                    .get("jars")
                    .unwrap()
                    .get(side)
                    .and_then(Value::as_str),
                Some(
                    relative_display(&artifacts.jars[side], &fixture.target)
                        .unwrap()
                        .as_str()
                )
            );
            let inventory = read_json(
                &lock
                    .directory
                    .join(format!("reports/{side}-inventory.json")),
            )
            .unwrap();
            assert_eq!(
                inventory.get("jar_sha256").and_then(Value::as_str),
                Some(digest(&artifacts.jars[side], "sha256").unwrap().as_str())
            );
        }
        assert!(!lock.directory.join("reports/private.txt").exists());
        for side in ["client", "server"] {
            let libraries = prepared
                .get("libraries")
                .unwrap()
                .get(side)
                .unwrap()
                .as_array()
                .unwrap();
            assert_eq!(libraries.len(), 1);
            assert_eq!(
                libraries[0].as_str(),
                Some(
                    relative_display(
                        &lock.directory.join(format!("libraries/{side}/{side}.jar")),
                        &fixture.target
                    )
                    .unwrap()
                    .as_str()
                )
            );
        }
        // The current root's valid imports suffice even after the older copy is corrupted.
        fs::write(
            fixture.imported(&fixture.source).join("jars/client.jar"),
            b"bad",
        )
        .unwrap();
        // Repair metadata omitted by earlier reuse implementations, without a sibling.
        fs::remove_file(lock.directory.join("prepared.json")).unwrap();
        fs::remove_file(lock.directory.join("reports/client-inventory.json")).unwrap();
        assert!(reuse_imported(&fixture.target, &|_| {}).unwrap());
        assert!(read_json(&lock.directory.join("prepared.json")).is_ok());
        assert!(read_json(&lock.directory.join("reports/client-inventory.json")).is_ok());
    }

    #[test]
    #[ignore = "daily"]
    fn a_republished_asset_manifest_keeps_the_verified_libraries() {
        let f = Imports::new();
        let store = f.directory.join("store");
        let source = store.join("versions/9.9/9.9.json");
        let index = store.join("assets/indexes/7.json");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        fs::write(&index, r#"{"objects":{}}"#).unwrap();
        let index_hash = digest(&index, "sha1").unwrap();
        let old = fs::read_to_string(f.imported(&f.source).join("manifest.json")).unwrap();
        let new = old.replace("client.jar", "replacement.jar").replacen(
            '{',
            &format!(r#"{{"javaVersion":{{"majorVersion":25}},"assetIndex":{{"id":"7","sha1":"{index_hash}"}},"#),
            1,
        );
        fs::write(&source, &new).unwrap();
        let hash = digest(&source, "sha1").unwrap();
        let pins = f.target.join("research-lock.json");
        let text = fs::read_to_string(&pins).unwrap();
        fs::write(
            &pins,
            text.replace(
                r#""manifest_sha1""#,
                &format!(r#""accepted_manifest_sha1":["{hash}"],"manifest_sha1""#),
            ),
        )
        .unwrap();
        let lock = Lock::read(&f.target).unwrap();
        let cached = lock.directory.join("manifest.json");
        let check = || {
            // The launcher reuses a complete import, copies assets, then verifies without importing.
            assert!(reuse_imported(&f.target, &|_| {}).unwrap());
            crate::sounds::Assets::load(&f.target, None, Some(&store), &Inputs::default(), &|_| {})
                .unwrap();
            let found = verify(&lock).unwrap();
            assert_eq!(
                client_libraries(&lock, &found.manifest).unwrap(),
                [lock.directory.join("libraries/client/client.jar")]
            );
        };
        check();
        // An older preparer stopped after publishing the new JSON. The sibling still has the old set.
        fs::write(&cached, &new).unwrap();
        check();
        fs::remove_dir_all(&f.source).unwrap();
        let install = || {
            import(
                &f.target,
                &lock,
                Some(&store),
                &Inputs::default(),
                None,
                &|_| {},
            )
        };
        assert!(install().unwrap_err().contains("replacement.jar"));
        assert_eq!(fs::read_to_string(&cached).unwrap(), old);
        // No sibling: the next preparation repairs the interrupted import from the install.
        fs::write(&cached, &new).unwrap();
        assert!(!reuse_imported(&f.target, &|_| {}).unwrap());
        fs::create_dir_all(store.join("libraries")).unwrap();
        fs::write(store.join("libraries/replacement.jar"), b"client library").unwrap();
        install().unwrap();
        fs::remove_dir_all(&store).unwrap();
        assert!(reuse_imported(&f.target, &|_| {}).unwrap());
        assert_eq!(fs::read_to_string(cached).unwrap(), new);
    }

    #[test]
    #[ignore = "daily"]
    fn a_missing_client_library_names_the_file_and_the_repair() {
        let f = Imports::new();
        let mut lock = Lock::read(&f.target).unwrap();
        lock.directory = f.imported(&f.source);
        let manifest = verify(&lock).unwrap().manifest;
        let library = lock.directory.join("libraries/client/client.jar");
        fs::remove_file(&library).unwrap();
        let error = client_libraries(&lock, &manifest).unwrap_err();
        assert!(
            error.contains("Missing client library: client.jar") && error.contains("--prepare"),
            "{error}"
        );
        fs::write(library, b"wrong bytes").unwrap();
        assert!(client_libraries(&lock, &manifest)
            .unwrap_err()
            .contains("checksum changed"));
    }

    #[test]
    #[ignore = "daily"]
    fn a_failed_sibling_copy_cannot_lend_prism_flags_to_an_old_manifest() {
        let f = Imports::new();
        assert!(reuse_imported(&f.target, &|_| {}).unwrap());
        let lock = Lock::read(&f.target).unwrap();
        let source = f.imported(&f.source);
        let old = fs::read_to_string(source.join("manifest.json"))
            .unwrap()
            .replacen('{', r#"{"javaVersion":{"majorVersion":25},"#, 1);
        fs::write(lock.directory.join("manifest.json"), &old).unwrap();
        assert!(verify(&lock).is_err());
        // The sibling is a valid Prism import. Block copying its new library.
        fs::write(
            source.join("manifest.json"),
            old.replace("client.jar", "other.jar"),
        )
        .unwrap();
        fs::write(
            source.join("prepared.json"),
            r#"{"manifest_source":"prism","server_source":"client"}"#,
        )
        .unwrap();
        fs::rename(
            source.join("libraries/client/client.jar"),
            source.join("libraries/client/other.jar"),
        )
        .unwrap();
        let blocked = lock.directory.join("libraries/client/other.jar");
        fs::create_dir(&blocked).unwrap();
        assert!(reuse_imported(&f.target, &|_| {}).is_err());
        assert!(verify(&lock).is_err());
        fs::remove_dir(blocked).unwrap();
        assert!(reuse_imported(&f.target, &|_| {}).unwrap());
        let copied = verify(&lock).unwrap();
        assert!(copied.manifest_from_prism && copied.server_from_client);
    }

    #[test]
    #[ignore = "daily"]
    fn reuse_rejects_corrupt_imports() {
        for file in [
            "manifest.json",
            "jars/client.jar",
            "jars/server.jar",
            "jars/server-game.jar",
            "libraries/client/client.jar",
            "libraries/server/server.jar",
        ] {
            let fixture = Imports::new();
            fs::write(fixture.imported(&fixture.source).join(file), b"bad").unwrap();
            assert!(!reuse_imported(&fixture.target, &|_| {}).unwrap(), "{file}");
            assert!(!fixture.imported(&fixture.target).exists());
        }
    }

    #[test]
    #[ignore = "daily"]
    fn reuse_checks_the_target_pins() {
        let fixture = Imports::new();
        let mut lock = Lock::read(&fixture.target).unwrap();
        let client = lock.pin("client_sha1").unwrap().to_string();
        let text = fs::read_to_string(fixture.target.join("research-lock.json")).unwrap();
        fs::write(
            fixture.target.join("research-lock.json"),
            text.replace(&client, "wrong-client-pin"),
        )
        .unwrap();
        assert!(!reuse_imported(&fixture.target, &|_| {}).unwrap());
        lock.directory = fixture.imported(&fixture.source);
        assert!(verify(&lock).is_ok());
    }

    #[test]
    #[ignore = "daily"]
    fn reuse_skips_a_bad_sibling_and_repairs_bad_current_imports() {
        let fixture = Imports::new();
        let bad = fixture.directory.join("a-bad");
        fs::rename(&fixture.source, &bad).unwrap();
        let valid = Imports::new();
        fs::rename(&valid.source, &fixture.source).unwrap();
        fs::write(fixture.imported(&bad).join("jars/client.jar"), b"bad").unwrap();
        let target = fixture.imported(&fixture.target);
        fs::create_dir_all(target.join("jars")).unwrap();
        fs::write(target.join("jars/client.jar"), b"bad").unwrap();
        assert!(reuse_imported(&fixture.target, &|_| {}).unwrap());
        assert_eq!(
            fs::read(target.join("jars/client.jar")).unwrap(),
            fs::read(fixture.imported(&fixture.source).join("jars/client.jar")).unwrap()
        );
    }

    /// A native jar is found where the official launcher keeps it, else under the name Prism
    /// Launcher's metadata gives it (#849); a plain library only at the version JSON's path.
    #[test]
    fn libraries_are_found_where_prism_launcher_keeps_them() {
        let fixture = Imports::new();
        let minecraft = &fixture.directory;
        let official = Path::new("com/mojang/jtracy/1.14.38/jtracy-1.14.38-natives-windows.jar");
        let name = "com.mojang:jtracy:1.14.38:natives-windows";
        let prism = minecraft.join(
            "libraries/com/mojang/jtracy-natives-windows/1.14.38/jtracy-natives-windows-1.14.38.jar",
        );
        assert_eq!(
            launcher_library(minecraft, name, official),
            minecraft.join("libraries").join(official)
        );
        fs::create_dir_all(prism.parent().unwrap()).unwrap();
        fs::write(&prism, b"natives").unwrap();
        assert_eq!(launcher_library(minecraft, name, official), prism);
        let mojang = minecraft.join("libraries").join(official);
        fs::create_dir_all(mojang.parent().unwrap()).unwrap();
        fs::write(&mojang, b"natives").unwrap();
        assert_eq!(launcher_library(minecraft, name, official), mojang);
        let plain = Path::new("com/mojang/jtracy/1.14.38/jtracy-1.14.38.jar");
        assert_eq!(
            launcher_library(minecraft, "com.mojang:jtracy:1.14.38", plain),
            minecraft.join("libraries").join(plain)
        );
        for unsafe_name in ["a:..:1:x", "a:b\\c:1:x"] {
            let path = launcher_library(minecraft, unsafe_name, plain);
            assert_eq!(
                path,
                minecraft.join("libraries").join(plain),
                "{unsafe_name}"
            );
        }
    }

    /// A launcher that rewrites Mojang's version file in the official layout (HMCL, PCL: the same
    /// id and jars, its own fields, #1772) is refused with what to do, and Mojang's own copy saved
    /// as the imported one is then used.
    #[test]
    #[ignore = "daily"]
    fn a_rewritten_version_file_falls_back_to_mojangs() {
        let root = std::env::temp_dir().join(format!("horizon-rewritten-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mojang = r#"{"id":"9.9","javaVersion":{"majorVersion":25},"downloads":{"client":{"sha1":"c"},"server":{"sha1":"s"}}}"#;
        let rewritten = r#"{"id":"9.9","javaVersion":{"majorVersion":25},"downloads":{"client":{"sha1":"c"},"server":{"sha1":"s"}},"patches":[],"root":true}"#;
        let minecraft = root.join("minecraft");
        fs::create_dir_all(minecraft.join("versions/9.9")).unwrap();
        fs::write(minecraft.join("versions/9.9/9.9.json"), rewritten).unwrap();
        fs::write(root.join("mojang.json"), mojang).unwrap();
        let pinned = digest(&root.join("mojang.json"), "sha1").unwrap();
        fs::write(
            root.join("research-lock.json"),
            format!(
                r#"{{"minecraft":{{"version":"9.9","java_major":25,"manifest_sha1":"{pinned}","client_sha1":"c","server_sha1":"s"}}}}"#
            ),
        )
        .unwrap();
        let lock = Lock::read(&root).unwrap();
        let destination = lock.directory.join("manifest.json");

        let error = import_manifest(&lock, &game_files(Some(&minecraft), "9.9")).unwrap_err();
        assert!(error.contains("may have rewritten it"), "{error}");
        assert!(
            error.contains(&format!("packages/{pinned}/9.9.json")),
            "{error}"
        );
        assert!(
            error.contains(&destination.display().to_string()),
            "{error}"
        );
        assert!(!destination.exists());

        fs::create_dir_all(&lock.directory).unwrap();
        fs::copy(root.join("mojang.json"), &destination).unwrap();
        let manifest = import_manifest(&lock, &game_files(Some(&minecraft), "9.9")).unwrap();
        assert!(manifest.get("patches").is_none());
        assert_eq!(digest(&destination, "sha1").unwrap(), pinned);
        fs::remove_dir_all(&root).unwrap();
    }

    /// Prism Launcher keeps its Minecraft component as `meta/net.minecraft/<version>.json`, not
    /// in a folder of that version. Both are read; the folder's file wins when both exist.
    #[test]
    #[ignore = "daily"]
    fn the_prism_version_file_is_found_flat_or_in_its_folder() {
        let root = std::env::temp_dir().join(format!("horizon-prism-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |path: &str, data: &[u8]| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let version_file =
            br#"{"mainJar":{"name":"com.mojang:minecraft:9.9:client"},"uid":"net.minecraft"}"#;
        put(
            "libraries/com/mojang/minecraft/9.9/minecraft-9.9-client.jar",
            b"client",
        );
        put("assets/indexes/1.json", b"{}");
        let flat = root.join("meta/net.minecraft/9.9.json");
        let nested = root.join("meta/net.minecraft/9.9/9.9.json");

        put("meta/net.minecraft/9.9.json", version_file);
        assert_eq!(prism_game_files(&root, "9.9").unwrap().manifest, flat);
        assert_eq!(game_files(Some(&root), "9.9").manifest, flat);

        put("meta/net.minecraft/9.9/9.9.json", version_file);
        assert_eq!(prism_game_files(&root, "9.9").unwrap().manifest, nested);

        fs::remove_file(&flat).unwrap();
        assert_eq!(prism_game_files(&root, "9.9").unwrap().manifest, nested);
        fs::remove_dir_all(&root).unwrap();
    }

    /// scanfee's Prism Launcher 26.3 install on a Mac (#1487): Prism keeps natives under its own
    /// names and never downloads Netty's native transport, which the game runs without. Preparing
    /// still checks every other library, and the transport whenever the launcher has it.
    #[test]
    #[ignore = "daily"]
    fn a_prism_install_without_netty_natives_prepares() {
        let fixture = Imports::new();
        let old = fixture.imported(&fixture.source);
        let prism = fixture.directory.join("PrismLauncher");
        let put = |path: &str, data: &[u8]| {
            let path = prism.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        put(
            "versions/9.9/9.9.jar",
            &fs::read(old.join("jars/client.jar")).unwrap(),
        );
        put("libraries/org/lib/lib/1/lib-1.jar", b"lib");
        put(
            "libraries/com/mojang/jtracy-natives-test/1/jtracy-natives-test-1.jar",
            b"jtracy natives",
        );
        let sha1 = |data: &[u8]| {
            let file = fixture.directory.join("sha1");
            fs::write(&file, data).unwrap();
            digest(&file, "sha1").unwrap()
        };
        let library = |name: &str, path: &str, sha1: &str, rules: &str| {
            format!(
                r#"{{"name":"{name}","downloads":{{"artifact":{{"path":"{path}","sha1":"{sha1}"}}}}{rules}}}"#
            )
        };
        let netty = |arch: &str| {
            library(
                &format!("io.netty:netty-transport-native-kqueue:1:osx-{arch}"),
                &format!(
                    "io/netty/netty-transport-native-kqueue/1/netty-transport-native-kqueue-1-osx-{arch}.jar"
                ),
                &sha1(b"kqueue"),
                &format!(
                    r#","rules":[{{"action":"allow","os":{{"name":"{}"}}}}]"#,
                    rule_system()
                ),
            )
        };
        let client_sha1 = digest(&old.join("jars/client.jar"), "sha1").unwrap();
        let server_sha1 = digest(&old.join("jars/server.jar"), "sha1").unwrap();
        let libraries = [
            library(
                "org.lib:lib:1",
                "org/lib/lib/1/lib-1.jar",
                &sha1(b"lib"),
                "",
            ),
            library(
                "com.mojang:jtracy:1:natives-test",
                "com/mojang/jtracy/1/jtracy-1-natives-test.jar",
                &sha1(b"jtracy natives"),
                "",
            ),
            netty("aarch_64"),
            netty("x86_64"),
        ];
        put(
            "versions/9.9/9.9.json",
            format!(
                r#"{{"id":"9.9","javaVersion":{{"majorVersion":25}},"downloads":{{"client":{{"sha1":"{client_sha1}"}},"server":{{"sha1":"{server_sha1}"}}}},"libraries":[{}]}}"#,
                libraries.join(",")
            )
            .as_bytes(),
        );
        let manifest_sha1 = digest(&prism.join("versions/9.9/9.9.json"), "sha1").unwrap();
        fs::write(
            fixture.target.join("research-lock.json"),
            format!(
                r#"{{"minecraft":{{"version":"9.9","java_major":25,"manifest_sha1":"{manifest_sha1}","client_sha1":"{client_sha1}","server_sha1":"{server_sha1}"}}}}"#
            ),
        )
        .unwrap();
        let lock = Lock::read(&fixture.target).unwrap();
        let server = old.join("jars/server.jar");
        let prepare = || {
            import(
                &fixture.target,
                &lock,
                Some(&prism),
                &Inputs::default(),
                Some(&server),
                &|_| {},
            )
        };
        let imported = || {
            let manifest = verify(&lock).unwrap().manifest;
            client_libraries(&lock, &manifest).unwrap().len()
        };

        prepare().unwrap();
        assert_eq!(imported(), 2);
        let prepared = read_json(&lock.directory.join("prepared.json")).unwrap();
        let listed = prepared.get("libraries").and_then(|l| l.get("client"));
        assert_eq!(
            listed.and_then(Value::as_array).map(<[Value]>::len),
            Some(2)
        );
        assert!(reuse_imported(&fixture.target, &|_| {}).unwrap());

        // The launcher's copy is used, and checked, when it has one.
        let manifest = read_json(&prism.join("versions/9.9/9.9.json")).unwrap();
        let (_, transport) = client_library_artifacts(&manifest)
            .unwrap()
            .into_iter()
            .find(|(name, _)| runs_without(name))
            .unwrap();
        let path = transport.get("path").and_then(Value::as_str).unwrap();
        put(&format!("libraries/{path}"), b"not kqueue");
        assert!(prepare().unwrap_err().contains("is not the pinned file"));
        put(&format!("libraries/{path}"), b"kqueue");
        prepare().unwrap();
        assert_eq!(imported(), 3);
        // Other libraries stay required.
        fs::remove_dir_all(lock.directory.join("libraries/client/org")).unwrap();
        fs::remove_file(prism.join("libraries/org/lib/lib/1/lib-1.jar")).unwrap();
        assert!(prepare().unwrap_err().starts_with("Missing "));
    }

    /// A Prism Launcher 26.3 install has no server jar and rewrites the version JSON. Its
    /// `minecraft` folder, Maven libraries, assets and the LWJGL component are read as they are;
    /// the client jar stands in for the server side, so nothing is downloaded.
    #[test]
    #[ignore = "daily"]
    fn a_prism_install_prepares_without_a_server_jar() {
        let fixture = Imports::new();
        let old = fixture.imported(&fixture.source);
        let prism = fixture.directory.join("PrismLauncher");
        let put = |path: &str, data: &[u8]| {
            let path = prism.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let sha1 = |data: &[u8]| {
            let file = fixture.directory.join("sha1");
            fs::write(&file, data).unwrap();
            digest(&file, "sha1").unwrap()
        };
        let client = fs::read(old.join("jars/client.jar")).unwrap();
        put(
            "libraries/com/mojang/minecraft/9.9/minecraft-9.9-client.jar",
            &client,
        );
        put(
            "libraries/client/library/1/library-1.jar",
            b"client library",
        );
        put(
            "libraries/org/lwjgl/lwjgl-test/1.0/lwjgl-test-1.0.jar",
            b"lwjgl library",
        );
        put("assets/indexes/1.json", b"{}");
        let client_sha1 = digest(&old.join("jars/client.jar"), "sha1").unwrap();
        let server_sha1 = digest(&old.join("jars/server.jar"), "sha1").unwrap();
        let library = |name: &str, data: &[u8], url: &str| {
            format!(
                r#"{{"name":"{name}","downloads":{{"artifact":{{"sha1":"{}","size":{},"url":"{url}"}}}}}}"#,
                sha1(data),
                data.len()
            )
        };
        put(
            "instances/9.9/mmc-pack.json",
            br#"{"components":[{"uid":"net.minecraft","version":"9.9"},{"uid":"org.lwjgl3","version":"1.0"}]}"#,
        );
        put(
            "meta/org.lwjgl3/1.0.json",
            format!(
                r#"{{"libraries":[{}]}}"#,
                library(
                    "org.lwjgl:lwjgl-test:1.0",
                    b"lwjgl library",
                    "https://libraries.minecraft.net/org/lwjgl/lwjgl-test/1.0/lwjgl-test-1.0.jar"
                )
            )
            .as_bytes(),
        );
        put(
            "instances/9.9/minecraft/versions/9.9/9.9.json",
            format!(
                r#"{{"mainJar":{{"name":"com.mojang:minecraft:9.9:client","downloads":{{"artifact":{{"sha1":"{client_sha1}","size":{},"url":"https://example.invalid/client.jar"}}}}}},"assetIndex":{{"id":"1","sha1":"{}"}},"libraries":[{}]}}"#,
                client.len(),
                sha1(b"{}"),
                library(
                    "client:library:1",
                    b"client library",
                    "https://libraries.minecraft.net/client/library/1/library-1.jar"
                )
            )
            .as_bytes(),
        );
        let lock = Lock::read(&fixture.target).unwrap();
        let inputs = Inputs {
            prism_dir: Some(prism.clone()),
            ..Default::default()
        };

        let found = game_files(None, "9.9").with(&inputs, "9.9");
        assert_eq!(found.prism.as_ref().map(|p| &p.root), Some(&prism));
        assert_eq!(
            found.manifest,
            prism.join("instances/9.9/minecraft/versions/9.9/9.9.json")
        );
        assert_eq!(
            found.client,
            prism.join("libraries/com/mojang/minecraft/9.9/minecraft-9.9-client.jar")
        );

        import(&fixture.target, &lock, None, &inputs, None, &|_| {}).unwrap();
        let found = verify(&lock).unwrap();
        assert!(found.manifest_from_prism);
        assert!(found.server_from_client);
        assert_eq!(found.jars["server"], found.jars["client"]);
        assert_eq!(client_libraries(&lock, &found.manifest).unwrap().len(), 2);

        let manifest = read_json(&lock.directory.join("manifest.json")).unwrap();
        fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
            value.get(key).and_then(Value::as_str)
        }
        assert_eq!(text(&manifest, "id"), Some("9.9"));
        assert_eq!(
            manifest
                .get("downloads")
                .and_then(|d| d.get("client"))
                .and_then(|d| d.get("sha1"))
                .and_then(Value::as_str),
            Some(client_sha1.as_str())
        );
        assert_eq!(
            manifest
                .get("downloads")
                .and_then(|d| d.get("server"))
                .and_then(|d| d.get("sha1"))
                .and_then(Value::as_str),
            Some(server_sha1.as_str())
        );
        assert_eq!(
            manifest
                .get("javaVersion")
                .and_then(|j| j.get("majorVersion"))
                .and_then(Value::as_i64),
            Some(25)
        );
        let lwjgl = manifest
            .get("libraries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .find(|library| text(library, "name") == Some("org.lwjgl:lwjgl-test:1.0"))
            .unwrap();
        assert_eq!(
            lwjgl
                .get("downloads")
                .and_then(|d| d.get("artifact"))
                .and_then(|a| a.get("path"))
                .and_then(Value::as_str),
            Some("org/lwjgl/lwjgl-test/1.0/lwjgl-test-1.0.jar")
        );
        let prepared = read_json(&lock.directory.join("prepared.json")).unwrap();
        assert_eq!(text(&prepared, "manifest_source"), Some("prism"));
        assert_eq!(text(&prepared, "server_source"), Some("client"));
    }

    /// ATLauncher keeps Mojang's version JSON in `configs/json/minecraft` and the client jar as
    /// a library; its folder, or one of its instances, prepares like the official launcher's,
    /// with the same pins.
    #[test]
    #[ignore = "daily"]
    fn an_atlauncher_install_prepares() {
        let fixture = Imports::new();
        let old = fixture.imported(&fixture.source);
        let atlauncher = fixture.directory.join("ATLauncher");
        let put = |path: &str, data: &[u8]| {
            let path = atlauncher.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let client = fs::read(old.join("jars/client.jar")).unwrap();
        put("libraries/net/minecraft/client/9.9/client-9.9.jar", &client);
        put("libraries/client.jar", b"client library");
        put("instances/Minecraft99/instance.json", b"{}");
        // A version JSON left without its jar does not hide the launcher's complete copy.
        put("instances/Minecraft99/versions/9.9/9.9.json", b"{}");
        let manifest = fs::read_to_string(old.join("manifest.json")).unwrap();
        let manifest = manifest.replacen('{', r#"{"javaVersion":{"majorVersion":25},"#, 1);
        put("configs/json/minecraft/9.9.json", manifest.as_bytes());
        let pinned = digest(&atlauncher.join("configs/json/minecraft/9.9.json"), "sha1").unwrap();
        let lock_path = fixture.target.join("research-lock.json");
        let text = fs::read_to_string(&lock_path).unwrap();
        let old_sha1 = digest(&old.join("manifest.json"), "sha1").unwrap();
        fs::write(&lock_path, text.replace(&old_sha1, &pinned)).unwrap();
        let lock = Lock::read(&fixture.target).unwrap();
        let server = old.join("jars/server.jar");
        let prepare = |dir: &Path| {
            let _ = fs::remove_dir_all(&lock.directory);
            import(
                &fixture.target,
                &lock,
                Some(dir),
                &Inputs::default(),
                Some(&server),
                &|_| {},
            )
        };

        for chosen in [atlauncher.clone(), atlauncher.join("instances/Minecraft99")] {
            prepare(&chosen).unwrap();
            let artifacts = verify(&lock).unwrap();
            assert_eq!(fs::read(&artifacts.jars["client"]).unwrap(), client);
            assert_eq!(
                client_libraries(&lock, &artifacts.manifest).unwrap().len(),
                1
            );
        }
        let files = game_files(Some(&atlauncher), "9.9");
        assert_eq!(files.runtimes, atlauncher.join("runtimes/minecraft"));

        // The pins gate it as they gate the official layout.
        put(
            "libraries/net/minecraft/client/9.9/client-9.9.jar",
            b"other",
        );
        assert!(prepare(&atlauncher)
            .unwrap_err()
            .contains("is not the pinned file"));
        put("libraries/net/minecraft/client/9.9/client-9.9.jar", &client);
        put(
            "configs/json/minecraft/9.9.json",
            manifest.replace(',', ", ").as_bytes(),
        );
        assert!(prepare(&atlauncher)
            .unwrap_err()
            .contains("may have rewritten it"));
    }

    /// A launcher with a layout of its own names each file (`--version-json`, `--client-jar`,
    /// `--libraries-dir`): they prepare with the same pins, from no Minecraft folder at all.
    #[test]
    #[ignore = "daily"]
    fn named_inputs_prepare_without_a_minecraft_folder() {
        let fixture = Imports::new();
        let old = fixture.imported(&fixture.source);
        let own = fixture.directory.join("OwnLauncher");
        let put = |path: &str, data: &[u8]| {
            let path = own.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let client = fs::read(old.join("jars/client.jar")).unwrap();
        put("instance/minecraft.jar", &client);
        put("shared/libs/client.jar", b"client library");
        let manifest = fs::read_to_string(old.join("manifest.json")).unwrap();
        let manifest = manifest.replacen('{', r#"{"javaVersion":{"majorVersion":25},"#, 1);
        put("meta/9.9.json", manifest.as_bytes());
        let pinned = digest(&own.join("meta/9.9.json"), "sha1").unwrap();
        let lock_path = fixture.target.join("research-lock.json");
        let text = fs::read_to_string(&lock_path).unwrap();
        let old_sha1 = digest(&old.join("manifest.json"), "sha1").unwrap();
        fs::write(&lock_path, text.replace(&old_sha1, &pinned)).unwrap();
        let inputs = Inputs {
            version_json: Some(own.join("meta/9.9.json")),
            client_jar: Some(own.join("instance/minecraft.jar")),
            libraries_dir: Some(own.join("shared/libs")),
            ..Default::default()
        };
        let lock = Lock::read(&fixture.target).unwrap();
        let server = old.join("jars/server.jar");
        let empty = fixture.directory.join("no-minecraft");
        fs::create_dir_all(&empty).unwrap();
        let prepare = |inputs: &Inputs| {
            let _ = fs::remove_dir_all(&lock.directory);
            import(
                &fixture.target,
                &lock,
                Some(&empty),
                inputs,
                Some(&server),
                &|_| {},
            )
        };

        prepare(&inputs).unwrap();
        let artifacts = verify(&lock).unwrap();
        assert_eq!(fs::read(&artifacts.jars["client"]).unwrap(), client);
        assert_eq!(
            client_libraries(&lock, &artifacts.manifest).unwrap().len(),
            1
        );
        // Without them the empty folder has nothing; a wrong jar fails its pin.
        assert!(prepare(&Inputs::default())
            .unwrap_err()
            .starts_with("Missing "));
        put("instance/minecraft.jar", b"other");
        assert!(prepare(&inputs)
            .unwrap_err()
            .contains("is not the pinned file"));
    }

    /// With no launcher's files in the chosen folder, the error names where Horizon looked and
    /// the launchers it reads.
    #[test]
    #[ignore = "daily"]
    fn the_error_names_the_folders_looked_in() {
        let fixture = Imports::new();
        let empty = fixture.directory.join("instances/empty");
        fs::create_dir_all(&empty).unwrap();
        let lock = Lock::read(&fixture.target).unwrap();
        let error = import(
            &fixture.target,
            &lock,
            Some(&empty),
            &Inputs::default(),
            None,
            &|_| {},
        )
        .unwrap_err();
        assert!(error.starts_with(&format!(
            "Missing {}",
            empty.join("versions/9.9/9.9.json").display()
        )));
        assert!(error.contains("Horizon looked for 9.9 in:"), "{error}");
        assert!(error.contains(&format!("\n  {} (the folder chosen)", empty.display())));
        assert!(error.contains(&format!(
            "\n  {} (the launcher above it)",
            fixture.directory.display()
        )));
        assert!(error.contains("ATLauncher"));
    }

    /// Prepare stops when a launcher folder lacks a library: the hint names the launcher's
    /// download, which fetches every file the version lists (#21403).
    #[test]
    fn the_missing_file_hint_names_the_download() {
        let [files, _] = layouts(Path::new("minecraft"), "9.9");
        let text = files.hint("9.9");
        assert!(text.contains("Download and prepare"), "{text}");
        assert!(
            text.contains("horizon-launcher prepare --download"),
            "{text}"
        );
    }

    /// The import and the launcher's download plan take the same library (#21403): a corrupt jar
    /// at the version JSON's path doesn't hide Prism's checksum-valid copy at its name's path, and
    /// a corrupt cached Netty native transport the launcher's folder lacks is left out, as a
    /// missing one is.
    #[test]
    #[ignore = "daily"]
    fn the_import_and_the_download_plan_take_the_same_library() {
        let dir = std::env::temp_dir().join(format!("horizon-library-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let write = |path: &Path, data: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let sha1 = |data: &[u8]| {
            let file = dir.join("sha1");
            write(&file, data);
            digest(&file, "sha1").unwrap()
        };
        let libraries = dir.join("libraries");
        let directory = dir.join("version");
        let official = "com/mojang/jtracy/1.14.38/jtracy-1.14.38-natives-linux.jar";
        let netty = "io/netty/netty-transport-native-epoll/4.2.16.Final/netty-transport-native-epoll-4.2.16.Final-linux.jar";
        let manifest = format!(
            r#"{{"libraries": [
            {{"name": "com.mojang:jtracy:1.14.38:natives-linux", "downloads": {{"artifact": {{
                "path": "{official}", "sha1": "{}", "url": "https://libraries.minecraft.net/{official}"}}}}}},
            {{"name": "io.netty:netty-transport-native-epoll:4.2.16.Final:linux", "downloads": {{"artifact": {{
                "path": "{netty}", "sha1": "{}", "url": "https://libraries.minecraft.net/{netty}"}}}}}}]}}"#,
            sha1(b"jtracy natives"),
            sha1(b"epoll")
        );
        write(&dir.join("manifest.json"), manifest.as_bytes());
        write(&libraries.join(official), b"corrupt");
        write(
            &libraries
                .join("com/mojang/jtracy-natives-linux/1.14.38/jtracy-natives-linux-1.14.38.jar"),
            b"jtracy natives",
        );
        write(&directory.join("libraries/client").join(netty), b"corrupt");
        assert_eq!(
            libraries_to_download(&libraries, manifest.as_bytes(), &directory),
            Vec::new()
        );
        let imported = import_client_libraries(
            &libraries,
            &pyjson::loads(&manifest).unwrap(),
            &directory,
            "",
            &|_| {},
        )
        .unwrap();
        assert_eq!(
            imported,
            [directory.join("libraries/client").join(official)]
        );
        assert_eq!(fs::read(&imported[0]).unwrap(), b"jtracy natives");
        // Prepare's next step checks the import again: the corrupt Netty copy stays off the
        // exporters' classpath rather than stopping it.
        let lock = Lock {
            json: Value::Object(Vec::new()),
            version: "9.9".into(),
            java_major: 25,
            directory: directory.clone(),
        };
        let classpath = client_libraries(&lock, &pyjson::loads(&manifest).unwrap()).unwrap();
        assert_eq!(classpath, imported);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder with the version JSON and jar but a library missing loses to a later folder that
    /// has them all, and is still picked, for the error to name the library, when none has (#13872).
    #[test]
    #[ignore = "daily"]
    fn a_folder_missing_a_library_loses_to_a_complete_one() {
        let fixture = Imports::new();
        let old = fixture.imported(&fixture.source);
        let manifest = fs::read(old.join("manifest.json")).unwrap();
        let client = fs::read(old.join("jars/client.jar")).unwrap();
        let install = |folder: &Path, library: bool| {
            let versions = folder.join("versions/9.9");
            fs::create_dir_all(&versions).unwrap();
            fs::write(versions.join("9.9.json"), &manifest).unwrap();
            fs::write(versions.join("9.9.jar"), &client).unwrap();
            if library {
                fs::create_dir_all(folder.join("libraries")).unwrap();
                fs::write(folder.join("libraries/client.jar"), b"client library").unwrap();
            }
        };
        let launcher = fixture.directory.join("launcher");
        let instance = launcher.join("instances/broken");
        install(&instance, false);
        install(&launcher, false);
        assert_eq!(game_files(Some(&instance), "9.9").folder, instance);

        install(&launcher, true);
        assert_eq!(game_files(Some(&instance), "9.9").folder, launcher);
    }

    #[test]
    fn every_launcher_horizon_reads_is_looked_in() {
        let launchers: Vec<_> = launcher_folders()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        for name in ["the official launcher", "ATLauncher", "the CurseForge app"] {
            assert!(launchers.contains(&name), "{name}");
        }
    }

    #[test]
    fn runs_without_only_netty_native_transports() {
        assert!(runs_without(
            "io.netty:netty-transport-native-kqueue:4.2.16.Final:osx-aarch_64"
        ));
        assert!(runs_without(
            "io.netty:netty-transport-native-epoll:4.2.16.Final:linux-x86_64"
        ));
        for required in [
            "io.netty:netty-transport-native-unix-common:4.2.16.Final",
            "io.netty:netty-transport-classes-kqueue:4.2.16.Final",
            "org.lwjgl:lwjgl:3.3.3:natives-macos-arm64",
            "com.mojang:jtracy:1.14.38:natives-windows",
        ] {
            assert!(!runs_without(required), "{required}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn natives_follow_the_architecture() {
        let names = ["a:b:1:natives-macos", "a:b:1:natives-macos-arm64"];
        let lib = |name: &str| pyjson::loads(&format!("{{\"name\":\"{name}\"}}")).unwrap();
        let arm = rule_architectures().contains(&"arm64");
        assert_eq!(
            native_library_matches(&lib("a:b:1:natives-macos-arm64"), &names),
            arm
        );
        assert_eq!(
            native_library_matches(&lib("x:y:1:linux-x86_64"), &names),
            !arm
        );
        assert_eq!(
            native_library_matches(&lib("x:y:1:linux-aarch_64"), &names),
            arm
        );
        assert_eq!(
            native_library_matches(&lib("a:b:1:natives-macos"), &names),
            !arm
        );
        assert!(native_library_matches(&lib("a:b:1"), &names));

        let prism = ["a:b-natives-macos:1", "a:b-natives-macos-arm64:1"];
        assert_eq!(
            native_library_matches(&lib("a:b-natives-macos-arm64:1"), &prism),
            arm
        );
        assert_eq!(
            native_library_matches(&lib("a:b-natives-macos:1"), &prism),
            !arm
        );
        let rule = |os: &str| {
            pyjson::loads(&format!(
                "{{\"name\":\"a:b:1\",\"rules\":[{{\"action\":\"allow\",\"os\":{{\"name\":\"{os}\"}}}}]}}"
            ))
            .unwrap()
        };
        let system = rule_system();
        assert!(library_allowed(&rule(system)).unwrap());
        assert_eq!(
            library_allowed(&rule(&format!("{system}-arm64"))).unwrap(),
            arm
        );
    }

    #[test]
    fn unsafe_paths_are_refused() {
        assert!(safe_relative("a/../b").is_none());
        assert!(safe_relative("/a").is_none());
        assert!(safe_relative("a\\b").is_none());
        // A drive or stream part anywhere, and a path naming nothing.
        assert!(safe_relative("a/C:b.jar").is_none());
        assert!(safe_relative("a/b:/c.jar").is_none());
        assert!(safe_relative("").is_none());
        assert!(safe_relative("./").is_none());
        assert_eq!(
            safe_relative("a/b.jar").unwrap(),
            Path::new("a").join("b.jar")
        );
    }

    #[test]
    fn explicit_prism_dir_does_not_silently_fall_back_when_incomplete() {
        let base =
            std::env::temp_dir().join(format!("horizon-prepare-prism-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let prism = base.join("missing-prism");
        fs::create_dir_all(&prism).unwrap();

        let default_files = GameFiles {
            folder: base.join("official"),
            manifest: base.join("official/versions/26.3/26.3.json"),
            client: base.join("official/versions/26.3/26.3.jar"),
            libraries: base.join("official/libraries"),
            assets: base.join("official/assets"),
            runtimes: base.join("official/runtimes"),
            prism: None,
            searched: vec![("the official launcher", base.join("official"))],
        };
        let inputs = Inputs {
            prism_dir: Some(prism.clone()),
            ..Inputs::default()
        };
        let resolved = default_files.with(&inputs, "26.3");
        assert_eq!(resolved.libraries, prism.join("libraries"));
        assert_eq!(resolved.assets, prism.join("assets"));
        assert_eq!(
            resolved.manifest,
            prism.join("meta/net.minecraft/26.3.json")
        );
        assert_eq!(
            resolved.searched,
            vec![("Prism Launcher / MultiMC (--prism-dir)", prism)]
        );
        let _ = fs::remove_dir_all(&base);
    }
}
