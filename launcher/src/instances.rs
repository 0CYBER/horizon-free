//! Instances: separate game folders, each with its own worlds, options and packs.
//!
//! Nothing that exists moves. The game's home (`backend::game_home`) stays the default instance,
//! "Horizon", with its saves and options where they are. Imported modpacks (`ports/<pack>/home/`)
//! and registry modpacks (`horizon-packs/<id>/home/`) are instances too, played from their own
//! folders as before. New instances get `instances/<slug>/` in the game's home. What the player
//! chooses about an instance (its name, icon, group) is kept in `instances.json` in the
//! launcher's data folder, so renaming one never moves a folder.
use crate::backend;
use crate::browser::horizon::pack as registry_pack;
use crate::launch::Launch;
use crate::{modpacks, nightly};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The default instance's id: the game's home itself.
pub const DEFAULT: &str = "horizon";
/// The id of a folder somebody named `instances/horizon`: the bare name is [`DEFAULT`]'s, whose
/// saved choices it must neither show nor take with it when it is deleted.
const OWN_HORIZON: &str = "instance:horizon";
const FILE: &str = "instances.json";
const IDENTITY: &str = ".horizon-instance-id";
/// Where new instances live, in the game's home.
const OWN: &str = "instances";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The game's home: what every player had before instances.
    Default,
    /// Made in the launcher: `instances/<slug>/`.
    Own,
    /// An imported Java modpack (modpacks.rs).
    Port,
    /// A modpack from Horizon's registry.
    Pack,
}

/// What an instance shows in the sidebar: a block or item texture from the player's prepared
/// files (never shipped), or a colour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Icon {
    /// A texture name: `grass_block` (block/ is looked in first, then item/).
    Texture(String),
    /// `#rrggbb`.
    Colour(String),
}

impl Icon {
    /// `#3fa7d6` is a colour; a texture's name is lowercase letters, digits and `_`.
    pub fn parse(text: &str) -> Result<Icon, String> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(Icon::Colour(format!("#{}", hex.to_ascii_lowercase())));
            }
        } else if !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Ok(Icon::Texture(text.into()));
        }
        Err(format!(
            "{text}: give a block or item name (grass_block) or a colour (#3fa7d6)"
        ))
    }

    /// The texture's file in prepared resources, if it is a texture they hold.
    pub fn texture(&self, resources: &Path) -> Option<PathBuf> {
        let Icon::Texture(name) = self else {
            return None;
        };
        let textures = resources.join("assets/minecraft/textures");
        ["block", "item"]
            .iter()
            .map(|kind| textures.join(kind).join(format!("{name}.png")))
            .find(|p| p.is_file())
    }
}

/// An instance's own picture, in its game folder: one the player chose, or its modpack's icon.
/// Drawn instead of [`Meta::icon`] while it is there.
pub const PICTURE: &str = "icon.png";

/// The most an instance's picture file may weigh: a photo, not a film.
pub const MAX_PICTURE_FILE: u64 = 64 << 20;
/// The most a small settings text (options.txt, horizon-graphics.txt) may weigh; real ones are
/// kilobytes.
pub const MAX_TEXT_FILE: u64 = 4 << 20;
/// The most a world's level.dat may weigh, as stored (gzip); real ones are kilobytes.
pub const MAX_LEVEL_DAT: u64 = 32 << 20;

/// The file's bytes, or an error when it is larger than `max`. Instance files can come from an
/// imported pack, so a huge one must not be read whole.
pub fn read_capped(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file too large",
        ));
    }
    let mut bytes = Vec::new();
    // The bound holds even when the file grows after the size check.
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file too large",
        ));
    }
    Ok(bytes)
}

/// [`read_capped`] as text; a file that is not UTF-8 is an error as in `fs::read_to_string`.
pub fn read_text_capped(path: &Path, max: u64) -> std::io::Result<String> {
    String::from_utf8(read_capped(path, max)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}
/// How many pixels a side a picture is kept at: twice the largest it is drawn.
pub const PICTURE_SIDE: u32 = 128;

/// Any image file's `bytes` as a picture: PNG, scaled down to fit [`PICTURE_SIDE`].
pub fn picture(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    crate::browser::images::fit_png(bytes, PICTURE_SIDE, 8192, 256 << 20).ok_or_else(|| {
        "That file isn't a picture the launcher can read (PNG, JPEG, GIF, WebP).".into()
    })
}

/// Keeps `png` (made by [`picture`]) as the picture of the instance playing in `home`, or, with
/// None, gives its picture to `to_trash`.
pub fn set_picture(
    home: &Path,
    png: Option<&[u8]>,
    to_trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let target = home.join(PICTURE);
    let Some(png) = png else {
        return if target.is_file() {
            to_trash(&target)
        } else {
            Ok(())
        };
    };
    fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let part = home.join("icon.png.part");
    fs::write(&part, png).map_err(|e| format!("{}: {e}", part.display()))?;
    fs::rename(&part, &target).map_err(|e| format!("{}: {e}", target.display()))
}

/// Makes the icon at `url` (a modpack's, from the source it was installed from) the picture of the
/// instance playing in `home`, unless it has one already. Best effort: a pack without its icon
/// still plays.
pub fn adopt_icon(home: &Path, url: &str) {
    if home.join(PICTURE).exists() {
        return;
    }
    let image = crate::browser::images::fetch(&backend::data_dir(), url, PICTURE_SIDE);
    let png = image
        .ok()
        .and_then(|f| fs::read(f).ok())
        .and_then(|b| picture(b).ok());
    if let Some(png) = png {
        let _ = set_picture(home, Some(&png), &|_| Ok(()));
    }
}

// A malformed preference must not invalidate unrelated instance metadata.
fn saved_profile<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::native_mods::Profile>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(deserializer)?).ok())
}

// Only migration needs this preference. Unknown or malformed values must not
// invalidate unrelated metadata.
fn legacy_channel<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(value) if value == "stable" => Some(value),
        _ => None,
    })
}

/// What keeps an instance that follows Latest from moving to a new build its mods weren't
/// checked with, or that the player said no to (`crate::held_update`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Held {
    /// This instance's native build and the preceding update to rebuild on if startup fails.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_native: Option<(String, String)>,
    /// The native build pinned for an instance that followed its channel. Only such a pin ends
    /// with the instance following again: any other can be the player's choice of version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_follows: Option<String>,
    /// The build it plays meanwhile, even if it needs to be downloaded again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// The build the player chose not to move to: not asked about again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stayed: Option<String>,
    /// The mods the player went on without, as `id version`: not asked about again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
}

fn holds_nothing(held: &Held) -> bool {
    *held == Held::default()
}

// A malformed hold must not invalidate unrelated instance metadata.
fn saved_held<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Held, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(Held {
        previous_native: serde_json::from_value(value["previous_native"].clone()).ok(),
        native_follows: value["native_follows"].as_str().map(str::to_owned),
        on: value["on"].as_str().map(str::to_owned),
        stayed: value["stayed"].as_str().map(str::to_owned),
        without: serde_json::from_value(value["without"].clone()).unwrap_or_default(),
    })
}

/// The player's choices about one instance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The Horizon version this instance keeps. None follows Latest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(
        rename = "channel",
        deserialize_with = "legacy_channel",
        skip_serializing_if = "Option::is_none"
    )]
    legacy_channel: Option<String>,
    #[serde(deserialize_with = "saved_held", skip_serializing_if = "holds_nothing")]
    pub held: Held,
    /// This instance's saved native build choice; missing or unknown starts at Optimized.
    #[serde(
        deserialize_with = "saved_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_profile: Option<crate::native_mods::Profile>,
    /// Seconds played in it, every run started by the launcher (the window or `play`) added up.
    #[serde(skip_serializing_if = "is_zero")]
    pub played_secs: u64,
    /// When its last run ended, in seconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played: Option<u64>,
    /// What runs around the game: a pre-launch command, a wrapper, variables (`launch`).
    #[serde(skip_serializing_if = "Launch::is_empty")]
    pub launch: Launch,
    /// Set for a Minecraft: Java Edition instance: it plays the real game, not Horizon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java: Option<JavaGame>,
    /// A Java instance's own settings while it plays Horizon, back when it plays Java again
    /// ([`switch`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java_kept: Option<JavaGame>,
}

/// A Minecraft: Java Edition instance: the real game of one version, with the Java it runs on
/// (`crate::java` picks one when `home` is none).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaGame {
    /// The Minecraft version, as Mojang names it (`1.21.4`).
    pub minecraft: String,
    /// A Java home to run it on instead of the automatic pick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<PathBuf>,
    /// The most memory the game may use, in MiB (`-Xmx`); none: [`DEFAULT_MEMORY_MB`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u32>,
    /// Extra JVM arguments, split on whitespace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub jvm_args: String,
    /// The mod loader it plays with, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<crate::loaders::Loader>,
    /// The game window's size, width then height; none: the game's own 854×480.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<(u32, u32)>,
}

/// Equal includes same-day Nightlies whose publication times are unavailable.
pub(crate) fn held_order(on: &str, to: &str) -> std::cmp::Ordering {
    backend::compare_versions(to, on).then_with(|| {
        nightly::same_day_time(to)
            .zip(nightly::same_day_time(on))
            .map_or(std::cmp::Ordering::Equal, |(to, on)| to.cmp(&on))
    })
}

impl Instance {
    /// Its variables for the game started as `program` and the commands around it
    /// ([`crate::launch::instance_vars`]).
    pub fn vars(&self, program: &std::ffi::OsStr) -> crate::launch::Vars {
        let java = self.java.as_ref().map(|_| program);
        crate::launch::instance_vars(&self.name, &self.id, &self.home, java)
    }
}

impl JavaGame {
    /// What the mod browser installs for: its Minecraft version and its loader.
    pub fn target(&self) -> crate::browser::java_instance::Target {
        crate::browser::java_instance::Target {
            minecraft: self.minecraft.clone(),
            loader: self.loader.as_ref().map(|l| l.kind.id().to_string()),
        }
    }
}

/// 4 GiB: enough for vanilla and most modpacks, as other launchers start with.
pub const DEFAULT_MEMORY_MB: u32 = 4096;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `instances.json`: each instance's choices, by id.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    instances: BTreeMap<String, Meta>,
    /// Whether the player removed the default "Horizon" instance from the list.
    /// Ignored when no other instances exist, so the launcher always has at least one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    default_hidden: bool,
    /// Seconds played in instances that are gone, so the total doesn't go down ([`total_played`]).
    #[serde(skip_serializing_if = "is_zero")]
    gone_secs: u64,
}

impl Store {
    fn load(data: &Path) -> Result<Store, String> {
        let path = data.join(FILE);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(Self::default());
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        // Stream the parse instead of holding the whole file as text beside
        // the store it becomes; only leading whitespace is peeked at, to keep
        // refusing a file that is not a JSON object.
        use std::io::{BufRead, BufReader};
        let mut reader = BufReader::new(file);
        loop {
            let buf = reader
                .fill_buf()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if buf.is_empty() {
                return Err(format!("{}: expected a JSON object", path.display()));
            }
            // JSON whitespace only: a form feed is not, and must not be
            // consumed here for the parse below to then accept.
            let ws = buf
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
                .count();
            if ws == buf.len() {
                reader.consume(ws);
                continue;
            }
            if buf[ws] != b'{' {
                return Err(format!("{}: expected a JSON object", path.display()));
            }
            reader.consume(ws);
            break;
        }
        serde_json::from_reader(reader).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn forget_missing(&mut self, own: &[String]) -> bool {
        let before = self.instances.len();
        let mut gone = 0u64;
        self.instances.retain(|id, meta| {
            let kept = id == DEFAULT || id.contains(':') || own.contains(id);
            if !kept {
                gone = gone.saturating_add(meta.played_secs);
            }
            kept
        });
        self.gone_secs = self.gone_secs.saturating_add(gone);
        self.instances.len() != before
    }

    /// Drops the choices of an instance that is gone; its play time stays in the total.
    fn forget(&mut self, id: &str) -> bool {
        let Some(meta) = self.instances.remove(id) else {
            return false;
        };
        self.gone_secs = self.gone_secs.saturating_add(meta.played_secs);
        true
    }

    fn has_legacy_channels(&self) -> bool {
        self.instances
            .values()
            .any(|meta| meta.legacy_channel.is_some())
    }

    fn save(&self, data: &Path) -> Result<(), String> {
        self.persist(data)?;
        crate::data_location::sync_dir(data).map_err(|e| format!("{FILE}: {e}"))
    }

    fn persist(&self, data: &Path) -> Result<(), String> {
        fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
        // A launcher interrupted during migration must leave either all pins or the old store.
        let write = || -> std::io::Result<()> {
            let mut pending = tempfile::NamedTempFile::new_in(data)?;
            pending.write_all(&serde_json::to_vec_pretty(self).unwrap())?;
            // On disk before what follows it, such as the mods of the build an instance moves to.
            pending.as_file().sync_all()?;
            pending.persist(data.join(FILE))?;
            Ok(())
        };
        write().map_err(|e| format!("{FILE}: {e}"))
    }
}

/// Serializes instance metadata edits and removal of builds they might use across launchers.
pub(crate) fn lock_store(data: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    backend::lock_update(&data.join("instances.lock"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// `horizon`, an own instance's folder name, `port:<pack>` or `pack:<id>`.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// The folder the pack's tools work in: the game's home for Default and Own instances.
    pub work: PathBuf,
    /// The game folder it plays in: saves, options.txt, packs.
    pub home: PathBuf,
    pub icon: Option<Icon>,
    pub group: Option<String>,
    /// Its pinned Horizon version, if any (`Meta::version`).
    pub version: Option<String>,
    /// What it stays on instead of Latest.
    pub held: Held,
    /// Its saved native build choice, or Optimized before the player chooses one.
    pub native_profile: crate::native_mods::Profile,
    pub played: Duration,
    pub last_played: Option<SystemTime>,
    /// What runs around the game (`launch::wrap`).
    pub launch: Launch,
    /// The Minecraft: Java Edition it plays, for a Java instance.
    pub java: Option<JavaGame>,
}

impl Instance {
    /// Home saves just an ID. For a registry pack that ID names the installer's
    /// `horizon-packs/<id>` folder, never a copy with the same manifest elsewhere.
    /// A copy can still be played by its exact folder from Modpacks.
    pub fn matches_home_id(&self, id: &str) -> bool {
        self.id == id
            && match id.strip_prefix("pack:") {
                Some(key) => {
                    self.kind == Kind::Pack && self.work.file_name().is_some_and(|name| name == key)
                }
                None => self.kind != Kind::Pack,
            }
    }

    /// Ok when it plays Horizon; for a Java instance, which starts its own game
    /// (`backend::java_game`), that Horizon's options don't apply to it.
    fn horizon(&self) -> Result<(), String> {
        match &self.java {
            None => Ok(()),
            Some(java) => Err(crate::i18n::trf(
                "Horizon options require a Horizon instance. {name} plays Minecraft {version} (Java Edition).",
                &[("name", &self.name), ("version", &java.minecraft)],
            )),
        }
    }

    /// Both a deliberate pin and an automatic hold require this exact build.
    pub fn required_version(&self) -> Option<&str> {
        self.java.is_none().then_some(())?;
        self.version.as_deref().or(self.held.on.as_deref())
    }

    /// The Horizon version it pins when that version isn't in `installed` (deleted while the
    /// window was open, or not installed yet). Such an instance never falls back to another
    /// version: opening its worlds in one could upgrade them.
    pub fn missing_pin(&self, installed: &[String]) -> Option<&str> {
        let pin = self.required_version()?;
        (!installed.iter().any(|t| t == pin)).then_some(pin)
    }

    /// It takes Home's Horizon update offers: it pins no version and plays Horizon, not Java (#18394).
    pub fn follows_horizon(&self) -> bool {
        self.version.is_none() && self.java.is_none()
    }

    /// The installed build this Horizon instance plays. A missing pin cannot fall back.
    pub fn installed_version(
        &self,
        installed: &[String],
        selected: Option<&str>,
    ) -> Option<String> {
        if self.java.is_some() {
            return None;
        }
        match self.required_version() {
            Some(pin) => installed.iter().find(|tag| *tag == pin).cloned(),
            None => nightly::latest_for(installed, selected),
        }
    }

    /// The build it stays on and the one it would move to, while it is held back from that one.
    pub fn held_back(
        &self,
        installed: &[String],
        selected: Option<&str>,
    ) -> Option<(String, String)> {
        let on = self.held.on.as_deref().filter(|_| self.follows_horizon())?;
        let to = nightly::latest_for(installed, selected)?;
        // A tie between distinct Nightlies can be offered for explicit recovery
        // only. Never use the alphabetical order of their commits as evidence.
        if !installed.iter().any(|tag| tag == on) {
            let order = held_order(on, &to);
            if order.is_lt() || (order.is_eq() && nightly::date_of(on).is_none()) {
                return None;
            }
        }
        (to != on).then(|| (on.to_owned(), to))
    }

    /// The installed version it plays: an explicit CLI request, its pin, or Latest.
    pub fn resolve_version(&self, requested: Option<&str>) -> Result<String, String> {
        self.horizon()?;
        if let Some(tag) = requested {
            let tag = backend::resolve_version(Some(tag))?;
            if crate::native_mods::checked_about(&tag)?.is_some()
                && !crate::native_status::build_still_enabled(&self.home, &tag)
            {
                return Err(crate::i18n::trf(
                    "Native build {version} contains a missing or disabled mod. Rebuild it before playing.",
                    &[("version", &tag)],
                ));
            }
            return Ok(tag);
        }
        let installed = backend::installed();
        if let Some(pinned) = self.missing_pin(&installed) {
            if self.follows_horizon() {
                let missing =
                    crate::i18n::trf("{version} is not installed", &[("version", pinned)]);
                let mut hint = format!(
                    "{}: {missing}. horizon-launcher install {pinned} --download-only",
                    self.name
                );
                if let Some((_, to)) = crate::held_update::held_back(self) {
                    hint.push_str(&format!(
                        "\n{}\n{}",
                        crate::held_update::recovery_cli(&self.home, pinned, &to),
                        crate::held_update::recovery_hint(&self.id)
                    ));
                }
                return Err(hint);
            }
            return Err(crate::i18n::trf(
                "{instance} plays {version}, which is not installed: install it, or horizon-launcher instance version \"{instance}\" latest",
                &[("instance", &self.name), ("version", pinned)],
            ));
        }
        let settings = backend::Settings::load();
        let mut tag = self
            .installed_version(&installed, settings.selected.as_deref())
            .ok_or_else(backend::no_version_installed)?;
        // A missing or disabled project still has executable hooks in its old build.
        while let Some(base) = crate::native_mods::checked_about(&tag)?.map(|about| about.base) {
            if crate::native_status::build_still_enabled(&self.home, &tag) {
                break;
            }
            let next = crate::native_status::unmodded_base(&tag, Some(&base), &installed);
            if next == tag {
                return Err(crate::i18n::trf(
                    "{version} is not installed",
                    &[("version", &base)],
                ));
            }
            tag = next.to_owned();
        }
        Ok(tag)
    }
}

/// The instances, by the default game home and the launcher's data folder: Horizon first, then
/// by group and name.
pub fn list() -> Vec<Instance> {
    list_in(&backend::game_home(), &backend::data_dir())
}

fn list_in(game_home: &Path, data: &Path) -> Vec<Instance> {
    listing_in(game_home, data, |_| ()).0
}

/// Read the totals before the rows take their metadata out of the store.
pub fn listing() -> (Vec<Instance>, Duration, Option<String>) {
    let (rows, (played, removed)) =
        listing_in(&backend::game_home(), &backend::data_dir(), |store| {
            (played_in(store), removed_name(store).map(String::from))
        });
    (rows, played, removed)
}

fn listing_in<T>(
    game_home: &Path,
    data: &Path,
    summary: impl Fn(&Store) -> T,
) -> (Vec<Instance>, T) {
    // The store loads before the folder names are read, so the names are not
    // retained across the parse.
    let mut store = Store::load(data).unwrap_or_default();
    let mut own = own_folders(game_home).ok().flatten();
    if own.as_ref().is_some_and(|own| store.forget_missing(own)) {
        let forget_missing = || {
            let _lock = lock_store(data)?;
            let mut saved = Store::load(data)?;
            let folders = own_folders(game_home)?;
            if folders
                .as_ref()
                .is_some_and(|names| saved.forget_missing(names))
            {
                saved.save(data)?;
            }
            Ok::<_, String>((saved, folders))
        };
        match forget_missing() {
            Ok(current) => (store, own) = current,
            Err(e) => eprintln!("Horizon: instances.json is not saved: {e}"),
        }
    }
    let details = summary(&store);
    let was_hidden = store.default_hidden;
    let list = list_with_store(game_home, own.unwrap_or_default(), &mut store, true);
    if was_hidden && !store.default_hidden {
        let restore = || {
            let _lock = lock_store(data)?;
            let mut saved = Store::load(data)?;
            // The checked listing fails on an unreadable folder instead of reading it as empty.
            let rows = list_checked_with_store(game_home, &mut saved)?;
            if !saved.default_hidden {
                saved.save(data)?;
            }
            Ok::<_, String>((rows, summary(&saved)))
        };
        match restore() {
            Ok(restored) => return restored,
            Err(e) => {
                eprintln!("Horizon: instances.json is not saved: {e}");
                // A failed save can still have replaced the file.
                if let Ok(saved) = Store::load(data) {
                    return (list, summary(&saved));
                }
            }
        }
    }
    (list, details)
}

/// [`list`] with the default instance even while it is removed: its folder, worlds and mods are
/// still there, so what looks after every folder must not pass over it.
pub fn list_with_removed() -> Vec<Instance> {
    let mut store = Store::load(&backend::data_dir()).unwrap_or_default();
    store.default_hidden = false;
    let game_home = backend::game_home();
    let own = own_folders(&game_home).ok().flatten().unwrap_or_default();
    list_with_store(&game_home, own, &mut store, true)
}

/// The name of the default instance while it is removed from the list ([`restore_default`]).
pub fn removed_default() -> Option<String> {
    let store = Store::load(&backend::data_dir()).ok()?;
    removed_name(&store).map(Into::into)
}

/// [`removed_default`] in `store`. The name stays taken: a second instance by it would be the one
/// a command names, or not, once the default is back.
fn removed_name(store: &Store) -> Option<&str> {
    store.default_hidden.then(|| {
        let meta = store.instances.get(DEFAULT);
        meta.and_then(|m| m.name.as_deref()).unwrap_or("Horizon")
    })
}

/// Puts the default instance back on the list, with the choices it had. Its folder never moved.
pub fn restore_default() -> Result<Instance, String> {
    restore_default_in(&backend::game_home(), &backend::data_dir())
}

fn restore_default_in(game_home: &Path, data: &Path) -> Result<Instance, String> {
    let _lock = lock_store(data)?;
    let mut store = Store::load(data)?;
    if store.default_hidden {
        store.default_hidden = false;
        store.save(data)?;
    }
    let own = own_folders(game_home)?.unwrap_or_default();
    let all = list_with_store(game_home, own, &mut store, true);
    all.into_iter()
        .find(|i| i.kind == Kind::Default)
        .ok_or_else(|| instance_unavailable(DEFAULT))
}

fn own_folders(game_home: &Path) -> Result<Option<Vec<String>>, String> {
    let path = game_home.join(OWN);
    let read = || -> std::io::Result<Option<Vec<String>>> {
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            // The entry's own type comes with the directory read on the
            // platforms that report it; only a link (whose target decides,
            // as `fs::metadata` judged before) or an unreported type still
            // pays for a stat.
            let is_dir = match entry.file_type() {
                Ok(t) if t.is_dir() => true,
                Ok(t) if !t.is_symlink() => false,
                _ => match fs::metadata(entry.path()) {
                    Ok(metadata) => metadata.is_dir(),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                },
            };
            if is_dir {
                if let Ok(name) = entry.file_name().into_string() {
                    names.push(name);
                }
            }
        }
        names.sort();
        Ok(Some(names))
    };
    read().map_err(|e| format!("{}: {e}", path.display()))
}

/// Builds the list from `store`. With `take`, the last use of each id moves its
/// meta out of the store into the instance. Otherwise the shown fields are
/// cloned and the store stays whole for a caller that edits or saves it.
fn list_with_store(
    game_home: &Path,
    own: Vec<String>,
    store: &mut Store,
    take: bool,
) -> Vec<Instance> {
    list_with_packs(
        game_home,
        own,
        store,
        take,
        modpacks::listed_in(&game_home.join("ports")),
        registry_pack::list_in(&game_home.join("horizon-packs")),
    )
}

fn list_checked_with_store(game_home: &Path, store: &mut Store) -> Result<Vec<Instance>, String> {
    Ok(list_with_packs(
        game_home,
        own_folders(game_home)?.unwrap_or_default(),
        store,
        false,
        modpacks::listed_checked_in(&game_home.join("ports"))?,
        registry_pack::list_checked_in(&game_home.join("horizon-packs"))?,
    ))
}

fn list_with_packs(
    game_home: &Path,
    own: Vec<String>,
    store: &mut Store,
    take: bool,
    ports: Vec<modpacks::Listed>,
    packs: Vec<registry_pack::Installed>,
) -> Vec<Instance> {
    // A copy can be played by folder but cannot replace Home if the last
    // selectable instance disappears while the default is hidden.
    let show_default = !store.default_hidden
        || (own.is_empty()
            && ports.is_empty()
            && !packs
                .iter()
                .any(|p| p.work.file_name().is_some_and(|name| name == p.id.as_str())));
    // Once nothing else is left the default is back for good, however the last one went.
    if show_default {
        store.default_hidden = false;
    }
    // One allocation for the result: growing by doubling would retain the
    // overshoot and hold the old and new buffers together at the last realloc.
    let mut out =
        Vec::with_capacity(usize::from(show_default) + own.len() + ports.len() + packs.len());
    // A copied registry pack keeps its id, and a manually named instance
    // can share an id with a port, a pack or the default. Only the last
    // occurrence can take the saved meta. Compare borrowed (prefix, id)
    // pairs so this pass never allocates a second set of names.
    let mut last = Vec::new();
    if take {
        let mut seen = std::collections::HashSet::new();
        let default_iter = show_default.then_some(("", DEFAULT)).into_iter();
        let ids = default_iter
            .chain(own.iter().map(|id| match id.split_once(':') {
                Some(pair @ ("port" | "pack", _)) => pair,
                _ if id == DEFAULT => ("", OWN_HORIZON),
                _ => ("", id.as_str()),
            }))
            .chain(ports.iter().map(|p| ("port", p.slug.as_str())))
            .chain(packs.iter().map(|p| ("pack", p.id.as_str())));
        last.extend(ids.rev().map(|id| seen.insert(id)));
    }
    let mut take_next = || last.pop().unwrap_or(false);
    if show_default {
        out.push(instance_at(
            store,
            DEFAULT.into(),
            NameFallback::Text("Horizon"),
            Kind::Default,
            game_home.to_path_buf(),
            game_home.to_path_buf(),
            take_next(),
        ));
    }
    out.extend(own.into_iter().map(|slug| {
        let dir = game_home.join(OWN).join(&slug);
        let (id, name) = match slug == DEFAULT {
            true => (OWN_HORIZON.into(), NameFallback::Text(DEFAULT)),
            false => (slug, NameFallback::Id),
        };
        instance_at(store, id, name, Kind::Own, dir.clone(), dir, take_next())
    }));
    out.extend(
        ports
            .into_iter()
            .map(|pack| port_instance(store, take_next(), pack)),
    );
    out.extend(
        packs
            .into_iter()
            .map(|pack| registry_instance(store, take_next(), pack)),
    );
    // The lowercased keys are computed once per instance, not per comparison.
    let sort_start = usize::from(show_default);
    out[sort_start..].sort_by_cached_key(|i| {
        (
            i.group.as_deref().map(str::to_lowercase),
            i.name.to_lowercase(),
        )
    });
    out
}

/// `path` with links in its existing part resolved, until it stops changing: folding `..`
/// over a segment that does not exist yet can land on a link the existing prefix never
/// named (`safe/missing/../alias`), so one pass is not enough — the result is resolved
/// again, bounded against link loops. A link naming an instance folder is therefore judged
/// by the folder it names, even when the folder under it has not been made yet.
pub(crate) fn resolved_path(path: &Path) -> PathBuf {
    let mut resolved = resolved_once(path);
    for _ in 0..40 {
        let again = resolved_once(&resolved);
        if again == resolved {
            break;
        }
        resolved = again;
    }
    resolved
}

fn resolved_once(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };
    let mut existing = absolute.as_path();
    let (prefix, real) = loop {
        if let Ok(real) = fs::canonicalize(existing) {
            break (existing.to_path_buf(), backend::plain(real));
        }
        match existing.parent() {
            Some(parent) => existing = parent,
            None => return backend::plain(absolute),
        }
    };
    let Ok(rest) = absolute.strip_prefix(&prefix) else {
        return real;
    };
    let mut resolved = real;
    for component in rest.components() {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    resolved
}

/// Whether two folder names are the same: exact, or (Windows) differing only in case,
/// where the filesystem folds case but `Path::starts_with` does not.
fn same_name(a: &str, b: &str) -> bool {
    a == b || (cfg!(windows) && a.to_lowercase() == b.to_lowercase())
}

/// `path` without the `prefix` it starts with, component by component under [`same_name`].
fn strip_component_prefix(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for part in prefix.components() {
        let got = rest.next()?;
        let (got, part) = (
            got.as_os_str().to_string_lossy(),
            part.as_os_str().to_string_lossy(),
        );
        if !same_name(&got, &part) {
            return None;
        }
    }
    Some(rest.collect())
}

/// Whether `path` is `parent` or inside it, component by component under [`same_name`]:
/// a sibling (`horizon-server` beside `horizon`) is never inside.
fn is_within(path: &Path, parent: &Path) -> bool {
    strip_component_prefix(path, parent).is_some()
}

/// The instance folder a game-home-relative path names `instances/<slug>`, or a pack profile's
/// `home/`, by folder name: for a folder no listed instance has yet (it does not exist).
fn structural_instance(relative: &Path) -> Option<String> {
    let mut parts = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        });
    let first = parts.next()?;
    if same_name(&first, OWN) {
        parts.next()
    } else if same_name(&first, "ports") || same_name(&first, "horizon-packs") {
        let pack = parts.next()?;
        parts
            .next()
            .is_some_and(|next| same_name(&next, "home"))
            .then_some(pack)
    } else {
        None
    }
}

/// The name of the instance whose folder `resolved` is or is inside: the deepest listed
/// instance it is under, or (`homes` empty for the structural check) the instance folder it
/// names under the game home, the default instance's own. Component-wise, so a sibling
/// (`horizon-server` beside `horizon`) is never inside.
fn colliding_instance(
    resolved: &Path,
    game_home: &Path,
    homes: &[(String, PathBuf)],
) -> Option<String> {
    let listed = homes
        .iter()
        .filter(|(_, home)| is_within(resolved, home))
        .map(|(name, home)| (name.as_str(), home.components().count()))
        .max_by_key(|&(_, depth)| depth);
    if let Some(name) = strip_component_prefix(resolved, game_home)
        .and_then(|relative| structural_instance(&relative))
    {
        let deeper_listed = listed.is_some_and(|(_, depth)| depth > game_home.components().count());
        if !deeper_listed {
            return Some(name);
        }
    }
    // No listed instance matched: the game home itself is the default instance's folder.
    if listed.is_none() && is_within(resolved, game_home) {
        return Some("Horizon".into());
    }
    listed.map(|(name, _)| name.to_string())
}

fn refuse_paths_with(
    paths: &[&Path],
    game_home: &Path,
    homes: &[(String, PathBuf)],
) -> Result<(), String> {
    for path in paths {
        if let Some(instance) = colliding_instance(&resolved_path(path), game_home, homes) {
            return Err(crate::i18n::trf(
                "{path} is inside the {instance} instance folder, so a dedicated server cannot use it. Choose a path outside your Horizon instances.",
                &[
                    ("path", &path.display().to_string()),
                    ("instance", &instance),
                ],
            ));
        }
    }
    Ok(())
}

fn refuse_server_paths_in(paths: &[&Path], game_home: &Path, data: &Path) -> Result<(), String> {
    let homes: Vec<(String, PathBuf)> = list_in(game_home, data)
        .iter()
        .map(|instance| (instance.name.clone(), resolved_path(&instance.home)))
        .collect();
    refuse_paths_with(paths, &resolved_path(game_home), &homes)
}

/// Refuses each `path` that is an instance's game folder or inside one (links resolved).
pub(crate) fn refuse_server_paths(paths: &[&Path]) -> Result<(), String> {
    refuse_server_paths_in(paths, &backend::game_home(), &backend::data_dir())
}

/// [`refuse_server_paths`] for one path, in the game home and data folder given.
pub(crate) fn refuse_server_path_in(
    path: &Path,
    game_home: &Path,
    data: &Path,
) -> Result<(), String> {
    refuse_server_paths_in(&[path], game_home, data)
}

/// [`refuse_server_paths`] judging only the game home's own layout, without reading the
/// instance list: for `horizon-server` commands, which the window asks often.
pub(crate) fn refuse_server_path_structural(path: &Path) -> Result<(), String> {
    refuse_paths_with(&[path], &resolved_path(&backend::game_home()), &[])
}

fn port_instance(store: &mut Store, take: bool, pack: modpacks::Listed) -> Instance {
    let modpacks::Listed { slug, title, work } = pack;
    let home = modpacks::profile_home(&work);
    instance_at(
        store,
        format!("port:{slug}"),
        NameFallback::Text(&title),
        Kind::Port,
        work,
        home,
        take,
    )
}

fn registry_instance(store: &mut Store, take: bool, pack: registry_pack::Installed) -> Instance {
    let registry_pack::Installed { id, name, work, .. } = pack;
    let home = registry_pack::home(&work);
    instance_at(
        store,
        format!("pack:{id}"),
        NameFallback::Text(&name),
        Kind::Pack,
        work,
        home,
        take,
    )
}

/// Where an instance's shown name comes from when its saved meta has none.
enum NameFallback<'a> {
    Text(&'a str),
    /// Its own id (an own instance's folder name is both): the second copy is
    /// made only when the fallback is actually shown.
    Id,
}

fn instance_at(
    store: &mut Store,
    id: String,
    fallback: NameFallback<'_>,
    kind: Kind,
    work: PathBuf,
    home: PathBuf,
    take: bool,
) -> Instance {
    // Each shown field is taken from the saved meta on its own, so a meta
    // the instance does not show (its kept Java settings) is never cloned
    // whole, and the fallback name is copied only when no saved name wins.
    // With `take` the fields move out of the store; without it they clone and
    // the meta stays in the store whole.
    let (name, icon, group, version, held, native_profile, played_secs, last_played, launch, java) =
        if take {
            let meta = store.instances.remove(&id).unwrap_or_default();
            (
                meta.name,
                meta.icon,
                meta.group,
                meta.version,
                meta.held,
                meta.native_profile,
                meta.played_secs,
                meta.last_played,
                meta.launch,
                meta.java,
            )
        } else {
            match store.instances.get(&id) {
                Some(meta) => (
                    meta.name.clone(),
                    meta.icon.clone(),
                    meta.group.clone(),
                    meta.version.clone(),
                    meta.held.clone(),
                    meta.native_profile,
                    meta.played_secs,
                    meta.last_played,
                    meta.launch.clone(),
                    meta.java.clone(),
                ),
                None => (
                    None,
                    None,
                    None,
                    None,
                    Held::default(),
                    None,
                    0,
                    None,
                    Launch::default(),
                    None,
                ),
            }
        };
    Instance {
        name: name.unwrap_or_else(|| match fallback {
            NameFallback::Text(text) => text.to_string(),
            NameFallback::Id => id.clone(),
        }),
        icon,
        group,
        version,
        held,
        native_profile: native_profile.unwrap_or(crate::native_mods::Profile::Optimized),
        played: Duration::from_secs(played_secs),
        // An edited or corrupt store can hold any number: none that can't be a time.
        last_played: last_played
            .and_then(|secs| i64::try_from(secs).ok()?.checked_mul(1000))
            .and_then(crate::worlds::played_at),
        launch,
        java,
        id,
        kind,
        work,
        home,
    }
}

/// The instance an id, a name (any case) or a pack's folder name names, by the saved names: a
/// store that can't be read is an error, never a list of folder names to match instead.
pub fn find(query: &str) -> Result<Instance, String> {
    take_in(launch_instances()?, query)
}

/// The instance with exactly this id, for what already chose one: once it is gone, its id never
/// means another instance that has it as a name.
pub fn find_id(id: &str) -> Result<Instance, String> {
    launch_instances()?
        .into_iter()
        .find(|i| i.matches_home_id(id))
        .ok_or_else(|| instance_unavailable(id))
}

/// Read saved metadata before launching. A damaged store cannot select an unpinned default.
pub fn for_launch(query: Option<&str>) -> Result<Instance, String> {
    launch_selection(query).and_then(ready)
}

/// Read the selected instance without triggering installation recovery or saving settings.
pub fn for_isolated_launch(query: Option<&str>) -> Result<Instance, String> {
    let instance = launch_selection(query)?;
    horizon_platform::no_ai::check(&instance.home).map_err(String::from)?;
    crate::browser::installed::require_settled(&instance.home)?;
    Ok(instance)
}

/// Resolve game tool discovery without starting install recovery or using
/// an unfinished mod install as a prerequisite for an already running game.
pub fn for_control_discovery() -> Result<Instance, String> {
    let instance = launch_selection(None)?;
    horizon_platform::no_ai::check(&instance.home).map_err(String::from)?;
    Ok(instance)
}

fn launch_selection(query: Option<&str>) -> Result<Instance, String> {
    let all = launch_instances()?;
    match query {
        Some(query) => take_in(all, query),
        None => {
            let settings = backend::Settings::load_checked()?;
            match settings.instance.as_deref() {
                Some(id) => all
                    .into_iter()
                    .find(|i| i.matches_home_id(id))
                    .ok_or_else(|| instance_unavailable(id)),
                // The default is first when visible. Otherwise use the same
                // fallback as Home, skipping any copy that sorts first.
                None => all
                    .into_iter()
                    .find(|i| i.matches_home_id(&i.id))
                    .ok_or_else(|| instance_unavailable(DEFAULT)),
            }
        }
    }
}

fn ready(instance: Instance) -> Result<Instance, String> {
    crate::browser::installed::recover_pending(&instance.home)?;
    Ok(instance)
}

/// A window's Play button targets the exact instance it displayed.
pub fn for_launch_id(id: &str) -> Result<Instance, String> {
    find_id(id).and_then(ready)
}

fn instance_unavailable(id: &str) -> String {
    crate::i18n::trf(
        "Instance {instance} is no longer available.",
        &[("instance", id)],
    )
}

/// Reads the requested pack's manifest and saved instance metadata before it can be played.
pub fn pack_for_launch(work: &Path) -> Result<Instance, String> {
    let mut store = load_launch_store()?;
    let parent = work.parent();
    if parent == Some(modpacks::ports_dir().as_path()) {
        return ready(port_instance(
            &mut store,
            true,
            modpacks::read_listed(work.to_owned())?,
        ));
    }
    if parent == Some(registry_pack::packs_dir().as_path()) {
        return ready(registry_instance(
            &mut store,
            true,
            registry_pack::read_record(work)?,
        ));
    }
    Err(instance_unavailable(&work.display().to_string()))
}

fn load_launch_store() -> Result<Store, String> {
    Store::load(&backend::data_dir()).map_err(|e| {
        crate::i18n::trf(
            "Could not read instance settings: {error}",
            &[("error", &e)],
        )
    })
}

fn launch_instances() -> Result<Vec<Instance>, String> {
    let game_home = backend::game_home();
    let mut store = load_launch_store()?;
    Ok(list_with_store(
        &game_home,
        own_folders(&game_home)?.unwrap_or_default(),
        &mut store,
        true,
    ))
}

/// Whether two display names are the same ignoring case, with Unicode
/// folding (as the lists sort them): `CAFÉ` matches `café`.
pub fn folded_name_eq(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

fn bare_id(id: &str) -> &str {
    id.split_once(':').map_or(id, |(_, rest)| rest)
}

/// Where the instance with exactly this id is in `all`. An id is a folder name, so its spaces
/// count: ` World` and `World` are two instances.
fn position_of_id(all: &[Instance], id: &str) -> Result<usize, String> {
    all.iter()
        .position(|i| i.id == id)
        .ok_or_else(|| instance_unavailable(id))
}

/// Where `query` matches in `all`, by id, then by name (any case), then by a pack's bare folder
/// name: an exact id anywhere beats a name match anywhere. A name two instances share names
/// neither.
fn position_in(all: &[Instance], query: &str) -> Result<usize, String> {
    if let Ok(pos) = position_of_id(all, query) {
        return Ok(pos);
    }
    // The default's id is reserved: with the default removed it names nothing, not an instance
    // that happens to be called the same.
    let matching = |matches: &dyn Fn(&Instance) -> bool| -> Vec<usize> {
        let found = all.iter().enumerate().filter(|(_, i)| matches(i));
        found.map(|(pos, _)| pos).collect()
    };
    let mut found = Vec::new();
    if query != DEFAULT {
        found = matching(&|i| folded_name_eq(&i.name, query));
        if found.is_empty() {
            found = matching(&|i| bare_id(&i.id) == query);
        }
    }
    match found[..] {
        [pos] => Ok(pos),
        [] => Err(format!(
            "No instance {query}: horizon-launcher instance list shows them"
        )),
        _ => Err(ambiguous(query, found.iter().map(|&pos| &all[pos]))),
    }
}

/// [`position_in`] for a deletion, which also refuses the id of one instance that is the name of
/// another: the player may mean either.
fn position_to_delete(all: &[Instance], query: &str) -> Result<usize, String> {
    let pos = position_in(all, query)?;
    let named = |i: &&Instance| query != DEFAULT && folded_name_eq(&i.name, query);
    match all.iter().filter(named).find(|i| i.id != all[pos].id) {
        Some(other) => Err(ambiguous(query, [&all[pos], other].into_iter())),
        None => Ok(pos),
    }
}

fn ambiguous<'a>(query: &str, found: impl Iterator<Item = &'a Instance>) -> String {
    let found: Vec<String> = found.map(|i| format!("{} ({})", i.name, i.id)).collect();
    format!(
        "{query} can mean {}: rename one of them, or use another name or id.",
        found.join(" or ")
    )
}

fn find_in(all: &[Instance], query: &str) -> Result<Instance, String> {
    let pos = position_in(all, query)?;
    Ok(all[pos].clone())
}

/// [`find_in`] for a list nobody needs afterwards: the match moves out instead
/// of cloning beside the whole list.
fn take_in(mut all: Vec<Instance>, query: &str) -> Result<Instance, String> {
    let pos = position_in(&all, query)?;
    Ok(all.swap_remove(pos))
}

/// Moves an instance's folder to the Trash (where the player can get it back, worlds and all)
/// and forgets it: its choices, and the selection when Play started it. Horizon's own instance
/// is removed from the launcher list without deleting the shared game home, as long as at least
/// one other instance exists.
pub fn delete(query: &str) -> Result<Instance, String> {
    let (gone, store_saved, selection_saved) = delete_with_selection(query)?;
    // The deletion stands either way: failed follow-up saves are reported,
    // not turned into a failed removal.
    if let Err(e) = store_saved {
        eprintln!(
            "Deleted {}, but the instance list could not be saved: {e}",
            gone.name
        );
    }
    if let Err(e) = selection_saved {
        eprintln!(
            "Deleted {}, but the selection could not be saved: {e}",
            gone.name
        );
    }
    Ok(gone)
}

/// A completed deletion stays completed even if a follow-up save fails: both
/// the store save and the selection save are reported separately (the GUI
/// shows the store one after its own settings save, whose outcome the
/// selection save's is already covered by).
/// A completed deletion and how its follow-up saves went: the store save's
/// outcome, then the selection save's.
pub type DeleteOutcome = (Instance, Result<(), String>, Result<(), String>);

pub fn delete_with_selection(query: &str) -> Result<DeleteOutcome, String> {
    delete_with_selection_mode(query, false)
}

/// Like [`delete_with_selection`], but matches only an exact instance id (for the GUI, so a
/// confirmed click can never rebind to another instance by display name).
pub fn delete_id_with_selection(id: &str) -> Result<DeleteOutcome, String> {
    delete_with_selection_mode(id, true)
}

fn delete_with_selection_mode(query: &str, exact_id: bool) -> Result<DeleteOutcome, String> {
    let done = delete_selecting(query, exact_id, &crate::desktop_seams::to_trash)?;
    crate::storage::eviction::request_cleanup();
    Ok(done)
}

/// The selection moves on before anything is deleted: a launcher stopped in between leaves Play
/// an instance that is there, never the one that went. It goes back when nothing was deleted.
fn delete_selecting(
    query: &str,
    exact_id: bool,
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<DeleteOutcome, String> {
    let all = launch_instances()?;
    let gone = &all[match exact_id {
        true => position_of_id(&all, query),
        false => position_to_delete(&all, query),
    }?];
    let ((gone, store_saved), selection_saved) = moving_selection(&all, gone, || {
        delete_in(&backend::game_home(), &backend::data_dir(), &gone.id, trash)
    })?;
    Ok((gone, store_saved, selection_saved))
}

/// Runs `delete`, which removes `gone`, with the selection already on what is left: another
/// instance, else the default one, which comes back when nothing else is left. The second result
/// is whether that was saved.
fn moving_selection<T>(
    all: &[Instance],
    gone: &Instance,
    delete: impl FnOnce() -> Result<T, String>,
) -> Result<(T, Result<(), String>), String> {
    let settings = settings_to_change()?;
    let was_selected = match &settings.instance {
        Some(id) => *id == gone.id,
        None => gone.kind == Kind::Default,
    };
    let selection_saved = if was_selected {
        let next = all.iter().find(|i| i.id != gone.id);
        let next = next.filter(|i| i.kind != Kind::Default);
        select_id(next.map(|i| i.id.clone()))
    } else {
        Ok(())
    };
    match delete() {
        Ok(done) => Ok((done, selection_saved)),
        Err(e) => {
            if was_selected {
                select_id(settings.instance)?;
            }
            Err(e)
        }
    }
}

/// Removes the modpack in `work` for good ([`modpacks::remove`]); Play then starts another
/// instance.
pub fn remove_pack(work: &Path) -> Result<(), String> {
    let all = launch_instances()?;
    let Some(gone) = all.iter().find(|i| i.work == work) else {
        return modpacks::remove(work);
    };
    let ((), selection_saved) = moving_selection(&all, gone, || modpacks::remove(work))?;
    if let Err(e) = selection_saved {
        eprintln!(
            "Removed {}, but the selection could not be saved: {e}",
            gone.name
        );
    }
    Ok(())
}

/// The settings, to save them changed: an error when the file is there but can't be read, or the
/// save would write defaults over the player's choices.
fn settings_to_change() -> Result<backend::Settings, String> {
    backend::Settings::load_checked().map(|_| backend::Settings::load())
}

fn select_id(id: Option<String>) -> Result<(), String> {
    let mut settings = settings_to_change()?;
    settings.instance = id;
    settings.save()
}

/// Deletes the instance's folder to the Trash, then forgets it in the store. The
/// store save's outcome rides along separately: the folder is already gone when
/// it runs, so its failure must not report the deletion itself as failed (the
/// caller decides how to surface it, as `delete_with_selection` does).
fn delete_in(
    game_home: &Path,
    data: &Path,
    id: &str,
    trash: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<(Instance, Result<(), String>), String> {
    let _lock = lock_store(data)?;
    let mut store = Store::load(data)?;
    let own = own_folders(game_home)?.unwrap_or_default();
    let mut all = list_with_store(game_home, own, &mut store, false);
    let remaining_count = all.len().saturating_sub(1);
    let pos = position_of_id(&all, id)?;
    // A folder named by hand can have a pack's id: which of the two goes would be chance.
    if let Some(other) = all.iter().skip(pos + 1).find(|i| i.id == id) {
        return Err(ambiguous(id, [&all[pos], other].into_iter()));
    }
    let instance = all.swap_remove(pos);
    if instance.kind == Kind::Default {
        if !all.iter().any(|i| i.matches_home_id(&i.id)) {
            return Err(crate::i18n::trf(
                "{name} is your only instance: create another instance before removing it.",
                &[("name", &instance.name)],
            ));
        }
        let _idle = default_idle(game_home, data, &instance.name)?;
        // Its choices stay: when it comes back, its worlds are still pinned to the version they
        // were played in rather than opened in a newer one.
        store.default_hidden = true;
        store.save(data)?;
        return Ok((instance, Ok(())));
    }
    trash(&instance.work)
        .map_err(|e| format!("{} could not go to the Trash: {e}", instance.name))?;
    let mut dirty = store.forget(&instance.id);
    if remaining_count == 0 && store.default_hidden {
        store.default_hidden = false;
        dirty = true;
    }
    let saved = if dirty { store.save(data) } else { Ok(()) };
    Ok((instance, saved))
}

/// Keeps the default instance's game from starting while it is removed, and refuses when it
/// already runs, started by any launcher (`run_leases::shared`).
fn default_idle(
    game_home: &Path,
    data: &Path,
    name: &str,
) -> Result<Option<crate::run_leases::Claim>, String> {
    if !game_home.is_dir() {
        return Ok(None);
    }
    match crate::cache_cleanup::claim_instance_in(game_home, data) {
        Ok(claim) => Ok(Some(claim)),
        Err(crate::cache_cleanup::Error::Busy) => Err(crate::i18n::trf(
            "{name} is running: close the game before removing it.",
            &[("name", name)],
        )),
        Err(e) => Err(crate::native_mods::cache_error(e)),
    }
}

/// The instance Play starts: the one picked in the launcher, else Horizon.
pub fn selected() -> Instance {
    selected_with(&backend::Settings::load())
}

/// Hold instance pins steady from the last check through publication. Unlike `list`, this
/// must neither repair the store (which takes the lock again) nor default on a read error.
pub(crate) fn lock_selected() -> Result<(fs::File, Instance), String> {
    let data = backend::data_dir();
    let lock = lock_store(&data)?;
    let home = backend::game_home();
    let mut store = Store::load(&data)?;
    let all = list_with_store(
        &home,
        own_folders(&home)?.unwrap_or_default(),
        &mut store,
        true,
    );
    let selected = selected_in(&all, &backend::Settings::load_checked()?);
    Ok((lock, selected.clone()))
}

pub(crate) fn selected_with(settings: &backend::Settings) -> Instance {
    selected_in(&list(), settings).clone()
}

/// Resolve the selection against the nonempty rows returned by [`listing`].
pub fn selected_in<'a>(all: &'a [Instance], settings: &backend::Settings) -> &'a Instance {
    let id = settings.instance.as_deref().unwrap_or(DEFAULT);
    all.iter()
        .find(|i| i.matches_home_id(id))
        .or_else(|| all.iter().find(|i| i.matches_home_id(&i.id)))
        .unwrap_or(&all[0])
}

/// Use an installed build for the instance Play starts. Choosing Latest follows it.
pub fn use_version(tag: &str) -> Result<(), String> {
    use_version_in(None, None, tag).map(|_| ())
}

/// Use a build for the named instance, even if another launcher changed the selected instance.
pub fn use_version_for(id: &str, tag: &str) -> Result<(), String> {
    match use_version_in(Some(id), None, tag)? {
        true => Ok(()),
        false => Err(instance_unavailable(id)),
    }
}

/// Ends the native build pin of every instance of game folder `home`, which has no native mod
/// turned on any more. Each keeps playing the build its native one was made from, so no world is
/// opened by another: one that followed its channel follows it again, held there until the mods
/// are checked against a newer build, and any other stays pinned to it.
pub fn release_native_pins(home: &Path) -> Result<(), String> {
    if !crate::native_status::enabled_now(home).is_empty() {
        return Ok(());
    }
    let installed = backend::installed_checked()?;
    for instance in list().into_iter().filter(|i| i.home == home) {
        let Some(pin) = instance.version else {
            continue;
        };
        let Some(base) = crate::native_mods::checked_about(&pin)?.map(|about| about.base) else {
            continue;
        };
        if !installed.contains(&base) {
            continue;
        }
        edit_id(&instance.id, |meta| {
            if meta.version.as_ref() == Some(&pin) {
                let follows = meta.held.native_follows.take() == meta.version;
                meta.held.previous_native = None;
                meta.held.stayed = None;
                meta.held.on = follows.then(|| base.clone());
                meta.version = (!follows).then(|| base.clone());
            }
        })?;
    }
    Ok(())
}

/// The instance that started a manual download. Recreated folders have their own identity.
pub struct ManualInstallTarget {
    id: String,
    identity: Option<[u8; 16]>,
}

/// Captures the instance's identity before downloading. The default instance cannot be deleted.
pub fn manual_install_target(id: String) -> Result<ManualInstallTarget, String> {
    let identity = if id == DEFAULT {
        None
    } else {
        let _lock = lock_store(&backend::data_dir())?;
        launch_instances()?
            .into_iter()
            .find(|instance| instance.id == id && instance.java.is_none())
            .map(|instance| ensure_identity(&instance.work))
            .and_then(|identity| identity.inspect_err(|e| eprintln!("{e}")).ok())
    };
    Ok(ManualInstallTarget { id, identity })
}

fn read_identity(file: &Path) -> std::io::Result<Option<[u8; 16]>> {
    match fs::read(file) {
        Ok(bytes) => bytes.try_into().map(Some).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid instance identity")
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn ensure_identity(work: &Path) -> Result<[u8; 16], String> {
    let path = work.join(IDENTITY);
    let ensure = || -> std::io::Result<[u8; 16]> {
        if let Some(existing) = read_identity(&path)? {
            return Ok(existing);
        }
        let mut identity = [0; 16];
        getrandom::fill(&mut identity).map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut pending = tempfile::NamedTempFile::new_in(work)?;
        pending.write_all(&identity)?;
        match pending.persist_noclobber(&path) {
            Ok(_) => Ok(identity),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                read_identity(&path)?.ok_or(e.error)
            }
            Err(e) => Err(e.error),
        }
    };
    ensure().map_err(|e| format!("{}: {e}", path.display()))
}

/// Selects a manual download for the original instance if it still exists.
pub fn finish_manual_install(target: &ManualInstallTarget, tag: &str) -> Result<(), String> {
    use_version_in(Some(&target.id), Some(target), tag).map(|_| ())
}

/// Choosing Latest keeps the instance on Horizon’s update track.
fn version_pin(tag: &str, installed: &[String], selected: Option<&str>) -> Option<String> {
    (nightly::latest_for(installed, selected).as_deref() != Some(tag)).then(|| tag.to_owned())
}

fn use_version_in(
    id: Option<&str>,
    target: Option<&ManualInstallTarget>,
    tag: &str,
) -> Result<bool, String> {
    let data = backend::data_dir();
    let _lock = lock_store(&data)?;
    let settings = backend::Settings::load_checked()?;
    let mut store = Store::load(&data)?;
    let game_home = backend::game_home();
    let all = list_with_store(
        &game_home,
        own_folders(&game_home)?.unwrap_or_default(),
        &mut store,
        false,
    );
    let instance = match id {
        Some(id) => position_of_id(&all, id).ok().map(|pos| &all[pos]),
        None => Some(selected_in(&all, &settings)),
    };
    let Some(instance) = instance else {
        return Ok(false);
    };
    if instance.java.is_some() {
        return Ok(true);
    }
    if let Some(target) = target.filter(|_| instance.id != DEFAULT) {
        let file = instance.work.join(IDENTITY);
        if target.identity.is_none()
            || read_identity(&file).map_err(|e| format!("{}: {e}", file.display()))?
                != target.identity
        {
            return Ok(false);
        }
    }
    let installed = backend::installed_checked()?;
    if !installed.iter().any(|installed| installed == tag) {
        return Err(backend::version_gone(tag));
    }
    // Reinstalling a held build restores it without turning the hold into a permanent pin.
    if target.is_some() && instance.follows_horizon() && instance.held.on.as_deref() == Some(tag) {
        return Ok(true);
    }
    let pin = version_pin(tag, &installed, settings.selected.as_deref());
    // A finished download leaves the question of the mods open; picking the build answers it.
    let picked =
        target.is_none() && (instance.held.on.is_some() || instance.held.native_follows.is_some());
    if instance.version != pin || picked {
        let meta = store.instances.entry(instance.id.clone()).or_default();
        meta.version = pin;
        meta.held.on = None;
        meta.held.native_follows = None;
        store.save(&data)?;
    }
    Ok(true)
}

/// Instances' pins and resolved builds that must survive cleanup. A failed read must veto removal.
pub(crate) fn used_versions(
    installed: &[String],
    settings: &backend::Settings,
) -> Result<impl Iterator<Item = (String, String)>, String> {
    let game_home = backend::game_home();
    let mut store = Store::load(&backend::data_dir())?;
    // A removed default keeps its worlds and can come back: so does the build they were played in.
    store.default_hidden = false;
    let all = list_checked_with_store(&game_home, &mut store)?;
    let mut used = Vec::new();
    for instance in all {
        if let Some(tag) = instance
            .version
            .clone()
            .or_else(|| instance.installed_version(installed, settings.selected.as_deref()))
        {
            used.push((tag, instance.name));
        }
    }
    // A failed migration can leave the prior build without a pin until the next retry.
    if store.has_legacy_channels() {
        if let Some(tag) = legacy_instance_build(installed) {
            used.push((tag, crate::i18n::tr("Horizon").into()));
        }
    }
    // Keep saved pins if a removed pack's folder is put back later.
    used.extend(
        store
            .instances
            .into_iter()
            .filter(|(id, _)| id.contains(':'))
            .filter_map(|(id, meta)| Some((meta.version?, meta.name.unwrap_or(id)))),
    );
    // A launcher's old selection can still be the only record of which build a world used.
    if !settings.instance_versions_migrated {
        if let Some(tag) = &settings.selected {
            used.push((tag.clone(), crate::i18n::tr("Horizon").into()));
        }
    }
    Ok(used.into_iter())
}

pub(crate) fn protected_versions(
    installed: &[String],
    settings: &backend::Settings,
) -> Result<Vec<String>, String> {
    Ok(used_versions(installed, settings)?
        .map(|(tag, _)| tag)
        .collect())
}

pub(crate) fn version_user(installed: &[String], tag: &str) -> Result<Option<String>, String> {
    let settings = backend::Settings::load_checked()?;
    Ok(used_versions(installed, &settings)?
        .find(|(used, _)| used == tag)
        .map(|(_, name)| name))
}

/// Preserve both the old global pick and selections made after per-instance pins shipped.
pub fn absorb_held_selection() -> Result<(), String> {
    let data = backend::data_dir();
    if backend::Settings::load_checked()?.instance_versions_migrated
        && !Store::load(&data)?.has_legacy_channels()
    {
        return Ok(());
    }
    let _lock = lock_store(&data)?;
    let mut settings = backend::Settings::load_checked()?;
    let installed = backend::installed_checked()?;
    if !settings.instance_versions_migrated {
        settings.adopt_legacy_selection(&installed);
        absorb_held_selection_in(&backend::game_home(), &data, &installed, &mut settings)?;
        settings.save()?;
    }
    migrate_legacy_channels(&data, &installed, settings.selected.as_deref())
}

// After the global migration Stable ignored the launcher's selection. With
// neither a qualifying release nor a Nightly it played the first installed build.
fn legacy_instance_build(installed: &[String]) -> Option<String> {
    nightly::legacy_stable_latest(installed, None).or_else(|| installed.first().cloned())
}

/// Under the store lock, retire the preference and save any resulting pins in one
/// atomic write. Unrelated saves leave the preference intact until this succeeds.
fn migrate_legacy_channels(
    data: &Path,
    installed: &[String],
    selected: Option<&str>,
) -> Result<(), String> {
    let mut store = Store::load(data)?;
    if !store.has_legacy_channels() {
        return Ok(());
    }
    let old = legacy_instance_build(installed);
    let latest = nightly::latest_for(installed, selected);
    for meta in store.instances.values_mut() {
        if meta.legacy_channel.take().is_none() || meta.version.is_some() || meta.java.is_some() {
            continue;
        }
        // An active mod hold already keeps this instance on the build it plays.
        if meta.held.on.is_some() {
            continue;
        }
        if old != latest {
            meta.version = old.clone();
        }
    }
    store.save(data)
}

fn absorb_held_selection_in(
    game_home: &Path,
    data: &Path,
    installed: &[String],
    settings: &mut backend::Settings,
) -> Result<(), String> {
    if settings.instance_versions_migrated {
        return Ok(());
    }
    let old_selection = installed
        .iter()
        .find(|t| Some(t.as_str()) == settings.selected.as_deref())
        .or_else(|| installed.first());
    let newest = nightly::latest_for(installed, None);
    let mut store = Store::load(data)?;
    // A default removed before this ran is carried over too: its worlds are still there.
    let hidden = std::mem::take(&mut store.default_hidden);
    let instances = list_checked_with_store(game_home, &mut store)?;
    store.default_hidden = hidden;
    let mut changed = false;
    for instance in instances.into_iter().filter(Instance::follows_horizon) {
        if instance.held.on.is_some() {
            continue;
        }
        let old = if store
            .instances
            .get(&instance.id)
            .is_some_and(|meta| meta.legacy_channel.is_some())
        {
            nightly::legacy_stable_latest(installed, old_selection.map(String::as_str))
                .or_else(|| old_selection.cloned())
        } else {
            old_selection.cloned()
        };
        if old != newest {
            store.instances.entry(instance.id).or_default().version = old;
            changed = true;
        }
    }
    if changed {
        store.save(data)?;
    }
    settings.selected = newest.clone();
    settings.following = newest;
    settings.instance_versions_migrated = true;
    Ok(())
}

pub fn select(query: &str) -> Result<Instance, String> {
    let instance = if query.starts_with("pack:") {
        find_id(query)?
    } else {
        find(query)?
    };
    // A copy chosen by name cannot be saved by ID without redirecting Home.
    if !instance.matches_home_id(&instance.id) {
        return Err(instance_unavailable(query));
    }
    let mut settings = settings_to_change()?;
    settings.instance = (instance.kind != Kind::Default).then(|| instance.id.clone());
    settings.save()?;
    Ok(instance)
}

/// The game's cache folder in each instance; the game rebuilds it on start.
const GAME_CACHE: &str = ".horizon-cache";

/// Where the game makes its cache under `game_home`: directly in each instance's home, never
/// deeper, since a world may carry the same name. Every instance, port and pack folder counts,
/// whether or not its record reads. Links are never followed: the copy refuses them afterwards.
pub(crate) fn game_caches(game_home: &Path) -> Vec<PathBuf> {
    let plain_dir = |dir: &Path| {
        fs::symlink_metadata(dir).is_ok_and(|meta| {
            meta.is_dir() && crate::data_location::reject_link(dir, &meta).is_ok()
        })
    };
    let children = |dir: PathBuf| {
        (plain_dir(game_home) && plain_dir(&dir))
            .then(|| fs::read_dir(dir).ok())
            .flatten()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
    };
    std::iter::once(game_home.to_path_buf())
        .chain(children(game_home.join(OWN)))
        .chain(children(game_home.join("ports")).map(|w| modpacks::profile_home(&w)))
        .chain(children(game_home.join("horizon-packs")).map(|w| registry_pack::home(&w)))
        .map(|home| home.join(GAME_CACHE))
        .collect()
}

/// What a copy of a game folder leaves out: other instances and packs, logs and crash reports,
/// caches, data collection's state, and sign-in sessions (a session never leaves its folder).
const NOT_COPIED: &[&str] = &[
    OWN,
    IDENTITY,
    "ports",
    "horizon-packs",
    "logs",
    "crash-reports",
    "sessions",
    "mod-browser",
    ".mod-browser.lock",
    GAME_CACHE,
    // Far terrain's copies of what servers sent, rebuilt as the instance plays.
    "server-terrain",
];

/// Files of the player, not of one instance, that a new instance starts with: the keys and video
/// settings, and the offline name (so the player stays the same player in its worlds).
const PLAYER_FILES: &[&str] = &["options.txt", "horizon-player.txt"];

/// Creates an instance named `name`: empty but for the player's options and offline name, or a
/// copy of `from`'s game folder (its worlds, options and packs). Nothing of `from` changes.
pub fn create(name: &str, from: Option<&Instance>) -> Result<Instance, String> {
    create_in(
        &backend::game_home(),
        &backend::data_dir(),
        name,
        from,
        None,
    )
}

/// Creates a Horizon instance with its pin, a copy of the instance with id `from`. The version is
/// checked under the same lock as deletion, before any files are copied or the instance is
/// published.
pub fn create_with_installation(
    name: &str,
    from: Option<&str>,
    pin: Option<String>,
    downloading: Option<&str>,
) -> Result<Instance, String> {
    let from = from.map(find_id).transpose()?;
    create_checked_in(
        &backend::game_home(),
        &backend::data_dir(),
        name,
        from.as_ref(),
        None,
        |meta| {
            validate_new_pin(pin.as_deref(), downloading)?;
            meta.version = pin;
            meta.held.native_follows = None;
            Ok(())
        },
    )
}

/// Creates a Minecraft: Java Edition instance named `name` playing `minecraft` (a version id
/// from Mojang's list), with an empty game folder: the real game keeps its own options.
pub fn create_java(name: &str, minecraft: &str) -> Result<Instance, String> {
    create_in(
        &backend::game_home(),
        &backend::data_dir(),
        name,
        None,
        Some(minecraft),
    )
}

/// What creating or renaming an instance says when another already has `name`.
pub fn name_taken(name: &str) -> String {
    crate::i18n::trf(
        "There is already an instance called {name}. Choose another name.",
        &[("name", name)],
    )
}

/// [`name_taken`] when the default instance has `name`, and is removed from the list.
fn name_of_removed(name: &str) -> String {
    crate::i18n::trf(
        "{name} is the name of the instance you removed. Restore it, or choose another name.",
        &[("name", name)],
    )
}

/// `name_taken` for `instance copy-from`, whose flag for another name is `--as`.
pub fn name_taken_with_flag(name: &str) -> String {
    format!("{} (`--as NAME`)", name_taken(name))
}

fn create_in(
    game_home: &Path,
    data: &Path,
    name: &str,
    from: Option<&Instance>,
    minecraft: Option<&str>,
) -> Result<Instance, String> {
    create_checked_in(game_home, data, name, from, minecraft, |_| Ok(()))
}

fn create_checked_in(
    game_home: &Path,
    data: &Path,
    name: &str,
    from: Option<&Instance>,
    minecraft: Option<&str>,
    change: impl FnOnce(&mut Meta) -> Result<(), String>,
) -> Result<Instance, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("An instance needs a name.".into());
    }
    let _lock = lock_store(data)?;
    let mut store = Store::load(data)?;
    let own = own_folders(game_home)?;
    if let Some(own) = &own {
        store.forget_missing(own);
    }
    let all = list_with_store(game_home, own.unwrap_or_default(), &mut store, false);
    if all.iter().any(|i| folded_name_eq(&i.name, name)) {
        return Err(name_taken(name));
    }
    if removed_name(&store).is_some_and(|removed| folded_name_eq(removed, name)) {
        return Err(name_of_removed(name));
    }
    if let Some(from) = from.filter(|f| matches!(f.kind, Kind::Port | Kind::Pack)) {
        return Err(format!(
            "{} plays its pack's mods: import the pack again for a second copy.",
            from.name
        ));
    }
    let base = modpacks::slug(name);
    // The id is what a command matches first: one that is another instance's name, the removed
    // default's too, would take that name from it.
    let taken = |s: &str| {
        let names = all.iter().map(|i| i.name.as_str());
        s == DEFAULT
            || game_home.join(OWN).join(s).exists()
            || names
                .chain(removed_name(&store))
                .any(|name| folded_name_eq(name, s))
    };
    let slug = (1..)
        .map(|n| {
            if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|s| !taken(s))
        .unwrap();
    let meta = store.instances.entry(slug.clone()).or_default();
    meta.name = (name != slug).then(|| name.to_string());
    meta.icon = from.and_then(|f| f.icon.clone());
    meta.group = from.and_then(|f| f.group.clone());
    // The copy is the same instance for its worlds: the build it plays, the
    // profile, and what runs around it come along, or it would open them in
    // another build.
    meta.version = from.and_then(|f| f.version.clone());
    meta.held = from.map(|f| f.held.clone()).unwrap_or_default();
    meta.native_profile = from.map(|f| f.native_profile);
    if let Some(f) = from {
        meta.launch = f.launch.clone();
    }
    meta.java = from.and_then(|f| f.java.clone()).or_else(|| {
        minecraft.map(|v| JavaGame {
            minecraft: v.to_string(),
            ..JavaGame::default()
        })
    });
    change(meta)?;
    let dir = game_home.join(OWN).join(&slug);
    let made = match from {
        Some(from) => copy_home(&from.home, &dir),
        None if minecraft.is_some() => fs::create_dir_all(&dir),
        None => fs::create_dir_all(&dir).and_then(|()| {
            for f in PLAYER_FILES {
                let own = game_home.join(f);
                if own.is_file() {
                    fs::copy(own, dir.join(f))?;
                }
            }
            Ok(())
        }),
    };
    if let Err(e) = made {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("Could not make {}: {e}", dir.display()));
    }
    // Past the copy, a failure must not leave the new folder behind either:
    // listing builds instances from the folders that exist, so a leftover
    // would reappear as a real instance (named by its slug, with no pin).
    // A meta that did get saved is forgotten by `forget_missing` on the next
    // list once its folder is gone.
    let finished = (|| {
        crate::run_leases::publish(&dir).map_err(crate::native_mods::cache_error)?;
        store.save(data)?;
        take_in(
            list_with_store(
                game_home,
                own_folders(game_home)?.unwrap_or_default(),
                &mut store,
                true,
            ),
            &slug,
        )
    })();
    if let Err(e) = finished {
        let _ = fs::remove_dir_all(&dir);
        return Err(e);
    }
    finished
}

fn copy_home(from: &Path, to: &Path) -> std::io::Result<()> {
    // The store is locked. Mod updates can hold the folder while saving to the store.
    let _lock = crate::browser::try_lock_home(from).ok_or_else(|| {
        std::io::Error::other(crate::i18n::tr("Wait for the current operation to finish."))
    })?;
    crate::browser::installed::recover_pending(from).map_err(std::io::Error::other)?;
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if NOT_COPIED.iter().any(|n| name == *n) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if name == "saves" {
                copy_saves(&path, &to.join(&name))?;
            } else {
                copy_dir(&path, &to.join(&name))?;
            }
        } else {
            fs::copy(&path, to.join(&name))?;
        }
    }
    Ok(())
}

/// Copies each world, holding its `session.lock` while it is read: a game
/// playing this instance writes the world it has open, so the copy would
/// otherwise catch a half-written `level.dat` or region. The lock file itself
/// stays out of the copy.
fn copy_saves(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if !entry.file_type()?.is_dir() {
            fs::copy(entry.path(), target)?;
            continue;
        }
        let path = entry.path();
        let _lock = crate::worlds::lock_world(&path)
            .map_err(|e| std::io::Error::other(format!("{}: {e}", path.display())))?;
        copy_dir_without_lock(&path, &target)?;
    }
    Ok(())
}

fn copy_dir_without_lock(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == "session.lock" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Changes what the player chose about an instance: its name, icon or group. No folder moves.
pub fn edit(query: &str, change: impl FnOnce(&mut Meta)) -> Result<Instance, String> {
    edit_in(&backend::game_home(), &backend::data_dir(), query, change)
}

/// [`edit`] for the instance with exactly this id ([`find_id`]).
pub fn edit_id(id: &str, change: impl FnOnce(&mut Meta)) -> Result<Instance, String> {
    let (game_home, data) = (backend::game_home(), backend::data_dir());
    edit_checked_in(&game_home, &data, id, position_of_id, |_, meta| {
        change(meta);
        Ok(())
    })
}

fn edit_in(
    game_home: &Path,
    data: &Path,
    query: &str,
    change: impl FnOnce(&mut Meta),
) -> Result<Instance, String> {
    edit_checked_in(game_home, data, query, position_in, |_, meta| {
        change(meta);
        Ok(())
    })
}

/// Sets a CLI instance pin, checking the instance's edition and the install under the store lock.
pub fn pin_installed_version(query: &str, pin: Option<&str>) -> Result<Instance, String> {
    edit_checked_in(
        &backend::game_home(),
        &backend::data_dir(),
        query,
        position_in,
        |instance, meta| {
            meta.version = pin
                .map(|tag| {
                    instance.horizon()?;
                    backend::resolve_version(Some(tag))
                })
                .transpose()?;
            meta.held.native_follows = None;
            Ok(())
        },
    )
}

/// Holds back the followers among all instances that `keep` picks, on the build each plays now,
/// before the new build `tag` is installed. One already held stays on its build.
pub(crate) fn hold_followers(tag: &str, keep: impl Fn(&Instance) -> bool) -> Result<(), String> {
    let data = backend::data_dir();
    let _lock = lock_store(&data)?;
    let settings = backend::Settings::load_checked()?;
    let installed = backend::installed_checked()?;
    let mut store = Store::load(&data)?;
    if mark_followers(tag, keep, &mut store, &settings, installed)? {
        store.save(&data)?;
    }
    Ok(())
}

fn mark_followers(
    tag: &str,
    keep: impl Fn(&Instance) -> bool,
    store: &mut Store,
    settings: &backend::Settings,
    installed: Vec<String>,
) -> Result<bool, String> {
    // A removed default counts too: it would come back on the new build.
    let hidden = std::mem::take(&mut store.default_hidden);
    let all = list_checked_with_store(&backend::game_home(), store)?;
    store.default_hidden = hidden;
    let selected = settings.selected.as_deref();
    let held: Vec<(String, String)> = all
        .iter()
        .filter(|i| i.follows_horizon() && i.held.on.is_none())
        .filter_map(|i| Some((i, i.installed_version(&installed, selected)?)))
        .filter(|(_, on)| on != tag)
        .filter(|(i, _)| keep(i))
        .map(|(i, on)| (i.id.clone(), on))
        .collect();
    let (installed, certain) = backend::installed_with(installed, tag);
    // Two of one day whose times aren't known: once they are, the new one can be the newest.
    let may_lead = |next: &str| {
        let day = nightly::date_of(tag);
        next == tag || (!certain && day.is_some() && nightly::date_of(next) == day)
    };
    if held.is_empty()
        || !nightly::latest_for(&installed, selected).is_some_and(|next| may_lead(&next))
    {
        return Ok(false);
    }
    for (id, on) in held {
        store.instances.entry(id).or_default().held.on = Some(on);
    }
    Ok(true)
}

/// Applies a dialog's edits to the instance with exactly this id and verifies a new pin before
/// committing them. An absent build can be pinned only when the dialog has a download ready for it.
pub fn edit_installation(
    id: &str,
    downloading: Option<&str>,
    change: impl FnOnce(&mut Meta),
) -> Result<Instance, String> {
    edit_checked_in(
        &backend::game_home(),
        &backend::data_dir(),
        id,
        position_of_id,
        |_, meta| {
            let before = meta.version.clone();
            change(meta);
            if meta.version != before {
                validate_new_pin(meta.version.as_deref(), downloading)?;
            }
            Ok(())
        },
    )
}

fn validate_new_pin(pin: Option<&str>, downloading: Option<&str>) -> Result<(), String> {
    if let Some(tag) = pin.filter(|tag| Some(*tag) != downloading) {
        if !backend::installed_checked()?
            .iter()
            .any(|installed| installed == tag)
        {
            return Err(backend::version_gone(tag));
        }
    }
    Ok(())
}

fn edit_checked_in(
    game_home: &Path,
    data: &Path,
    query: &str,
    position: impl Fn(&[Instance], &str) -> Result<usize, String>,
    change: impl FnOnce(&Instance, &mut Meta) -> Result<(), String>,
) -> Result<Instance, String> {
    let _lock = lock_store(data)?;
    let mut store = Store::load(data)?;
    let own = own_folders(game_home)?.unwrap_or_default();
    let mut all = list_with_store(game_home, own.clone(), &mut store, false);
    let pos = position(&all, query)?;
    let instance = all.swap_remove(pos);
    let removed = removed_name(&store).map(String::from);
    let meta = store.instances.entry(instance.id.clone()).or_default();
    let before = meta.version.clone();
    let held = meta.held.on.clone();
    change(&instance, meta)?;
    // Choosing what it plays ends a hold on what it played, unless the change sets its own.
    if meta.version != before && meta.held.on == held {
        meta.held.on = None;
    }
    meta.name = meta.name.take().map(|n| n.trim().to_string());
    meta.group = meta
        .group
        .take()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());
    if let Some(name) = &meta.name {
        if name.is_empty() {
            return Err("An instance needs a name.".into());
        }
        // Only a new name is checked: an import can share a name, and changing anything
        // else about it must still work.
        // A case-only change still counts as a rename here: the duplicate
        // check below folds case, so it must run for `CAFÉ` -> `café` too.
        let renamed = name != &instance.name;
        if renamed
            && all
                .iter()
                .any(|i| i.id != instance.id && folded_name_eq(&i.name, name))
        {
            return Err(name_taken(name));
        }
        if renamed && removed.is_some_and(|removed| folded_name_eq(&removed, name)) {
            return Err(name_of_removed(name));
        }
    }
    store.save(data)?;
    let mut all = list_with_store(game_home, own, &mut store, true);
    let pos = position_of_id(&all, &instance.id)?;
    Ok(all.swap_remove(pos))
}

/// Adds a finished run of the game to the instance's play time (by id: a renamed instance keeps
/// it).
pub fn record_play(id: &str, played: Duration) -> Result<(), String> {
    record_play_in(&backend::data_dir(), id, played, SystemTime::now())
}

fn record_play_in(
    data: &Path,
    id: &str,
    played: Duration,
    ended: SystemTime,
) -> Result<(), String> {
    let _lock = lock_store(data)?;
    let mut store = Store::load(data)?;
    let meta = store.instances.entry(id.to_string()).or_default();
    meta.played_secs = meta.played_secs.saturating_add(played.as_secs());
    meta.last_played = ended.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs());
    store.save(data)
}

/// How long every instance was played together, with those removed since.
pub fn total_played() -> Duration {
    total_played_in(&backend::data_dir())
}

fn total_played_in(data: &Path) -> Duration {
    played_in(&Store::load(data).unwrap_or_default())
}

fn played_in(store: &Store) -> Duration {
    let played = store.instances.values().map(|meta| meta.played_secs);
    Duration::from_secs(played.fold(store.gone_secs, u64::saturating_add))
}

/// "12 min", "3 h 05 min", "140 h": the play time as players read it.
pub fn play_time(played: Duration) -> String {
    let minutes = played.as_secs() / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => crate::i18n::tr("under a minute").into(),
        (0, m) => format!("{m} min"),
        (h, m) if h < 100 => format!("{h} h {m:02} min"),
        (h, _) => format!("{h} h"),
    }
}

/// Turns the game's command into this instance: its own game folder, and a pack's mods. The
/// player's answers that hold everywhere follow it in: data collection and No AI as the
/// launcher has them, and options.txt and the offline name when it has none yet.
pub fn apply(cmd: &mut Command, instance: &Instance) -> Result<(), String> {
    instance.horizon()?;
    match instance.kind {
        Kind::Default => return Ok(()),
        Kind::Own => {
            fs::create_dir_all(&instance.home)
                .map_err(|e| format!("{}: {e}", instance.home.display()))?;
            cmd.current_dir(&instance.home)
                .env("HORIZON_HOME", &instance.home);
        }
        Kind::Port | Kind::Pack => modpacks::apply_profile(cmd, &instance.work)?,
    }
    follow_player(&backend::game_home(), &instance.home);
    Ok(())
}

fn follow_player(game_home: &Path, home: &Path) {
    for f in PLAYER_FILES {
        if !home.join(f).exists() && game_home.join(f).is_file() {
            let _ = fs::copy(game_home.join(f), home.join(f));
        }
    }
    let consent = horizon_telemetry::consent::Consent::path(game_home);
    if consent.is_file() {
        let to = horizon_telemetry::consent::Consent::path(home);
        let _ = fs::create_dir_all(to.parent().unwrap());
        let _ = fs::copy(consent, to);
    }
    let no_ai = horizon_platform::no_ai::is_on(game_home);
    if horizon_platform::no_ai::is_on(home) != no_ai {
        let _ = horizon_platform::no_ai::set(home, no_ai);
    }
}

/// A fresh made-up name everywhere the game keeps one: `horizon-player.txt` is per game
/// folder (`PLAYER_FILES`), so the same new name goes to the default home and every
/// instance's - the player stays one player in its worlds. The file's `name:` line and the
/// `Player` + five digits scheme are horizon-client's (`offline_name.rs`).
pub fn new_player_name() -> Result<String, String> {
    new_player_name_in(&backend::game_home(), &backend::data_dir())
}

fn new_player_name_in(game_home: &Path, data: &Path) -> Result<String, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let name = format!(
        "Player{:05}",
        (nanos ^ u64::from(std::process::id()).rotate_left(32)) % 100_000
    );
    for instance in list_in(game_home, data) {
        if instance.home.is_dir() {
            fs::write(
                instance.home.join("horizon-player.txt"),
                format!("name:{name}\n"),
            )
            .map_err(|e| format!("{}: {e}", instance.home.display()))?;
        }
    }
    Ok(name)
}

pub mod picker;

#[path = "instances/switch.rs"]
mod switch;
pub use switch::{switch, unkept, Plays, Unkept};

#[cfg(test)]
#[path = "instances/tests.rs"]
mod tests;
