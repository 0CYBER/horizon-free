//! Resource packs (PackRepository / FolderRepositorySource): discovery of
//! folder and zip packs in `resourcepacks/` plus the built-in Programmer Art
//! and High Contrast packs, `pack.mcmeta` metadata and format compatibility,
//! and an overlay resource root that layers the enabled packs over the
//! vanilla resources (later packs win), so every loader sees one tree.
mod cache;
mod import;
mod leaf_overrides;
use crate::resource_source::{LeafCullingSupport, stays_inside};
use crate::text::Style;
use crate::text::Text;
pub use horizon_client_core::pattern;
#[cfg(windows)]
use horizon_threads::junction;
pub use import::{DropOutcome, import_dropped};
pub use leaf_overrides::packs_override_leaves;
use pattern::Pattern;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, RwLock},
};

/// SharedConstants resource pack format of 26.4 (major, minor).
pub const RESOURCE_FORMAT: (i64, i64) = horizon_core::version::RESOURCE_PACK_FORMAT;

#[derive(Clone, Debug)]
pub enum Source {
    Dir(PathBuf),
    Zip(PathBuf),
    Opened(crate::resource_source::ResourceSource),
}
impl Source {
    /// Open this layer once for a load/reload, sharing it across resource reads.
    pub fn open(&self) -> io::Result<crate::resource_source::ResourceSource> {
        match self {
            Self::Dir(root) => Ok(crate::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            Self::Zip(path) => crate::resource_source::ResourceSource::archive(path),
            Self::Opened(source) => Ok(source.clone()),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Pack {
    /// `file/<name>` for user packs, the bare name for built-in ones.
    pub id: String,
    pub source: Source,
    pub title: Text,
    pub description: Text,
    /// The description with its legacy codes, and its root style (the pack screen's).
    pub raw_description: Text,
    pub description_style: Style,
    pub compatible: bool,
    pub compatibility: crate::pack_screen::Compat,
    /// Overlay directories active for this game version, in `pack.mcmeta` order: also those a
    /// Polytone `polytone_condition` turns on.
    pub overlays: Vec<String>,
    /// The values of the pack's Polytone config entries.
    pub polytone_configs: horizon_polytone::pack::Configs,
    /// `filter.block` entries (namespace and path patterns) hiding resources
    /// of the packs below this one.
    pub filter: Vec<Filter>,
    /// Presentation and selection supplied by an additional repository source.
    pub selection: Option<crate::pack_screen::PackInfo>,
}
#[derive(Clone, Debug, Default)]
pub struct Filter {
    namespace: Option<Pattern>,
    path: Option<Pattern>,
}
impl Filter {
    fn blocks(&self, file: &str) -> bool {
        let Some(rest) = file.strip_prefix("assets/") else {
            return false;
        };
        let Some((namespace, path)) = rest.split_once('/') else {
            return false;
        };
        self.namespace
            .as_ref()
            .is_none_or(|p| p.is_match(namespace))
            && self.path.as_ref().is_none_or(|p| p.is_match(path))
    }
}
/// A text component from JSON (strings, `text`, `translate`, arrays, `extra`
/// and the style fields), legacy `§` codes resolved as the font does.
pub fn component(v: &serde_json::Value) -> Text {
    component_root(v).0.resolve_legacy()
}
/// The component, its legacy codes left in place (each span is a
/// component's contents and style), and its root style (`Component.getStyle`).
pub fn component_root(v: &serde_json::Value) -> (Text, Style) {
    let mut out = Text::empty();
    let root = build(v, &Style::default(), &mut out);
    (out, root)
}
fn style_of(o: &serde_json::Map<String, serde_json::Value>) -> Style {
    let flag = |k: &str| o.get(k).and_then(|b| b.as_bool());
    Style {
        color: o.get("color").and_then(|c| c.as_str()).and_then(|c| {
            crate::text::named_color(c).or_else(|| {
                c.strip_prefix('#')
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
            })
        }),
        bold: flag("bold"),
        italic: flag("italic"),
        underlined: flag("underlined"),
        strikethrough: flag("strikethrough"),
        obfuscated: flag("obfuscated"),
        font: o.get("font").and_then(crate::text::font_id),
        ..Style::default()
    }
}
/// Appends `v` under `parent`'s style; returns the component's own style.
fn build(v: &serde_json::Value, parent: &Style, out: &mut Text) -> Style {
    match v {
        serde_json::Value::Array(a) => {
            let Some(first) = a.first() else {
                return Style::default();
            };
            let own = build(first, parent, out);
            let mut style = own.clone();
            style.inherit(parent);
            for e in &a[1..] {
                build(e, &style, out);
            }
            own
        }
        serde_json::Value::Object(o) => {
            let own = style_of(o);
            let mut style = own.clone();
            style.inherit(parent);
            if let Some(s) = o.get("text").and_then(|s| s.as_str()) {
                out.push(Text::styled(s, style.clone()));
            } else if let Some(k) = o.get("translate").and_then(|s| s.as_str()) {
                let args: Vec<Text> = o
                    .get("with")
                    .and_then(|w| w.as_array())
                    .map(|a| a.iter().map(component).collect())
                    .unwrap_or_default();
                out.push(Text::translate(k, &args).with_style(&style));
            }
            match o.get("extra") {
                Some(serde_json::Value::Array(extra)) => {
                    for e in extra {
                        build(e, &style, out);
                    }
                }
                Some(e) => {
                    build(e, &style, out);
                }
                None => {}
            }
            own
        }
        serde_json::Value::String(s) => {
            out.push(Text::styled(s.as_str(), parent.clone()));
            Style::default()
        }
        serde_json::Value::Number(n) => {
            out.push(Text::styled(n.to_string(), parent.clone()));
            Style::default()
        }
        serde_json::Value::Bool(b) => {
            out.push(Text::styled(b.to_string(), parent.clone()));
            Style::default()
        }
        serde_json::Value::Null => Style::default(),
    }
}

include!("packs/format.rs");

impl Pack {
    /// A mod's asset layer, which has no resource-pack metadata.
    pub fn mod_layer(id: String, source: Source) -> Self {
        let polytone_configs = polytone_configs(&source);
        Self {
            title: Text::literal(&id),
            id,
            source,
            description: Text::empty(),
            raw_description: Text::empty(),
            description_style: Style::default(),
            compatible: true,
            compatibility: crate::pack_screen::Compat::Compatible,
            overlays: Vec::new(),
            polytone_configs,
            filter: Vec::new(),
            selection: None,
        }
    }

    /// The pack's `pack.png` (`PackResources.getRootResource`), for its icon.
    pub fn icon_png(&self) -> Option<Vec<u8>> {
        self.source.open().ok()?.read("pack.png").ok()
    }
}
fn read_meta(source: &Source) -> Option<serde_json::Value> {
    let bytes = source.open().ok()?.read("pack.mcmeta").ok()?;
    parse_meta(&bytes)
}
/// The first JSON value of a `pack.mcmeta`: what follows it is ignored, as some packs sign the
/// file with a comment after the closing brace. Gson reads past a UTF-8 byte order mark;
/// serde_json rejects it.
pub(crate) fn parse_meta(bytes: &[u8]) -> Option<serde_json::Value> {
    first_json(bytes).ok()
}
/// The first JSON value of a `.mcmeta` file, as `ResourceMetadata.fromJsonStream` reads it:
/// Gson's `TypeAdapter.read` stops after the value, so text after it (packs leave `//` notes
/// there) is never read, and a UTF-8 byte order mark is skipped.
pub(crate) fn first_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match serde_json::Deserializer::from_slice(bytes)
        .into_iter()
        .next()
    {
        Some(value) => value,
        None => Err(serde::de::Error::custom("empty metadata")),
    }
}
/// A pack's Polytone config entries (`assets/<namespace>/polytone/config_entries/<name>.json`,
/// in the pack's base, not its overlays) with the player's choices applied.
pub fn polytone_configs(source: &Source) -> horizon_polytone::pack::Configs {
    let mut configs = horizon_polytone::pack::Configs::default();
    let id_of = |name: &str| -> Option<String> {
        let rest = name.strip_prefix("assets/")?;
        let (namespace, rest) = rest.split_once('/')?;
        let entry = rest
            .strip_prefix("polytone/config_entries/")?
            .strip_suffix(".json")?;
        Some(format!("{namespace}:{entry}"))
    };
    let Ok(source) = source.open() else {
        return configs;
    };
    for name in source.list_under("assets", &["polytone/config_entries"]) {
        if let Some(id) = id_of(&name)
            && let Ok(bytes) = source.read(&name)
            && let Ok(json) = serde_json::from_slice(&bytes)
        {
            configs.add_entry(id, &json);
        }
    }
    for (id, value) in polytone_choices() {
        if configs.entries().contains_key(&id) {
            configs.set(&id, value);
        }
    }
    configs
}

/// A pack's Polytone config entries and one's value, for the game's Pack Options.
pub use horizon_polytone::pack::{ConfigValue, Configs};

/// The player's Polytone config choices (#11486): what they changed from the packs' defaults,
/// by entry id, for every pack. `polytone_configs` lays them over each pack's defaults.
/// Read once on first use, after startup has selected the player's directory and
/// before pack discovery tests the conditions on each overlay.
static POLYTONE_CHOICES: LazyLock<RwLock<BTreeMap<String, ConfigValue>>> =
    LazyLock::new(|| RwLock::new(load_polytone_choices(&polytone_choices_file())));

pub fn polytone_choices() -> BTreeMap<String, horizon_polytone::pack::ConfigValue> {
    POLYTONE_CHOICES
        .read()
        .map(|c| c.clone())
        .unwrap_or_default()
}

/// Replaces the player's Polytone config choices (packs read them when they load again).
pub fn set_polytone_choices(choices: BTreeMap<String, horizon_polytone::pack::ConfigValue>) {
    if let Ok(mut c) = POLYTONE_CHOICES.write() {
        *c = choices;
    }
}

/// Where the choices are kept: `polytone-configs.json` beside `options.txt`.
pub fn polytone_choices_file() -> std::path::PathBuf {
    crate::logging::player_dir().join("polytone-configs.json")
}

/// Reads the choices from `path` (none when it is missing or broken).
pub fn load_polytone_choices(path: &Path) -> BTreeMap<String, horizon_polytone::pack::ConfigValue> {
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&bytes) else {
        log::warn!("{}: not a JSON object", path.display());
        return BTreeMap::new();
    };
    map.into_iter()
        .filter_map(|(id, v)| {
            let value = match v {
                serde_json::Value::Number(n) => ConfigValue::Number(n.as_f64()?),
                serde_json::Value::String(s) => ConfigValue::Text(s),
                serde_json::Value::Bool(b) => ConfigValue::Bool(b),
                _ => return None,
            };
            Some((id, value))
        })
        .collect()
}

/// Writes the choices to `path`.
pub fn save_polytone_choices(
    path: &Path,
    choices: &BTreeMap<String, horizon_polytone::pack::ConfigValue>,
) -> std::io::Result<()> {
    let map: serde_json::Map<String, serde_json::Value> = choices
        .iter()
        .map(|(id, v)| {
            let json = match v {
                ConfigValue::Number(n) => serde_json::json!(n),
                ConfigValue::Text(s) => serde_json::json!(s),
                ConfigValue::Bool(b) => serde_json::json!(b),
            };
            (id.clone(), json)
        })
        .collect();
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(map))
        .map_err(std::io::Error::other)?;
    fs::write(path, text)
}
fn pack(id: String, title: Text, source: Source) -> Option<Pack> {
    pack_for(id, title, source, RESOURCE_FORMAT)
}
/// A pack whose compatibility is against `format`.
pub fn pack_for(id: String, title: Text, source: Source, format: (i64, i64)) -> Option<Pack> {
    let meta = read_meta(&source)?;
    // `Pack.readPackMetadata`: even its fallback codec requires a pack
    // section and description, so a pack without one is not a pack at all.
    // Data packs additionally require the description to decode with the
    // Component codec, matching the world-load gate in `datapack`; resource
    // packs keep the presence gate.
    let admissible = if format == horizon_core::version::DATA_PACK_FORMAT {
        crate::datapack::metadata_admissible(&meta)
    } else {
        crate::datapack::metadata_present(&meta)
    };
    if !admissible {
        return None;
    }
    let polytone_configs = polytone_configs(&source);
    let (raw_description, description_style) = component_root(&meta["pack"]["description"]);
    Some(Pack {
        id,
        title,
        description: raw_description.resolve_legacy(),
        raw_description,
        description_style,
        compatible: compatible(&meta),
        compatibility: compatibility_for(&meta, format),
        overlays: overlays_of(&meta, &polytone_configs),
        polytone_configs,
        filter: filter_of(&meta),
        source,
        selection: None,
    })
}
/// Built-in and `resourcepacks/` packs (vanilla itself excluded), sorted like
/// the pack screen (built-ins first, then by name).
pub fn discover(resources: &Path, packs_dir: &Path) -> Vec<Pack> {
    let mut out = Vec::new();
    for (id, key) in [
        ("programmer_art", "resourcePack.programmer_art.name"),
        ("high_contrast", "resourcePack.high_contrast.name"),
    ] {
        let z = resources.join(format!("assets/minecraft/resourcepacks/{id}.zip"));
        if z.exists()
            && let Some(p) = pack(id.into(), Text::translate(key, &[]), Source::Zip(z))
        {
            out.push(p);
        }
    }
    out.extend(folder(packs_dir, RESOURCE_FORMAT));
    out
}
/// The packs (folders and zips) in `dir`, by name, as `FolderRepositorySource`
/// finds them; their compatibility is against `format`.
pub fn folder(dir: &Path, format: (i64, i64)) -> Vec<Pack> {
    folder_with(dir, format, &DirectoryValidator::game())
}
/// [`folder`] under an explicit `allowed_symlinks.txt` validator.
pub(crate) fn folder_with(
    dir: &Path,
    format: (i64, i64),
    validator: &DirectoryValidator,
) -> Vec<Pack> {
    let mut user: Vec<Pack> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = match detected_pack_path(&e.path(), validator) {
                Ok(Some(path)) => path,
                Ok(None) => return None,
                Err(err) => {
                    log::warn!(
                        "Failed to read properties of '{}', ignoring: {err}",
                        e.path().display()
                    );
                    return None;
                }
            };
            let source = if path.is_dir() {
                Source::Dir(path)
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                Source::Zip(path)
            } else {
                return None;
            };
            pack_for(format!("file/{name}"), Text::literal(name), source, format)
        })
        .collect();
    user.sort_by(|a, b| a.id.cmp(&b.id));
    user
}

/// `LevelStorageSource.ALLOWED_SYMLINKS_CONFIG_NAME`: the game folder's list of
/// symbolic link targets the game accepts.
pub const ALLOWED_SYMLINKS_CONFIG_NAME: &str = "allowed_symlinks.txt";

/// `DirectoryValidator` over vanilla's `PathAllowList`: which symbolic link
/// targets the game accepts. With no entry, no link is, so a link planted in a
/// pack folder cannot point the game at the rest of the disk.
#[derive(Default)]
pub struct DirectoryValidator {
    /// `EntryType.PREFIX`: a target whose text starts with the entry matches.
    prefixes: Vec<String>,
}
impl DirectoryValidator {
    /// `LevelStorageSource.parseValidator`: the entries of `config`, none when
    /// it is missing, unreadable or unparseable. `[glob]` and `[regex]` entries
    /// are skipped with a warning: Horizon has no Java path matcher to compile
    /// them with, so a skipped entry allows less than vanilla's, never more,
    /// except that vanilla denies every link when an entry fails to compile.
    pub fn parse(config: &Path) -> Self {
        let Ok(text) = fs::read_to_string(config) else {
            return Self::default();
        };
        let mut prefixes = Vec::new();
        for line in text.lines() {
            // `ConfigEntry.parse`: blank lines and comments, untrimmed otherwise.
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(rest) = line.strip_prefix('[') else {
                prefixes.push(line.to_owned());
                continue;
            };
            let Some((kind, pattern)) = rest.split_once(']') else {
                // `ConfigEntry.parse` throws on an unterminated type, and
                // `parseValidator` then keeps no entry at all.
                log::error!(
                    "Horizon: {}: unterminated type in {line:?}",
                    config.display()
                );
                return Self::default();
            };
            match kind {
                "prefix" => prefixes.push(pattern.to_owned()),
                "glob" | "regex" => log::warn!(
                    "Horizon: {}: {kind} entry {pattern:?} is not supported and allows nothing",
                    config.display()
                ),
                _ => {
                    // An unsupported type throws in `parse`, as an unterminated
                    // one does: the whole file then allows no link.
                    log::error!(
                        "Horizon: {}: unsupported type in {line:?}",
                        config.display()
                    );
                    return Self::default();
                }
            }
        }
        Self { prefixes }
    }
    /// The game folder's list, as `Minecraft` reads it from
    /// `gameDirPath.resolve("allowed_symlinks.txt")`; the game folder is the
    /// working directory, as for `options.txt`.
    pub fn game() -> Self {
        Self::parse(
            &std::env::current_dir()
                .unwrap_or_default()
                .join(ALLOWED_SYMLINKS_CONFIG_NAME),
        )
    }
    /// `PathAllowList.matches`, on the target as written, not resolved.
    fn allows(&self, target: &Path) -> bool {
        target
            .to_str()
            .is_some_and(|t| self.prefixes.iter().any(|p| t.starts_with(p.as_str())))
    }
}
/// `DirectoryValidator.validateKnownDirectory`: every link under `dir`, never
/// following one, added to `issues` with its target unless the validator
/// allows the target.
fn forbidden_links(
    dir: &Path,
    validator: &DirectoryValidator,
    issues: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = fs::read_link(&path)?;
            if !validator.allows(&target) {
                issues.push((path, target));
            }
        } else if kind.is_dir() {
            forbidden_links(&path, validator, issues)?;
        }
    }
    Ok(())
}
/// `FolderRepositorySource.discoverPacks`'s warning for a refused entry: the
/// entry, as vanilla names it, and every forbidden link in it.
fn refused(entry: &Path, issues: &[(PathBuf, PathBuf)]) {
    let list: Vec<String> = issues
        .iter()
        .map(|(link, target)| format!("{}->{}", link.display(), target.display()))
        .collect();
    log::warn!(
        "Ignoring potential pack entry: Failed to validate '{}'. Found forbidden symlinks: {}",
        entry.display(),
        list.join(", ")
    );
}
/// `PackDetector.detectPackResources` up to its pack test: the entry's path, or
/// its link's target, with that target's kind. Links the validator refuses go to
/// `issues` and give `None`, as does a missing entry; `Err` when it cannot be
/// read. A link is followed one level, to its target as written rather than
/// resolved, as vanilla does.
pub(crate) fn validated_entry(
    path: &Path,
    validator: &DirectoryValidator,
    issues: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<Option<(PathBuf, fs::FileType)>> {
    let mut kind = match fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None), // `NoSuchFileException`
        Err(err) => return Err(err),
    };
    let mut target = path.to_path_buf();
    if kind.is_symlink() {
        let link = fs::read_link(path)?;
        if !validator.allows(&link) {
            issues.push((path.to_path_buf(), link));
            return Ok(None);
        }
        target = link;
        // One level only: the attributes read on the target do not follow a
        // second link, and such an entry is neither a directory nor a file.
        kind = fs::symlink_metadata(&target)?.file_type();
    }
    if kind.is_dir() {
        let before = issues.len();
        forbidden_links(&target, validator, issues)?;
        if issues.len() > before {
            return Ok(None);
        }
    }
    Ok(Some((target, kind)))
}
/// `PackDetector.detectPackResources`: the path a pack entry names, once the
/// validator accepts the entry and every link inside it; `None` when it is
/// missing or not a pack, `Err` when it cannot be read.
pub(crate) fn detected_pack_path(
    path: &Path,
    validator: &DirectoryValidator,
) -> io::Result<Option<PathBuf>> {
    let mut issues = Vec::new();
    let found = validated_entry(path, validator, &mut issues)?;
    if !issues.is_empty() {
        refused(path, &issues);
    }
    Ok(found
        .filter(|(_, kind)| !kind.is_symlink())
        .map(|(target, _)| target))
}
/// [`detected_pack_path`] for a pack that is copied. Vanilla's check never looks behind a link that
/// is allowed, but a copy follows it, so here every link behind one has to be allowed too. `None` is
/// an entry that is refused or was never a pack. `Err` is one that couldn't be looked through: it
/// may be a selected pack, so the caller mustn't go on without it.
pub(crate) fn copied_pack_path(
    path: &Path,
    validator: &DirectoryValidator,
) -> io::Result<Option<PathBuf>> {
    // An allowed link that leads nowhere, read as the pack list reads it.
    if let Ok(target) = fs::read_link(path)
        && validator.allows(&target)
        && let Err(err) = fs::symlink_metadata(&target)
        && matches!(
            err.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        )
    {
        log::warn!(
            "Failed to read properties of '{}', ignoring: {err}",
            path.display()
        );
        return Ok(None);
    }
    let Some(pack) = detected_pack_path(path, validator)? else {
        return Ok(None);
    };
    let mut issues = Vec::new();
    if fs::symlink_metadata(&pack)?.is_dir() {
        let mut seen = std::collections::HashSet::new();
        forbidden_links_behind(&pack, validator, &mut seen, &mut issues)?;
    }
    if issues.is_empty() {
        return Ok(Some(pack));
    }
    refused(path, &issues);
    Ok(None)
}
/// [`forbidden_links`], also in the folders that allowed links lead to. A link's target can be a
/// link again, so each one on the way is looked at. A folder in `seen` was, which ends circles.
fn forbidden_links_behind(
    dir: &Path,
    validator: &DirectoryValidator,
    seen: &mut std::collections::HashSet<PathBuf>,
    issues: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<()> {
    if !seen.insert(fs::canonicalize(dir)?) {
        return Ok(());
    }
    'entries: for entry in fs::read_dir(dir)? {
        let mut path = entry?.path();
        let mut kind = fs::symlink_metadata(&path)?.file_type();
        while kind.is_symlink() {
            let target = fs::read_link(&path)?;
            if !validator.allows(&target) {
                issues.push((path, target));
                continue 'entries;
            }
            // As the system reads it: relative to the link's own folder. A circle of links alone
            // is an error here.
            fs::metadata(&path)?;
            path = path.parent().unwrap_or(dir).join(target);
            kind = fs::symlink_metadata(&path)?.file_type();
        }
        if kind.is_dir() {
            forbidden_links_behind(&path, validator, seen, issues)?;
        }
    }
    Ok(())
}

include!("packs/overlay.rs");
include!("packs/merge.rs");

/// `DownloadedPackSource.loadRequestedPacks`: a server's downloaded pack,
/// "World Specific Resources"; None when its `pack.mcmeta` can't be read. Its
/// id names the file, which is named after its hash.
pub fn server_pack(id: u128, path: &Path) -> Option<Pack> {
    let file = path.file_name()?.to_string_lossy();
    pack(
        format!("server/{id:032x}/{file}"),
        Text::translate("resourcePack.server.name", &[]),
        Source::Zip(path.to_path_buf()),
    )
}
/// `pack` as though it had no shaders: nothing under `assets/<namespace>/shaders/` or
/// `post_effect/`, in its base or an overlay, is listed or read.
pub fn without_shaders(mut pack: Pack) -> io::Result<Pack> {
    let source = pack.source.open()?;
    let files = source
        .list("")
        .into_iter()
        .filter(|name| !is_shader_file(name, &pack.overlays))
        .map(|name| {
            let file = crate::resource_source::Resource::file(source.clone(), name.clone());
            (name, file)
        })
        .collect();
    pack.source = Source::Opened(crate::resource_source::ResourceSource::indexed(files));
    Ok(pack)
}
/// `[<overlay>/]assets/<namespace>/shaders/...` or `.../post_effect/...`, where `<overlay>` is
/// one of the pack's `overlays`.
fn is_shader_file(name: &str, overlays: &[String]) -> bool {
    let in_root = |path: &str| {
        let mut parts = path.split('/');
        parts.next() == Some("assets")
            && parts.next().is_some()
            && matches!(parts.next(), Some("shaders" | "post_effect"))
            && parts.next().is_some()
    };
    // An overlay may itself be named `assets`: a path is tried as the base's and as an overlay's.
    in_root(name)
        || name.split_once('/').is_some_and(|(dir, rest)| {
            overlays.iter().any(|overlay| overlay == dir) && in_root(rest)
        })
}
/// The packs to apply for an options.txt `resourcePacks` list (bottom first).
pub fn enabled(all: &[Pack], ids: &[String]) -> Vec<Pack> {
    let available = all
        .iter()
        .map(|pack| {
            pack.selection.as_ref().map_or_else(
                || Selectable::optional(&pack.id, pack.compatible),
                crate::pack_screen::PackInfo::selectable,
            )
        })
        .collect();
    SelectionModel::new(available, ids)
        .selected
        .into_iter()
        .rev()
        .filter_map(|selected| all.iter().find(|p| p.id == selected.id).cloned())
        .collect()
}
/// `PackRepository.isAbleToClearAnyPack`: clearing the selection
/// (`rebuildSelected([])`, which keeps only the required vanilla pack)
/// changes it, that is, some selected pack still exists.
pub fn able_to_clear_any_pack(all: &[Pack], selected: &[String]) -> bool {
    let current = enabled(all, selected);
    let required = enabled(all, &[]);
    current
        .iter()
        .map(|pack| &pack.id)
        .ne(required.iter().map(|pack| &pack.id))
}
/// Resource root for a pack selection: vanilla itself when no pack is on.
pub fn resource_root(vanilla: &Path, packs: &[Pack], cache: &Path) -> io::Result<PathBuf> {
    if packs.is_empty() {
        return Ok(vanilla.to_path_buf());
    }
    let key: String = packs
        .iter()
        .map(|p| p.id.as_str())
        .collect::<Vec<_>>()
        .join("|");
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    let out = cache.join(format!("{hash:016x}"));
    cache::hold(&out)?;
    build_overlay(vanilla, packs, &out)?;
    // Old selections' overlays would otherwise stay for good, each a whole unpacked copy.
    cache::prune(cache);
    Ok(out)
}

include!("packs/selection.rs");

#[cfg(test)]
mod tests;
