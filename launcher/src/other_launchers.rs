//! Instances other launchers keep, found without changing anything there, and copied into new
//! Minecraft: Java Edition instances. Built from the formats' public descriptions only:
//!
//! - Prism Launcher and MultiMC (the same instance format: an instance folder copied from one
//!   works in the other): `instances/<id>/` holds `instance.cfg` (INI, its `name`),
//!   `mmc-pack.json` (`components`, each a `uid` and a `version`: `net.minecraft` is the game,
//!   the others its loader) and the game folder, `minecraft/` or `.minecraft/`.
//!   <https://prismlauncher.org/wiki/getting-started/migrating-multimc/>,
//!   <https://prismlauncher.org/wiki/getting-started/data-location/>,
//!   <https://prismlauncher.org/wiki/overview/troubleshooting/>
//! - The official launcher: `launcher_profiles.json`'s `profiles`, each a `name`, a `type`
//!   (`custom`, `latest-release`, `latest-snapshot`), the version it plays (`lastVersionId`, an
//!   id of `versions/<id>/<id>.json`) and its game folder (`gameDir`, else the launcher's own).
//!   <https://minecraft.wiki/w/Launcher_profiles.json>
//! - The CurseForge app: its modding folder (`~/curseforge/minecraft` on Windows,
//!   `~/Documents/curseforge/minecraft` on macOS and Linux) keeps each modpack in
//!   `Instances/<name>/`, the game folder itself beside the app's `minecraftinstance.json` and
//!   `.curseclient`.
//!   <https://support.curseforge.com/support/solutions/articles/9000218572-minecraft-getting-started>,
//!   <https://support.curseforge.com/support/solutions/articles/9000238895-how-to-move-your-minecraft-modding-folder>,
//!   <https://help.akliz.net/docs/make-a-curseforge-launcher-modpack-and-server-pack>
//! - The Modrinth App: its folder (`ModrinthApp`, `com.modrinth.theseus` before 0.8.0) keeps each
//!   instance's game folder in `profiles/<name>/`.
//!   <https://support.modrinth.com/en/articles/8797641-modrinth-app-storage-folder-location>,
//!   <https://github.com/modrinth/code/issues/5825>
//! - ATLauncher: no public page describes the files of an instance, so this follows what real
//!   instances show. Four `instance.json` files that players committed to public repositories
//!   (`Benbentwo-Games/CLIENT-CustomModPack`, `Zencal/cobbleverse-neoforge-zen`,
//!   `Shadowdragon019/The-Break-Engineer-Modpack`, `Phremic/Gobbomon-Forge`) sit at the root of
//!   an instance folder, beside its `config/`, `saves/` and other game files, so that folder is
//!   the game folder. They agree on `id` (the Minecraft version), `launcher.name` and
//!   `launcher.loaderVersion` (a `type` of `Forge` or `NeoForge` and a `version`). Fabric and
//!   Quilt never appear in them: those two names come from the loader types the ATLauncher wiki
//!   lists for packs (<https://wiki.atlauncher.com/pack-admin/xml/loaders/>), and an instance
//!   whose type is none of the four copies without a loader. A user's guide shows the instances
//!   in a folder named `instances` (<https://github.com/Griefed/ServerPackCreator>, README).
//!   Every other field is ignored.
//!
//! Neither the CurseForge app nor the Modrinth App describes where it records an instance's
//! Minecraft version, so the player names it when copying one.
use crate::instances::{self, Instance};
use crate::loaders;
use crate::sources::{self, Folders, Os};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const OFFICIAL: &str = "the official launcher";

/// A mod loader and its version, as the other launcher names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loader {
    /// `fabric`, `quilt`, `neoforge` or `forge`.
    pub name: &'static str,
    pub version: String,
}

/// An instance found in another launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub launcher: &'static str,
    pub name: String,
    /// The Minecraft version: an id (`1.21.1`), `latest` or `latest-snapshot`; none when the
    /// launcher keeps it where Horizon doesn't read.
    pub minecraft: Option<String>,
    pub loader: Option<Loader>,
    /// Its game folder: saves, mods, packs, options.
    pub game: PathBuf,
    /// The game folder is the launcher's own (the official launcher's default): only what an
    /// instance holds is copied, not the launcher's versions, libraries and assets.
    pub shared: bool,
}

/// What a game folder shared with a launcher gives a new instance.
const SHARED: [&str; 9] = [
    "saves",
    "mods",
    "config",
    "resourcepacks",
    "shaderpacks",
    "screenshots",
    "options.txt",
    "servers.dat",
    "optionsshaders.txt",
];
/// What is never copied from an instance's own game folder: logs and the CurseForge app's own
/// files.
const SKIPPED: [&str; 7] = [
    "logs",
    "crash-reports",
    "minecraftinstance.json",
    ".curseclient",
    // Far terrain's copies of what servers sent.
    "server-terrain",
    // The browser's list of what it installed (and may delete): only this launcher writes it.
    "mod-browser.json",
    "mod-browser",
];
const CURSEFORGE: &str = "the CurseForge app";
const MODRINTH_APP: &str = "the Modrinth App";
const ATLAUNCHER: &str = "ATLauncher";

/// The name a launcher goes by on its own window, for a list: `launcher` as [`Found`] names it.
pub fn app_name(launcher: &'static str) -> &'static str {
    match launcher {
        OFFICIAL => "Minecraft Launcher",
        CURSEFORGE => "CurseForge",
        MODRINTH_APP => "Modrinth App",
        other => other,
    }
}

fn loader_of_name(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "fabric" => Some("fabric"),
        "quilt" => Some("quilt"),
        "neoforge" => Some("neoforge"),
        "forge" => Some("forge"),
        _ => None,
    }
}

fn loader_of_uid(uid: &str) -> Option<&'static str> {
    match uid {
        "net.fabricmc.fabric-loader" => Some("fabric"),
        "org.quiltmc.quilt-loader" => Some("quilt"),
        "net.neoforged" => Some("neoforge"),
        "net.minecraftforge" => Some("forge"),
        _ => None,
    }
}

/// `key=value` of an INI file's lines, outside any section or in `[General]`.
fn ini_value(text: &str, key: &str) -> Option<String> {
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s;
            continue;
        }
        if !matches!(section, "" | "General") {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return Some(ini_text(v.trim()));
            }
        }
    }
    None
}

/// A value as Prism Launcher and MultiMC write it: Prism's (Qt's `QSettings`) is in quotes when
/// it holds a comma, a semicolon, an equals sign or a space at an end, and both escape with `\\`.
fn ini_text(value: &str) -> String {
    let quoted = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    let mut out: Vec<u16> = Vec::with_capacity(quoted.len());
    let mut chars = quoted.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                // UTF-16 units: what Qt writes for a character outside the file's encoding.
                Some('x') => {
                    let mut unit = 0u32;
                    while let Some(digit) = chars.peek().and_then(|c| c.to_digit(16)) {
                        unit = (unit << 4 | digit) & 0xffff;
                        chars.next();
                    }
                    out.push(unit as u16);
                    continue;
                }
                Some(other) => other,
                None => '\\',
            },
            c => c,
        };
        out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    String::from_utf16_lossy(&out)
}

/// One Prism or MultiMC instance folder.
pub fn prism_instance(dir: &Path, launcher: &'static str) -> Option<Found> {
    let pack: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mmc-pack.json")).ok()?).ok()?;
    let components = pack["components"].as_array()?;
    let version = |uid: &str| {
        components
            .iter()
            .find(|c| c["uid"] == uid)
            .and_then(|c| c["version"].as_str())
            .map(String::from)
    };
    let minecraft = version("net.minecraft")?;
    let loader = components.iter().find_map(|c| {
        Some(Loader {
            name: loader_of_uid(c["uid"].as_str()?)?,
            version: c["version"].as_str()?.to_string(),
        })
    });
    let game = ["minecraft", ".minecraft"]
        .into_iter()
        .map(|g| dir.join(g))
        .find(|g| g.is_dir())
        .unwrap_or_else(|| dir.join("minecraft"));
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = fs::read_to_string(dir.join("instance.cfg"))
        .ok()
        .and_then(|t| ini_value(&t, "name"))
        .filter(|n| !n.is_empty())
        .unwrap_or(folder);
    Some(Found {
        launcher,
        name,
        minecraft: Some(minecraft),
        loader,
        game,
        shared: false,
    })
}

/// Every instance in a Prism or MultiMC folder (its root, or its `instances/` itself).
pub fn prism_instances(root: &Path, launcher: &'static str) -> Vec<Found> {
    let instances = if root.join("instances").is_dir() {
        root.join("instances")
    } else {
        root.to_path_buf()
    };
    let mut found: Vec<Found> = fs::read_dir(&instances)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| prism_instance(&e.path(), launcher))
        .collect();
    found.sort_by_key(|f| f.name.to_lowercase());
    found
}

/// The game version and loader a version id of the official launcher plays: a loader's
/// profile names the game's version in `inheritsFrom`, and the loader in its id
/// (`fabric-loader-0.16.9-1.21.1`, `quilt-loader-0.27.1-1.21.1`, `neoforge-21.1.77`,
/// `1.20.1-forge-47.3.0`).
fn official_version(root: &Path, id: &str) -> (String, Option<Loader>) {
    let file = root.join("versions").join(id).join(format!("{id}.json"));
    let parent = fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["inheritsFrom"].as_str().map(String::from));
    let Some(minecraft) = parent else {
        return (id.to_string(), None);
    };
    let after = |prefix: &str| {
        id.strip_prefix(prefix)
            .map(|rest| rest.strip_suffix(&format!("-{minecraft}")).unwrap_or(rest))
            .map(String::from)
    };
    let loader = after("fabric-loader-")
        .map(|v| ("fabric", v))
        .or_else(|| after("quilt-loader-").map(|v| ("quilt", v)))
        .or_else(|| after("neoforge-").map(|v| ("neoforge", v)))
        .or_else(|| {
            id.split_once("-forge-")
                .map(|(_, v)| ("forge", v.to_string()))
        })
        .map(|(name, version)| Loader { name, version });
    (minecraft, loader)
}

/// The official launcher's profiles in its folder `root`.
pub fn official_profiles(root: &Path) -> Vec<Found> {
    official_profiles_in(root, dirs::home_dir().as_deref())
}

/// What a game folder holds once the game has started in it: vanilla makes `saves/` and
/// `resourcepacks/` and writes `options.txt` on its first start.
fn looks_like_a_game_folder(dir: &Path) -> bool {
    ["saves", "mods", "resourcepacks"]
        .iter()
        .any(|d| dir.join(d).is_dir())
        || dir.join("options.txt").is_file()
}

/// A profile's `gameDir` as the folder to copy and whether it is a launcher's own folder
/// ([`Found::shared`]); relative to the launcher's folder `root` when it is relative.
///
/// The field may name any folder, and a real profile often names one outside `root`; but the
/// folder may come from an archive, and copying the folder a profile names carries all of it into
/// an instance (and from there into an export). So a profile is left out when its folder climbs
/// with `..`, or is there but is a filesystem root, the user's `home` or a folder above it, a
/// folder above `root`, or a folder holding files but none the game makes
/// ([`looks_like_a_game_folder`]). One that isn't there or is empty stays: there is nothing to
/// copy. A folder holding a `launcher_profiles.json` is a launcher's own, whose files hold its
/// sign-in: only what an instance holds is copied from it.
fn profile_game(root: &Path, dir: &str, home: Option<&Path>) -> Option<(PathBuf, bool)> {
    let named = Path::new(dir);
    if named
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let game = root.join(named);
    let Ok(real) = fs::canonicalize(&game) else {
        return Some((game, false));
    };
    let real_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if real == real_root {
        return Some((game, true));
    }
    let above_home = home
        .and_then(|h| fs::canonicalize(h).ok())
        .is_some_and(|h| h.starts_with(&real));
    let empty = fs::read_dir(&real)
        .ok()
        .is_none_or(|mut d| d.next().is_none());
    if real.parent().is_none()
        || above_home
        || real_root.starts_with(&real)
        || !(empty || looks_like_a_game_folder(&real))
    {
        return None;
    }
    let shared = real.join("launcher_profiles.json").is_file();
    Some((game, shared))
}

fn official_profiles_in(root: &Path, home: Option<&Path>) -> Vec<Found> {
    let Some(text) = fs::read_to_string(root.join("launcher_profiles.json")).ok() else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut found: Vec<Found> = json["profiles"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, p)| {
            let kind = p["type"].as_str().unwrap_or("custom");
            let id = p["lastVersionId"].as_str().unwrap_or_default();
            let (minecraft, loader): (String, _) = match kind {
                "latest-release" => ("latest".to_string(), None),
                "latest-snapshot" => ("latest-snapshot".to_string(), None),
                _ if id.is_empty() => return None,
                _ => official_version(root, id),
            };
            let name = p["name"].as_str().unwrap_or_default().trim();
            let name = match (name, kind) {
                ("", "latest-release") => "Latest release".to_string(),
                ("", "latest-snapshot") => "Latest snapshot".to_string(),
                ("", _) => id.to_string(),
                (n, _) => n.to_string(),
            };
            let (game, shared) = match p["gameDir"].as_str().filter(|d| !d.is_empty()) {
                Some(dir) => profile_game(root, dir, home)?,
                None => (root.to_path_buf(), true),
            };
            Some(Found {
                launcher: OFFICIAL,
                name,
                minecraft: Some(minecraft),
                loader,
                shared,
                game,
            })
        })
        .collect();
    found.sort_by_key(|f| f.name.to_lowercase());
    found
}

/// The game folders in `dir` (each folder in it that holds one), as `launcher`'s instances.
fn game_folders(dir: &Path, launcher: &'static str) -> Vec<Found> {
    let mut found: Vec<Found> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            ["saves", "mods", "options.txt", "resourcepacks", "config"]
                .iter()
                .any(|f| p.join(f).exists())
        })
        .filter_map(|game| {
            Some(Found {
                launcher,
                name: game.file_name()?.to_string_lossy().into_owned(),
                minecraft: None,
                loader: None,
                game,
                shared: false,
            })
        })
        .collect();
    found.sort_by_key(|f| f.name.to_lowercase());
    found
}

/// The CurseForge app's instances: in its modding folder's `Instances/`.
pub fn curseforge_instances(root: &Path) -> Vec<Found> {
    curseforge_instances_in(&root.join("Instances"))
}

/// The CurseForge instances in `dir`, the app's `Instances/` folder itself.
fn curseforge_instances_in(dir: &Path) -> Vec<Found> {
    game_folders(dir, CURSEFORGE)
        .into_iter()
        .map(with_curseforge_target)
        .collect()
}

/// One of the folders in `dir` holds `file`: `minecraftinstance.json` in a folder of CurseForge
/// instances, `mmc-pack.json` in a Prism or MultiMC one.
fn child_holds(dir: &Path, file: &str) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().join(file).is_file())
}

/// `found` with the Minecraft version and loader its CurseForge instance records
/// (`minecraftinstance.json`, else `manifest.json`). An instance that records neither, or a
/// loader Horizon doesn't name, keeps none.
fn with_curseforge_target(mut found: Found) -> Found {
    let Some((minecraft, loader, version)) =
        horizon_port_pack::import::curseforge_instance_target(&found.game)
    else {
        return found;
    };
    found.minecraft = Some(minecraft);
    found.loader = loader_of_name(&loader)
        .filter(|_| !version.is_empty())
        .map(|name| Loader { name, version });
    found
}

/// The Modrinth App's instances: in its folder's `profiles/`.
pub fn modrinth_app_profiles(root: &Path) -> Vec<Found> {
    game_folders(&root.join("profiles"), MODRINTH_APP)
}

/// The loader of an ATLauncher instance: its `launcher.loaderVersion` holds a `type` and a
/// `version`. Forge and NeoForge are what real instances show; Fabric and Quilt are the names the
/// wiki lists. Anything else is no loader.
fn atlauncher_loader(launcher: &Value) -> Option<Loader> {
    let entry = launcher.get("loaderVersion")?;
    let kind = entry.get("type")?.as_str()?.trim();
    let version = entry.get("version")?.as_str()?.trim();
    let name = ["fabric", "quilt", "neoforge", "forge"]
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(kind))?;
    (!version.is_empty()).then(|| Loader {
        name,
        version: version.to_string(),
    })
}

/// An ATLauncher instance: the folder holding an `instance.json` that has an `id` (the Minecraft
/// version) and a `launcher` object. The folder is the game folder.
pub fn atlauncher_instance(dir: &Path) -> Option<Found> {
    let text = fs::read_to_string(dir.join("instance.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    let minecraft = json.get("id")?.as_str()?.trim();
    let launcher = json.get("launcher").filter(|l| l.is_object())?;
    if minecraft.is_empty() {
        return None;
    }
    let name = launcher
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))?;
    Some(Found {
        launcher: ATLAUNCHER,
        name,
        minecraft: Some(minecraft.to_string()),
        loader: atlauncher_loader(launcher),
        game: dir.to_path_buf(),
        shared: false,
    })
}

/// The ATLauncher instances under `root`: in its `instances` folder (any capitalisation) when it
/// has one, else directly in `root`.
pub fn atlauncher_instances(root: &Path) -> Vec<Found> {
    let children = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect()
    };
    let dir = children(root)
        .into_iter()
        .find(|p| {
            p.is_dir()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("instances"))
        })
        .unwrap_or_else(|| root.to_path_buf());
    let mut found: Vec<Found> = children(&dir)
        .iter()
        .filter_map(|p| atlauncher_instance(p))
        .collect();
    found.sort_by_key(|f| f.name.to_lowercase());
    found
}

/// What one folder holds: an official launcher's profiles, a Prism or MultiMC root (or its
/// `instances/`), the CurseForge app's modding folder (or its `Instances/`), the Modrinth App's
/// folder, or a single instance folder.
pub fn in_folder(dir: &Path, launcher: Option<&'static str>) -> Vec<Found> {
    if dir.join("launcher_profiles.json").is_file() {
        return official_profiles(dir);
    }
    if dir.join("minecraftinstance.json").is_file() {
        let parent = dir.parent().unwrap_or(dir);
        let name = dir.file_name();
        return game_folders(parent, CURSEFORGE)
            .into_iter()
            .filter(|f| f.game.file_name() == name)
            .map(with_curseforge_target)
            .collect();
    }
    if dir.join("instance.json").is_file() {
        return atlauncher_instance(dir).into_iter().collect();
    }
    let atlauncher = atlauncher_instances(dir);
    if !atlauncher.is_empty() {
        return atlauncher;
    }
    // Where names ignore case (Windows, macOS), a Prism root's `instances` is `Instances` too.
    let instances = dir.join("Instances");
    if instances.is_dir() && !child_holds(&instances, "mmc-pack.json") {
        return curseforge_instances(dir);
    }
    if child_holds(dir, "minecraftinstance.json") {
        return curseforge_instances_in(dir);
    }
    if dir.join("profiles").is_dir() {
        return modrinth_app_profiles(dir);
    }
    let named = |names: &[&str]| {
        dir.ancestors()
            .filter_map(Path::file_name)
            .any(|n| names.iter().any(|m| n == *m))
    };
    let launcher = launcher.unwrap_or(if named(&["multimc", "MultiMC"]) {
        "MultiMC"
    } else if named(&["PrismLauncher"]) {
        "Prism Launcher"
    } else {
        "Prism Launcher or MultiMC"
    });
    match prism_instance(dir, launcher) {
        Some(one) => vec![one],
        None => prism_instances(dir, launcher),
    }
}

/// The folders [`scan`] looks in, whether they exist or not.
pub fn scanned_folders(os: Os, folders: &Folders) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let known = sources::known_folders(os, folders)
        .into_iter()
        .map(|(_, d)| d);
    for dir in known.chain(curseforge_folders(os, folders)) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Every instance the launchers on this computer keep in their default folders.
pub fn scan(os: Os, folders: &Folders) -> Vec<Found> {
    let mut found = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for (launcher, dir) in sources::known_folders(os, folders) {
        if seen.contains(&dir) || !dir.is_dir() {
            continue;
        }
        seen.push(dir.clone());
        match launcher {
            OFFICIAL => found.extend(official_profiles(&dir)),
            "Prism Launcher" | "MultiMC" => found.extend(prism_instances(&dir, launcher)),
            "Modrinth App" => found.extend(modrinth_app_profiles(&dir)),
            ATLAUNCHER => found.extend(atlauncher_instances(&dir)),
            _ => {}
        }
    }
    found.extend(
        curseforge_folders(os, folders)
            .iter()
            .flat_map(|dir| curseforge_instances(dir)),
    );
    found
}

/// The CurseForge app's default modding folder on `os`.
pub fn curseforge_folders(os: Os, folders: &Folders) -> Vec<PathBuf> {
    match os {
        // One component at a time, so the path shows with one kind of separator.
        Os::Windows => vec![folders.home.join("curseforge").join("minecraft")],
        Os::MacOs | Os::Linux => vec![folders
            .home
            .join("Documents")
            .join("curseforge")
            .join("minecraft")],
    }
}

/// Copies `found`'s game folder into `to`: all of it from an instance's own folder but its
/// logs, and only what an instance holds from a folder shared with the launcher. Nothing in
/// the other launcher's folder changes.
pub fn copy_game(found: &Found, to: &Path) -> std::io::Result<()> {
    // An interrupted browser install may have moved a pack out of its
    // folder into its journal: copying now would silently omit it, and the
    // copy could never recover it (the journal is excluded). A journal
    // whose manifest is already published has committed, so its files are
    // in place and safe to copy.
    if found
        .game
        .join("mod-browser/pending/mod-browser.json")
        .try_exists()
        .unwrap_or(false)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            crate::i18n::trf(
                "{path} has an unfinished mod install: open that instance in Horizon once so it recovers, then import it again.",
                &[("path", &found.game.display().to_string())],
            ),
        ));
    }
    fs::create_dir_all(to)?;
    let entries = match fs::read_dir(&found.game) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let target = fs::canonicalize(to)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let saves = named(&entry, "saves")?;
        let wanted = if found.shared {
            let mut wanted = saves || SHARED.contains(&name.as_ref());
            for shared in SHARED {
                if wanted {
                    break;
                }
                if shared != "saves" && name.eq_ignore_ascii_case(shared) {
                    let kind = entry.file_type()?;
                    wanted = (kind.is_file() || kind.is_dir()) && named(&entry, shared)?;
                }
            }
            wanted
        } else {
            !SKIPPED.contains(&name.as_ref())
        };
        if !wanted {
            continue;
        }
        let path = entry.path();
        copy_entry(
            &path,
            &to.join(name.as_ref()),
            entry.file_type()?,
            &target,
            saves.then_some(path.as_path()),
        )?;
    }
    Ok(())
}

/// A case-insensitive volume can list `saves` as `Saves`. On a case-sensitive
/// volume both may exist, so check that the lookup finds this very entry.
fn named(entry: &fs::DirEntry, name: &str) -> std::io::Result<bool> {
    let actual = entry.file_name();
    if actual == name {
        return Ok(true);
    }
    if !actual.eq_ignore_ascii_case(std::ffi::OsStr::new(name)) || entry.file_type()?.is_symlink() {
        return Ok(false);
    }
    let path = entry.path();
    // On Unix same-file opens the entries for reading, which is not needed
    // to compare identities and can fail on unreadable entries or block on a pipe.
    #[cfg(unix)]
    let same = fs::metadata(&path).and_then(|actual| {
        use std::os::unix::fs::MetadataExt;
        let canonical = fs::metadata(path.with_file_name(name))?;
        Ok((actual.dev(), actual.ino()) == (canonical.dev(), canonical.ino()))
    });
    #[cfg(not(unix))]
    let same = same_file::is_same_file(&path, path.with_file_name(name));

    match same {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        result => result,
    }
}

/// Copies one file or folder of another launcher's instance. A link is left out: the folder may
/// come from an archive, and a link in it could carry a file of the player's from elsewhere
/// into the new instance (and from there into an export). A folder holding `target`, the new
/// instance's folder, is left out too: copying it would copy what it copies, without end.
fn copy_entry(
    from: &Path,
    to: &Path,
    kind: fs::FileType,
    target: &Path,
    saves: Option<&Path>,
) -> std::io::Result<()> {
    if kind.is_symlink() {
        return Ok(());
    }
    if kind.is_dir() {
        if fs::canonicalize(from).is_ok_and(|from| target.starts_with(from)) {
            return Ok(());
        }
        let world = saves.is_some_and(|dir| from.parent() == Some(dir));
        let _lock = if world {
            crate::worlds::lock_existing_world(from)
                .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", from.display())))?
        } else {
            None
        };
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if world && named(&entry, crate::worlds::LOCK)? {
                continue;
            }
            copy_entry(
                &entry.path(),
                &to.join(entry.file_name()),
                entry.file_type()?,
                target,
                saves,
            )?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

/// The loader `found` runs, at the same version, when Horizon installs it ([`loaders::Kind`]).
pub fn loader(found: &Found) -> Option<loaders::Loader> {
    let l = found.loader.as_ref()?;
    Some(loaders::Loader {
        kind: loaders::Kind::parse(l.name).ok()?,
        version: l.version.clone(),
    })
}

/// A new Java instance named `name` playing what `found` plays (or `minecraft`, the version the
/// player names), with its loader when Horizon installs it ([`loader`]) and a copy of its game
/// folder.
pub fn import(found: &Found, name: &str, minecraft: Option<&str>) -> Result<Instance, String> {
    let Some(minecraft) = minecraft.or(found.minecraft.as_deref()) else {
        return Err(format!(
            "{} doesn't say which Minecraft version {} plays here: name it with --minecraft.",
            found.launcher, found.name
        ));
    };
    let versions = crate::minecraft_versions::load()?;
    let version = versions.find(minecraft)?.id.clone();
    let instance = instances::create_java(name, &version)?;
    if let Err(e) = copy_game(found, &instance.home) {
        let _ = instances::delete_id_with_selection(&instance.id);
        return Err(format!("Could not copy {}: {e}", found.game.display()));
    }
    match loader(found) {
        Some(l) => instances::edit_id(&instance.id, |m| {
            m.java.get_or_insert_with(Default::default).loader = Some(l)
        }),
        None => Ok(instance),
    }
}

#[cfg(test)]
mod tests;
