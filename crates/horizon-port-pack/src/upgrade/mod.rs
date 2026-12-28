//! A 26.2 data pack's world generation, rewritten in 26.3's formats.
//!
//! 26.3 reworked the worldgen registries: configured carvers and features
//! became `carver` and `feature` with their `config` unwrapped, noise
//! parameters gained a base amplitude, density functions name their inputs
//! `input`/`left`/`right`, the noise settings moved aquifers, ore veins and
//! the surface rule out of the router into an `aquifers` object and a
//! `material_rule`, and biomes carry their mob spawns as attributes. Each
//! conversion here is the one vanilla's own data went through between 26.2
//! and 26.3, written so that the 26.3 pack generates what the 26.2 pack did:
//! the hard-coded parts of 26.2 (the beardifier added to the final density,
//! the deep dark aquifer exclusion, the ore veinifier, the interpolation
//! cell from `size_horizontal`/`size_vertical`) are spelled out as data.
//! Whatever has no faithful 26.3 form is kept as it is and listed in the
//! report.
mod density;
pub(crate) mod features;
mod noise;
pub(crate) mod registries;
mod settings;

use density::Context;
use noise::noise;
pub use noise::parity_base_amplitude;
use registries::{biome, carver, dimension_type, structure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// 26.3's data pack format (`version.json`'s `pack_version.data_major`).
pub const PACK_FORMAT: u64 = 121;

/// Data folders renamed in 26.3 under `data/<namespace>/`: `(26.2 folder, 26.3 folder)`.
pub const RENAMED_FOLDERS: &[(&str, &str)] = &[
    ("worldgen/configured_carver", "worldgen/carver"),
    ("worldgen/configured_feature", "worldgen/feature"),
];

/// What the upgrade did and what it could not do faithfully.
#[derive(Default, Debug)]
pub struct Report {
    /// Files rewritten, per registry.
    pub upgraded: BTreeMap<String, usize>,
    /// Files written that the 26.2 pack did not have (named density
    /// functions the noise settings share).
    pub added: Vec<String>,
    /// Parts that changed meaning or were dropped, with how often.
    pub lossy: BTreeMap<String, usize>,
    /// Types the upgrade does not know, left as they are.
    pub unknown: BTreeMap<String, usize>,
    /// Whether an unsupported Tectonic setting is present in a target-active layer.
    pub unsupported_tectonic_config: bool,
}

impl Report {
    fn lossy(&mut self, what: impl Into<String>) {
        *self.lossy.entry(what.into()).or_default() += 1;
    }
    fn unknown(&mut self, what: impl Into<String>) {
        *self.unknown.entry(what.into()).or_default() += 1;
    }
    fn tectonic_config_unsupported(&mut self, what: impl Into<String>) {
        self.unknown(what);
        self.unsupported_tectonic_config = true;
    }
}

/// Every file of a pack, by its path inside the pack (`data/...`,
/// `pack.mcmeta`), upgraded. Files outside world generation are kept as
/// they are.
pub fn upgrade_pack(files: &BTreeMap<String, Vec<u8>>) -> (BTreeMap<String, Vec<u8>>, Report) {
    upgrade_pack_with_config(files, None)
}

/// Upgrades a pack, resolving Tectonic density functions with its config when
/// provided. `config` is the parsed contents of `config/tectonic.json`.
pub fn upgrade_pack_with_config(
    files: &BTreeMap<String, Vec<u8>>,
    config: Option<&Value>,
) -> (BTreeMap<String, Vec<u8>>, Report) {
    upgrade_pack_with_context(files, &BTreeMap::new(), config, false)
}

fn upgrade_pack_with_context(
    files: &BTreeMap<String, Vec<u8>>,
    inherited: &BTreeMap<String, Vec<u8>>,
    config: Option<&Value>,
    context_includes_current: bool,
) -> (BTreeMap<String, Vec<u8>>, Report) {
    let mut root = files.clone();
    let declarations = overlay_declarations(files);
    let mut directories: Vec<_> = declarations
        .iter()
        .map(|(directory, _)| directory.clone())
        .collect();
    directories.sort_by(|left, right| {
        Path::new(right)
            .components()
            .count()
            .cmp(&Path::new(left).components().count())
            .then_with(|| left.cmp(right))
    });
    let mut extracted = BTreeMap::new();
    for directory in directories {
        let prefix = format!("{directory}/");
        let child: BTreeMap<String, Vec<u8>> = root
            .iter()
            .filter_map(|(path, bytes)| {
                path.strip_prefix(&prefix)
                    .map(|relative| (relative.to_owned(), bytes.clone()))
            })
            .collect();
        if child.is_empty() {
            continue;
        }
        root.retain(|path, _| !path.starts_with(&prefix));
        extracted.insert(directory, child);
    }

    let mut base_context = inherited.clone();
    if !context_includes_current {
        base_context.extend(root.clone());
    }
    let overlays: Vec<_> = declarations
        .into_iter()
        .filter_map(|(directory, target_active)| {
            extracted
                .remove(&directory)
                .map(|child| (directory, child, target_active))
        })
        .collect();
    let mut effective = base_context.clone();
    for (_, child, target_active) in &overlays {
        if *target_active {
            effective.extend(child.clone());
        }
    }
    let (mut out, mut report) = upgrade_pack_level(&root, &effective, config);
    for issue in overlay_format_issues(files) {
        report.unknown(issue);
    }
    for (directory, files, target_active) in overlays {
        let mut child_context = if target_active {
            effective.clone()
        } else {
            base_context.clone()
        };
        if !target_active {
            child_context.extend(files.clone());
        }
        let (upgraded, nested) = upgrade_pack_with_context(&files, &child_context, config, true);
        merge_report(&mut report, &directory, nested, target_active);
        for (path, bytes) in upgraded {
            out.insert(format!("{directory}/{path}"), bytes);
        }
    }
    (out, report)
}

fn upgrade_pack_level(
    files: &BTreeMap<String, Vec<u8>>,
    context_files: &BTreeMap<String, Vec<u8>>,
    config: Option<&Value>,
) -> (BTreeMap<String, Vec<u8>>, Report) {
    let mut report = Report::default();
    let mut json: BTreeMap<String, Value> = BTreeMap::new();
    let mut out: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (path, bytes) in files {
        let parsed = path
            .ends_with(".json")
            .then(|| serde_json::from_slice::<Value>(bytes).ok())
            .flatten();
        match parsed {
            Some(v) if path.starts_with("data/") => {
                json.insert(path.clone(), v);
            }
            _ => {
                out.insert(path.clone(), bytes.clone());
            }
        }
    }
    let context_json = context_files
        .iter()
        .filter_map(|(path, bytes)| {
            (path.starts_with("data/") && path.ends_with(".json"))
                .then(|| serde_json::from_slice::<Value>(bytes).ok())
                .flatten()
                .map(|value| (path.clone(), value))
        })
        .collect();
    let mut ctx = Context::new(&context_json, config);
    ctx.generate_tectonic_settings(&mut report);
    let mut written: BTreeMap<String, Value> = BTreeMap::new();
    for (path, v) in &json {
        let Some(file) = PackFile::parse(path) else {
            written.insert(path.clone(), v.clone());
            continue;
        };
        let upgraded = match file.registry.as_str() {
            "worldgen/noise" => Some(noise(v, &mut report)),
            "worldgen/density_function" => Some(ctx.named_function(&file.id(), v, &mut report)),
            "worldgen/noise_settings" => Some(ctx.settings(&file.id(), v, &mut report)),
            "worldgen/configured_carver" => Some(carver(v, &mut report)),
            "worldgen/configured_feature" => Some(features::feature(v, &mut report)),
            "worldgen/placed_feature" => Some(features::placed(v, &mut report)),
            "worldgen/biome" => Some(biome(v, &mut report)),
            "worldgen/structure" => Some(structure(v)),
            "worldgen/world_preset" => Some(ctx.world_preset(v, &mut report)),
            "dimension" => Some(ctx.dimension(v, &mut report)),
            "dimension_type" => Some(dimension_type(v)),
            "worldgen/template_pool" | "worldgen/processor_list" => {
                let mut v = v.clone();
                states(&mut v);
                Some(v)
            }
            _ => None,
        };
        let path = RENAMED_FOLDERS
            .iter()
            .find_map(|&(old, new)| (file.registry == old).then(|| file.with_registry(new)))
            .unwrap_or_else(|| path.clone());
        match upgraded {
            Some(u) => {
                *report.upgraded.entry(file.registry.clone()).or_default() += 1;
                written.insert(path, u);
            }
            None => {
                written.insert(path, v.clone());
            }
        }
    }
    for (id, v) in std::mem::take(&mut ctx.generated) {
        let path = registry_path("worldgen/density_function", &id);
        report.added.push(path.clone());
        written.insert(path, v);
    }
    for (id, v) in std::mem::take(&mut ctx.rules) {
        let path = registry_path("worldgen/material_rule", &id);
        report.added.push(path.clone());
        written.insert(path, v);
    }
    for (path, v) in written {
        out.insert(path, pretty(&v));
    }
    if let Some(meta) = out
        .get("pack.mcmeta")
        .and_then(|b| serde_json::from_slice(b).ok())
    {
        out.insert("pack.mcmeta".into(), pretty(&mcmeta(meta)));
    }
    (out, report)
}

fn overlay_declarations(files: &BTreeMap<String, Vec<u8>>) -> Vec<(String, bool)> {
    let Some(meta) = files
        .get("pack.mcmeta")
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
    else {
        return Vec::new();
    };
    let mut declarations: Vec<(String, bool)> = Vec::new();
    for key in ["overlays", "fabric:overlays", "neoforge:overlays"] {
        let Some(entries) = meta
            .get(key)
            .and_then(|section| section.get("entries"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for entry in entries {
            let Some(directory) = entry.get("directory").and_then(Value::as_str) else {
                continue;
            };
            if !is_inside(Path::new(directory)) {
                continue;
            }
            let target_active = match overlay_format_range(entry) {
                Some((min, max)) => {
                    let target = (PACK_FORMAT as i64, 0);
                    min <= target && target <= max
                }
                None => key != "overlays",
            };
            if let Some((_, active)) = declarations.iter_mut().find(|(name, _)| name == directory) {
                *active |= target_active;
            } else {
                declarations.push((directory.to_owned(), target_active));
            }
        }
    }
    declarations
}

fn overlay_format_issues(files: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let Some(meta) = files
        .get("pack.mcmeta")
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
    else {
        return Vec::new();
    };
    let Some(entries) = meta
        .get("overlays")
        .and_then(|section| section.get("entries"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let target = (PACK_FORMAT as i64, 0);
    entries
        .iter()
        .filter_map(|entry| {
            let directory = entry.get("directory")?.as_str()?;
            match overlay_format_range(entry) {
                Some((min, max)) if min <= target && target <= max => None,
                Some(_) => Some(format!(
                    "format overlay {directory:?} does not include target data pack format {PACK_FORMAT}"
                )),
                None => Some(format!(
                    "format overlay {directory:?} has no readable range for target data pack format {PACK_FORMAT}"
                )),
            }
        })
        .collect()
}

fn overlay_format_range(entry: &Value) -> Option<((i64, i64), (i64, i64))> {
    match (entry.get("min_format"), entry.get("max_format")) {
        (Some(min), Some(max)) => Some((overlay_format(min)?, overlay_format(max)?)),
        (Some(_), None) | (None, Some(_)) => None,
        (None, None) => legacy_overlay_format_range(entry.get("formats")?),
    }
}

fn overlay_format(value: &Value) -> Option<(i64, i64)> {
    if let Some(major) = value.as_i64() {
        return Some((major, 0));
    }
    let parts = value.as_array()?;
    Some((
        parts.first()?.as_i64()?,
        parts.get(1).and_then(Value::as_i64).unwrap_or(0),
    ))
}

fn legacy_overlay_format_range(value: &Value) -> Option<((i64, i64), (i64, i64))> {
    let (min, max) = if let Some(format) = value.as_i64() {
        (format, format)
    } else if let Some(range) = value.as_array() {
        let min = range.first()?.as_i64()?;
        let max = range.get(1).and_then(Value::as_i64).unwrap_or(min);
        (min, max)
    } else {
        let range = value.as_object()?;
        (
            range.get("min_inclusive")?.as_i64()?,
            range.get("max_inclusive")?.as_i64()?,
        )
    };
    Some(((min, 0), (max, 0)))
}

fn merge_report(report: &mut Report, prefix: &str, nested: Report, target_active: bool) {
    for (registry, count) in nested.upgraded {
        *report.upgraded.entry(registry).or_default() += count;
    }
    report.added.extend(
        nested
            .added
            .into_iter()
            .map(|path| format!("{prefix}/{path}")),
    );
    for (what, count) in nested.lossy {
        *report.lossy.entry(what).or_default() += count;
    }
    report.unsupported_tectonic_config |= target_active && nested.unsupported_tectonic_config;
    for (what, count) in nested.unknown {
        *report.unknown.entry(what).or_default() += count;
    }
}

fn pretty(v: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(v).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// `pack.mcmeta` for 26.3: the pack format range is 26.3's alone.
fn mcmeta(mut meta: Value) -> Value {
    if let Some(pack) = meta.get_mut("pack").and_then(Value::as_object_mut) {
        pack.remove("supported_formats");
        pack.insert("pack_format".into(), json!(PACK_FORMAT));
        pack.insert("min_format".into(), json!(PACK_FORMAT));
        pack.insert("max_format".into(), json!(PACK_FORMAT));
        if let Some(Value::String(d)) = pack.get_mut("description") {
            d.push_str(" (upgraded to 26.3)");
        }
    }
    for key in ["overlays", "fabric:overlays", "neoforge:overlays"] {
        if let Some(entries) = meta
            .get_mut(key)
            .and_then(|section| section.get_mut("entries"))
            .and_then(Value::as_array_mut)
        {
            for entry in entries {
                let Some(entry) = entry.as_object_mut() else {
                    continue;
                };
                let range = entry.get("formats").and_then(legacy_overlay_format_range);
                if let Some((min, max)) = range {
                    if !entry.contains_key("min_format") {
                        entry.insert("min_format".into(), format_value(min));
                    }
                    if !entry.contains_key("max_format") {
                        entry.insert("max_format".into(), format_value(max));
                    }
                }
                if !entry.contains_key("formats")
                    && let (Some(min), Some(max)) = (
                        entry.get("min_format").and_then(overlay_format),
                        entry.get("max_format").and_then(overlay_format),
                    )
                    && min.0 < PACK_FORMAT as i64
                {
                    let old_max = max.0.min(PACK_FORMAT as i64 - 1);
                    if min.0 <= old_max {
                        entry.insert(
                            "formats".into(),
                            if min.0 == old_max {
                                json!(min.0)
                            } else {
                                json!([min.0, old_max])
                            },
                        );
                    }
                }
            }
        }
    }
    meta
}

fn format_value((major, minor): (i64, i64)) -> Value {
    if minor == 0 {
        json!(major)
    } else {
        json!([major, minor])
    }
}

/// `data/<ns>/<registry...>/<path>.json`, split by the registries the
/// upgrade knows (a registry name has one or two segments).
struct PackFile {
    namespace: String,
    registry: String,
    path: String,
}

impl PackFile {
    fn parse(path: &str) -> Option<Self> {
        let rest = path.strip_prefix("data/")?.strip_suffix(".json")?;
        let (namespace, rest) = rest.split_once('/')?;
        let (registry, path) = if let Some(r) = rest.strip_prefix("worldgen/") {
            let (kind, path) = r.split_once('/')?;
            (format!("worldgen/{kind}"), path)
        } else {
            rest.split_once('/').map(|(k, p)| (k.to_owned(), p))?
        };
        Some(Self {
            namespace: namespace.into(),
            registry,
            path: path.into(),
        })
    }
    fn id(&self) -> String {
        format!("{}:{}", self.namespace, self.path)
    }
    fn with_registry(&self, registry: &str) -> String {
        format!("data/{}/{registry}/{}.json", self.namespace, self.path)
    }
}

fn registry_path(registry: &str, id: &str) -> String {
    let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
    format!("data/{ns}/{registry}/{path}.json")
}

/// A type name without its `minecraft:` prefix, as the codecs read both.
fn kind(v: &Value) -> Option<&str> {
    let t = v.get("type")?.as_str()?;
    Some(t.strip_prefix("minecraft:").unwrap_or(t))
}

/// An id with its namespace (`minecraft:` when it has none).
fn full_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Whether an object of type `t` appears anywhere in `v`.
fn contains_type(v: &Value, t: &str) -> bool {
    match v {
        Value::Object(o) => kind(v) == Some(t) || o.values().any(|x| contains_type(x, t)),
        Value::Array(a) => a.iter().any(|x| contains_type(x, t)),
        _ => false,
    }
}

fn vanilla(name: &str) -> Value {
    Value::String(format!("minecraft:{name}"))
}

// ---------------------------------------------------------------------------
// Block states

/// 26.2 writes a block or fluid state as `{"Name": ..., "Properties":
/// {...}}`; 26.3 reads `{"id": ..., "properties": {...}}` (or the id alone
/// for the default state).
fn states(v: &mut Value) {
    match v {
        Value::Object(o) => {
            let state = o.get("Name").is_some_and(Value::is_string)
                && o.keys().all(|k| k == "Name" || k == "Properties");
            if state {
                let name = o.remove("Name").unwrap_or_default();
                match o.remove("Properties") {
                    Some(Value::Object(p)) if !p.is_empty() => {
                        o.insert("id".into(), name);
                        o.insert("properties".into(), Value::Object(p));
                    }
                    _ => *v = name,
                }
                return;
            }
            o.values_mut().for_each(states);
        }
        Value::Array(a) => a.iter_mut().for_each(states),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Files

/// A pack's files by their path inside it, from a zip or a folder. A zip
/// whose `pack.mcmeta` sits in one top folder is read from that folder.
pub fn read_pack(path: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    read_pack_at(path, None)
}

/// A resource pack embedded in a mod jar, selected by its directory under
/// `resourcepacks/`. Nested format overlays stay inside the returned pack.
pub fn read_resourcepack(path: &Path, name: &str) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return Err(format!("invalid resource pack name {name:?}"));
    }
    let prefix = format!("resourcepacks/{name}/");
    if path.is_dir() {
        let resourcepacks = path.join("resourcepacks");
        let selected = resourcepacks.join(name);
        for directory in [&resourcepacks, &selected] {
            if fs::symlink_metadata(directory)
                .map_err(|e| format!("{}: {e}", directory.display()))?
                .file_type()
                .is_symlink()
            {
                return Err(format!(
                    "{}: symbolic links are not allowed in resource-pack selection",
                    directory.display()
                ));
            }
        }
        return read_pack(&selected);
    }
    read_pack_at(path, Some(&prefix))
}

fn read_pack_at(path: &Path, prefix: Option<&str>) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut files = BTreeMap::new();
    if path.is_dir() {
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).map_err(|e| at(&e))? {
                let entry = entry.map_err(|e| at(&e))?;
                let p = entry.path();
                let file_type = entry.file_type().map_err(|e| at(&e))?;
                if file_type.is_symlink() {
                    return Err(at(&format!(
                        "{}: symbolic links are not allowed in pack folders",
                        p.display()
                    )));
                } else if file_type.is_dir() {
                    stack.push(p);
                } else if file_type.is_file()
                    && let Ok(rel) = p.strip_prefix(path)
                {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    files.insert(rel, fs::read(&p).map_err(|e| at(&e))?);
                }
            }
        }
    } else {
        let file = fs::File::open(path).map_err(|e| at(&e))?;
        let mut zip = crate::zip_intake::open(file).map_err(|e| at(&e))?;
        let mut budget = crate::entry::Budget::archive();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| at(&e))?;
            if entry.is_dir() {
                continue;
            }
            // A pack from the internet may name entries `../x` or `/x`. The
            // stored name is checked: zip 9's `enclosed_name` drops a leading
            // `..` instead of refusing it.
            let raw = String::from_utf8_lossy(entry.name_raw()).replace('\\', "/");
            if entry.enclosed_name().is_none() || !is_inside(Path::new(&raw)) {
                return Err(at(&format!("entry {raw:?} leaves the pack")));
            }
            let relative = match prefix {
                Some(prefix) => match raw.strip_prefix(prefix) {
                    Some(relative) => relative.to_owned(),
                    None => continue,
                },
                None => raw,
            };
            let declared = entry.size();
            let bytes = budget
                .read(&mut entry, declared, crate::entry::MAX_FILE)
                .map_err(|e| at(&format!("{relative}: {e}")))?;
            files.insert(relative, bytes);
        }
    }
    if prefix.is_none() && !files.contains_key("pack.mcmeta") {
        let top = files
            .keys()
            .find_map(|k| k.strip_suffix("/pack.mcmeta").filter(|t| !t.contains('/')))
            .map(|t| format!("{t}/"));
        if let Some(top) = top {
            files = files
                .into_iter()
                .filter_map(|(k, v)| k.strip_prefix(&top).map(|k| (k.to_owned(), v)))
                .collect();
        }
    }
    if !files.contains_key("pack.mcmeta") {
        return Err(format!("{}: no pack.mcmeta", path.display()));
    }
    Ok(files)
}

/// Upgrades the pack at `input` into the folder `out`, which must not
/// exist yet (a world's `datapacks/<name>`).
pub fn upgrade_into(input: &Path, out: &Path) -> Result<Report, String> {
    upgrade_into_with_config(input, out, None)
}

/// Upgrades a pack with optional Tectonic config values.
pub fn upgrade_into_with_config(
    input: &Path,
    out: &Path,
    config: Option<&Value>,
) -> Result<Report, String> {
    ensure_out_absent(out)?;
    upgrade_files_into(read_pack(input)?, out, config)
}

/// Upgrades an embedded resource pack into the folder `out`.
pub fn upgrade_resourcepack_into(input: &Path, name: &str, out: &Path) -> Result<Report, String> {
    upgrade_resourcepack_into_with_config(input, name, out, None)
}

/// Upgrades an embedded resource pack with optional Tectonic config values.
pub fn upgrade_resourcepack_into_with_config(
    input: &Path,
    name: &str,
    out: &Path,
    config: Option<&Value>,
) -> Result<Report, String> {
    ensure_out_absent(out)?;
    upgrade_files_into(read_resourcepack(input, name)?, out, config)
}

/// Upgrades Tectonic's embedded world pack, enabling only its config and mod-compatibility
/// overlays that apply to the ported pack. Loader-specific condition metadata becomes vanilla
/// data-pack overlay metadata so the generated pack works without either mod loader.
pub fn upgrade_tectonic_resourcepack_into_with_config(
    input: &Path,
    out: &Path,
    config: Option<&Value>,
    loaded_mods: &BTreeSet<String>,
) -> Result<Report, String> {
    ensure_out_absent(out)?;
    let files = read_resourcepack(input, "tectonic")?;
    let (files, skipped) = tectonic_overlay_selection(files, config, loaded_mods)?;
    let (upgraded, mut report) = upgrade_pack_with_config(&files, config);
    for issue in skipped {
        report.unknown(issue);
    }
    if report.unsupported_tectonic_config
        && let Some(issue) = report
            .unknown
            .keys()
            .find(|what| what.starts_with("Tectonic config"))
    {
        return Err(format!(
            "cannot upgrade Tectonic density functions: {issue}"
        ));
    }
    write_pack(upgraded, out)?;
    Ok(report)
}

fn tectonic_overlay_selection(
    mut files: BTreeMap<String, Vec<u8>>,
    config: Option<&Value>,
    loaded_mods: &BTreeSet<String>,
) -> Result<(BTreeMap<String, Vec<u8>>, Vec<String>), String> {
    let metadata = files
        .get("pack.mcmeta")
        .ok_or("Tectonic resource pack has no pack.mcmeta")?;
    let mut metadata: Value =
        serde_json::from_slice(metadata).map_err(|e| format!("Tectonic pack.mcmeta: {e}"))?;
    let mut entries = Vec::new();
    let mut selected = BTreeSet::new();
    let mut conditional = BTreeSet::new();
    let mut skipped = BTreeSet::new();

    if let Some(format_entries) = metadata
        .get("overlays")
        .and_then(|section| section.get("entries"))
        .and_then(Value::as_array)
    {
        for entry in format_entries {
            let Some(directory) = entry.get("directory").and_then(Value::as_str) else {
                continue;
            };
            validate_tectonic_overlay_directory(directory)?;
            let active = overlay_format_range(entry).is_some_and(|(min, max)| {
                let target = (PACK_FORMAT as i64, 0);
                min <= target && target <= max
            });
            conditional.insert(directory.to_owned());
            if active && selected.insert(directory.to_owned()) {
                entries.push(entry.clone());
            }
        }
    }

    for (key, flavor) in [
        ("neoforge:overlays", "neoforge"),
        ("fabric:overlays", "fabric"),
    ] {
        let Some(declarations) = metadata
            .get(key)
            .and_then(|section| section.get("entries"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for declaration in declarations {
            let Some(directory) = declaration.get("directory").and_then(Value::as_str) else {
                continue;
            };
            validate_tectonic_overlay_directory(directory)?;
            conditional.insert(directory.to_owned());
            let format_active = if ["min_format", "max_format", "formats"]
                .iter()
                .any(|key| declaration.get(key).is_some())
            {
                overlay_format_range(declaration).is_some_and(|(min, max)| {
                    let target = (PACK_FORMAT as i64, 0);
                    min <= target && target <= max
                })
            } else {
                true
            };
            let condition_active = if flavor == "neoforge" {
                match declaration.get("neoforge:conditions") {
                    Some(Value::Array(conditions)) => conditions.iter().all(|condition| {
                        tectonic_condition(condition, config, loaded_mods) == Some(true)
                    }),
                    Some(_) => false,
                    None => true,
                }
            } else {
                declaration.get("condition").is_none_or(|condition| {
                    tectonic_condition(condition, config, loaded_mods) == Some(true)
                })
            };
            let active = format_active && condition_active;
            if active && selected.insert(directory.to_owned()) {
                let mut entry = serde_json::Map::new();
                entry.insert("directory".into(), json!(directory));
                entry.insert("min_format".into(), json!(PACK_FORMAT));
                entry.insert("max_format".into(), json!(PACK_FORMAT));
                entries.push(Value::Object(entry));
            } else if !active {
                skipped.insert(format!(
                    "Tectonic overlay {directory:?} is inactive for this pack"
                ));
            }
        }
    }

    if let Some(object) = metadata.as_object_mut() {
        object.remove("neoforge:overlays");
        object.remove("fabric:overlays");
        if entries.is_empty() {
            object.remove("overlays");
        } else {
            object.insert("overlays".into(), json!({"entries": entries}));
        }
    }
    files.insert("pack.mcmeta".into(), pretty(&metadata));
    files.retain(|path, _| {
        conditional
            .iter()
            .filter(|directory| path.starts_with(&format!("{directory}/")))
            .max_by_key(|directory| directory.len())
            .is_none_or(|directory| selected.contains(directory))
    });
    Ok((files, skipped.into_iter().collect()))
}

fn validate_tectonic_overlay_directory(directory: &str) -> Result<(), String> {
    crate::resourcepacks::check_path(directory)
        .map_err(|error| format!("Tectonic overlay directory: {error}"))?;
    if !is_inside(Path::new(directory)) {
        return Err(format!(
            "Tectonic overlay directory is not relative: {directory:?}"
        ));
    }
    Ok(())
}

fn tectonic_condition(
    condition: &Value,
    config: Option<&Value>,
    loaded_mods: &BTreeSet<String>,
) -> Option<bool> {
    let kind = condition
        .get("type")
        .or_else(|| condition.get("condition"))
        .and_then(Value::as_str)?;
    let loaded = |id: &str| loaded_mods.contains(&id.to_ascii_lowercase());
    match kind {
        "neoforge:mod_loaded" => condition.get("modid").and_then(Value::as_str).map(loaded),
        "fabric:all_mods_loaded" => condition
            .get("values")
            .and_then(Value::as_array)
            .and_then(|values| values.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
            .map(|values| values.iter().all(|id| loaded(id))),
        "fabric:any_mods_loaded" => condition
            .get("values")
            .and_then(Value::as_array)
            .and_then(|values| values.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
            .map(|values| values.iter().any(|id| loaded(id))),
        "tectonic:config" => condition
            .get("key")
            .and_then(Value::as_str)
            .map(|key| tectonic_config_flag(config, key)),
        "neoforge:and" | "fabric:and" => condition
            .get("values")
            .and_then(Value::as_array)
            .and_then(|values| all_tectonic_conditions(values, config, loaded_mods)),
        "neoforge:or" | "fabric:or" => condition
            .get("values")
            .and_then(Value::as_array)
            .and_then(|values| any_tectonic_conditions(values, config, loaded_mods)),
        "neoforge:not" | "fabric:not" => condition
            .get("value")
            .and_then(|value| tectonic_condition(value, config, loaded_mods))
            .map(|value| !value),
        _ => None,
    }
}

fn all_tectonic_conditions(
    conditions: &[Value],
    config: Option<&Value>,
    loaded_mods: &BTreeSet<String>,
) -> Option<bool> {
    let mut unsupported = false;
    let mut all = true;
    for condition in conditions {
        match tectonic_condition(condition, config, loaded_mods) {
            Some(false) => all = false,
            Some(true) => {}
            None => unsupported = true,
        }
    }
    (!unsupported).then_some(all)
}

fn any_tectonic_conditions(
    conditions: &[Value],
    config: Option<&Value>,
    loaded_mods: &BTreeSet<String>,
) -> Option<bool> {
    let mut unsupported = false;
    let mut any = false;
    for condition in conditions {
        match tectonic_condition(condition, config, loaded_mods) {
            Some(true) => any = true,
            Some(false) => {}
            None => unsupported = true,
        }
    }
    (!unsupported).then_some(any)
}

fn tectonic_config_flag(config: Option<&Value>, key: &str) -> bool {
    fn find(value: &Value, key: &str) -> Option<bool> {
        match value {
            Value::Object(object) => object
                .get(key)
                .and_then(Value::as_bool)
                .or_else(|| object.values().find_map(|value| find(value, key))),
            Value::Array(values) => values.iter().find_map(|value| find(value, key)),
            _ => None,
        }
    }
    if let Some(value) = config.and_then(|config| find(config, key)) {
        return value;
    }
    match key {
        "no_carvers" => config
            .and_then(|value| value.get("caves"))
            .and_then(|value| value.get("carvers_enabled"))
            .and_then(Value::as_bool)
            .is_some_and(|enabled| !enabled),
        _ => false,
    }
}

fn upgrade_files_into(
    files: BTreeMap<String, Vec<u8>>,
    out: &Path,
    config: Option<&Value>,
) -> Result<Report, String> {
    let (upgraded, report) = upgrade_pack_with_config(&files, config);
    if report.unsupported_tectonic_config
        && let Some(issue) = report
            .unknown
            .keys()
            .find(|what| what.starts_with("Tectonic config"))
    {
        return Err(format!(
            "cannot upgrade Tectonic density functions: {issue}"
        ));
    }
    write_pack(upgraded, out)?;
    Ok(report)
}

fn ensure_out_absent(out: &Path) -> Result<(), String> {
    if out.exists() {
        Err(format!("{} already exists", out.display()))
    } else {
        Ok(())
    }
}

/// The pack at `input` as it is into the folder `out`, which must not exist yet: a pack already in
/// 26.3's formats.
pub fn copy_into(input: &Path, out: &Path) -> Result<(), String> {
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    write_pack(read_pack(input)?, out)
}

fn write_pack(files: BTreeMap<String, Vec<u8>>, out: &Path) -> Result<(), String> {
    for (path, bytes) in files {
        if !is_inside(Path::new(&path)) {
            return Err(format!("{path}: leaves {}", out.display()));
        }
        let target = out.join(&path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&target, bytes).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(())
}

/// Whether `path` is a plain relative path: no root, drive, `.` or `..`.
fn is_inside(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

impl Report {
    /// The report as lines for the terminal.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .upgraded
            .iter()
            .map(|(r, n)| format!("upgraded {n} {r}"))
            .collect();
        if !self.added.is_empty() {
            lines.push(format!(
                "added {} shared density functions",
                self.added.len()
            ));
        }
        lines.extend(
            self.lossy
                .iter()
                .map(|(w, n)| format!("not faithful ({n}x): {w}")),
        );
        lines.extend(
            self.unknown
                .iter()
                .map(|(w, n)| format!("left as it is ({n}x): {w}")),
        );
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(path: &str, v: Value) -> (Value, Report) {
        let files = BTreeMap::from([(path.to_owned(), serde_json::to_vec(&v).unwrap())]);
        let (out, report) = upgrade_pack(&files);
        let (_, bytes) = out
            .into_iter()
            .find(|(p, _)| !p.contains("/upgraded/"))
            .unwrap();
        (serde_json::from_slice(&bytes).unwrap(), report)
    }

    #[test]
    fn noise_keeps_the_octaves_and_finds_the_parity_amplitude() {
        let (v, _) = up(
            "data/x/worldgen/noise/n.json",
            json!({"firstOctave": -7, "amplitudes": [1.0, 2.0, 1.0, 0.0, 0.0, 0.0]}),
        );
        // Vanilla 26.3's minecraft:ridge, which 26.2 wrote as above.
        assert_eq!(
            v,
            json!({"base_amplitude": 0.9147152149950137, "base_octave": -7, "octave_count": 6,
                "amplitude_modifiers": [1.0, 2.0, 1.0, 0.0, 0.0, 0.0]})
        );
        let (v, _) = up(
            "data/x/worldgen/noise/n.json",
            json!({"firstOctave": -3, "amplitudes": [1.0]}),
        );
        // Vanilla 26.3's minecraft:aquifer_barrier.
        assert_eq!(
            v,
            json!({"base_amplitude": 0.955388882960065, "base_octave": -3})
        );
    }

    #[test]
    fn a_noise_with_no_octaves_becomes_one_muted_octave() {
        // How a void pack turns off vanilla's iceberg noises. The game's reader
        // has a test for this form (`decode_noise`).
        let (v, report) = up(
            "data/x/worldgen/noise/n.json",
            json!({"firstOctave": -1000, "amplitudes": []}),
        );
        assert_eq!(v, json!({"base_octave": 0, "amplitude_modifiers": [0.0]}));
        assert!(report.lossy.is_empty(), "{:?}", report.lossy);
    }

    #[test]
    fn a_spline_without_its_spline_is_ported_not_a_panic() {
        // A cache over a spline function the pack left without its "spline" field.
        let (v, _) = up(
            "data/x/worldgen/density_function/f.json",
            json!({"type": "minecraft:flat_cache", "argument": {"type": "minecraft:spline"}}),
        );
        assert!(v.is_object(), "{v}");
    }

    #[test]
    fn density_arguments_and_removed_types() {
        let (v, _) = up(
            "data/x/worldgen/density_function/f.json",
            json!({"type": "minecraft:add", "argument1": {"type": "minecraft:constant", "argument": 2.0},
                "argument2": {"type": "minecraft:abs", "argument": {"type": "minecraft:y_clamped_gradient",
                    "from_y": -64, "to_y": 320, "from_value": 1.5, "to_value": -1.5}}}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:add", "left": 2.0, "right": {"type": "minecraft:abs",
                "input": {"type": "minecraft:gradient", "axis": "y", "from_coordinate": -64,
                    "to_coordinate": 320, "from_value": 1.5, "to_value": -1.5}}})
        );
        let (v, _) = up(
            "data/x/worldgen/density_function/f.json",
            json!({"type": "minecraft:shifted_noise", "noise": "minecraft:erosion",
                "shift_x": "minecraft:shift_x", "shift_y": 0.0, "shift_z": "minecraft:shift_z",
                "xz_scale": 0.25, "y_scale": 0.0}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:noise", "noise": "minecraft:erosion", "shift_x": "minecraft:shift_x",
                "shift_z": "minecraft:shift_z", "xz_scale": 0.25, "y_scale": 0.0})
        );
    }

    #[test]
    fn density_add_keeps_operands_when_input_is_already_in_target_format() {
        let target = json!({
            "type": "minecraft:add",
            "left": 1,
            "right": 2
        });
        let (v, _) = up("data/x/worldgen/density_function/f.json", target.clone());
        assert_eq!(v, target);
    }

    #[test]
    fn weird_scaled_samplers_become_vanilla_s_interval_select() {
        // 1.21.1's spaghetti caves: the noise sampled at 1/s and scaled by s,
        // s picked from the rarity input (26.3's overworld/caves/entrances).
        let n = |s: f64| {
            json!({"type": "minecraft:mul", "left": {"type": "minecraft:noise",
            "noise": "minecraft:spaghetti_3d_1", "xz_scale": 1.0 / s, "y_scale": 1.0 / s}, "right": s})
        };
        let (v, r) = up(
            "data/x/worldgen/density_function/f.json",
            json!({"type": "minecraft:weird_scaled_sampler", "rarity_value_mapper": "type_1",
                "noise": "minecraft:spaghetti_3d_1", "input": {"type": "minecraft:cache_once",
                    "argument": "x:rarity"}}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:abs", "input": {"type": "minecraft:interval_select",
                "input": {"type": "minecraft:cache", "input": "x:rarity"},
                "thresholds": [-0.5, 0.0, 0.5], "functions": [n(0.75), n(1.0), n(1.5), n(2.0)]}})
        );
        assert!(r.unknown.is_empty(), "{:?}", r.unknown);
        let (v, _) = up(
            "data/x/worldgen/density_function/g.json",
            json!({"type": "minecraft:weird_scaled_sampler", "rarity_value_mapper": "type_2",
                "noise": "minecraft:spaghetti_3d_1", "input": 0.0}),
        );
        assert_eq!(v["input"]["thresholds"], json!([-0.75, -0.5, 0.5, 0.75]));
        assert_eq!(
            v["input"]["functions"],
            json!([n(0.5), n(0.75), n(1.0), n(2.0), n(3.0)])
        );
    }

    #[test]
    fn flat_cache_slices_at_y_zero_only_what_depends_on_y() {
        let flat = |argument: Value| {
            up(
                "data/x/worldgen/density_function/f.json",
                json!({"type": "minecraft:flat_cache", "argument": argument}),
            )
            .0
        };
        let n = json!({"type": "minecraft:noise", "noise": "x:n", "xz_scale": 1.0, "y_scale": 0.0});
        assert_eq!(
            flat(n.clone()),
            json!({"type": "minecraft:cache", "input": n})
        );
        let y = json!({"type": "minecraft:mul", "argument1": "minecraft:y", "argument2": 2.0});
        assert_eq!(
            flat(y),
            json!({"type": "minecraft:cache", "input": {"type": "minecraft:slice", "axis": "y",
                "coordinate": 0, "input": {"type": "minecraft:mul", "left": "minecraft:y", "right": 2.0}}})
        );
    }

    #[test]
    fn interpolation_cell_comes_from_the_settings() {
        let settings = json!({"noise": {"min_y": 0, "height": 128, "size_horizontal": 2, "size_vertical": 1},
            "noise_router": {}, "surface_rule": {"type": "minecraft:sequence", "sequence": []},
            "default_block": {"Name": "minecraft:stone"}, "default_fluid": {"Name": "minecraft:water",
                "Properties": {"level": "0"}}, "aquifers_enabled": false, "ore_veins_enabled": false,
            "sea_level": 32, "disable_mob_generation": false, "legacy_random_source": false,
            "spawn_target": []});
        let files = BTreeMap::from([
            (
                "data/x/worldgen/noise_settings/s.json".to_owned(),
                serde_json::to_vec(&settings).unwrap(),
            ),
            (
                "data/x/worldgen/density_function/f.json".to_owned(),
                serde_json::to_vec(&json!({"type": "minecraft:interpolated", "argument": 1.0}))
                    .unwrap(),
            ),
        ]);
        let (out, _) = upgrade_pack(&files);
        let f: Value =
            serde_json::from_slice(&out["data/x/worldgen/density_function/f.json"]).unwrap();
        assert_eq!(
            f,
            json!({"type": "minecraft:interpolated", "cell_size_xz": 8, "cell_size_y": 4, "input": 1.0})
        );
        let s: Value =
            serde_json::from_slice(&out["data/x/worldgen/noise_settings/s.json"]).unwrap();
        assert_eq!(s["noise"], json!({"min_y": 0, "height": 128}));
        assert_eq!(
            s["default_fluid"],
            json!({"id": "minecraft:water", "properties": {"level": "0"}})
        );
        assert_eq!(s["default_block"], json!("minecraft:stone"));
        assert!(s.get("aquifers").is_none());
        assert_eq!(
            s["noise_router"]["final_density"]["right"],
            json!({"type": "minecraft:beardifier"})
        );
    }

    #[test]
    fn overlay_interpolation_uses_inherited_noise_settings() {
        let settings = json!({
            "noise": {"size_horizontal": 2, "size_vertical": 1},
            "noise_router": {"final_density": "x:f"},
            "surface_rule": {"type": "minecraft:sequence", "sequence": []}
        });
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"overlays":{"entries":[{"directory":"overlay","formats":[121,121]}]}}"#.to_vec(),
            ),
            (
                "data/x/worldgen/noise_settings/s.json".to_owned(),
                serde_json::to_vec(&settings).unwrap(),
            ),
            (
                "data/x/worldgen/density_function/f.json".to_owned(),
                serde_json::to_vec(&json!({"type": "minecraft:constant", "argument": 0.0}))
                    .unwrap(),
            ),
            (
                "overlay/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121}}"#.to_vec(),
            ),
            (
                "overlay/data/x/worldgen/density_function/f.json".to_owned(),
                serde_json::to_vec(&json!({"type": "minecraft:interpolated",
                    "argument": {"type": "minecraft:constant", "argument": 1.0}}))
                    .unwrap(),
            ),
        ]);
        let (out, _) = upgrade_pack(&files);
        let overlay_function: Value =
            serde_json::from_slice(&out["overlay/data/x/worldgen/density_function/f.json"])
                .unwrap();
        assert_eq!(
            overlay_function,
            json!({"type": "minecraft:interpolated", "cell_size_xz": 8,
                "cell_size_y": 4, "input": 1.0})
        );
    }

    #[test]
    fn overlay_surface_rule_uses_active_siblings_not_inactive_ones() {
        let rule = json!({"type": "minecraft:condition",
            "if_true": {"type": "minecraft:biome", "biome_is": ["x:b", "x:inactive"]},
            "then_run": {"type": "minecraft:block", "result_state": {"Name": "minecraft:dirt"}}});
        let settings = json!({"noise": {"size_horizontal": 1, "size_vertical": 2},
            "noise_router": {}, "surface_rule": rule});
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"overlays":{"entries":[{"directory":"biomes","formats":[121,121]},{"directory":"surface","formats":[121,121]},{"directory":"inactive","formats":[48,48]}]}}"#.to_vec(),
            ),
            (
                "biomes/data/x/worldgen/biome/b.json".to_owned(),
                b"{}".to_vec(),
            ),
            (
                "surface/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121}}"#.to_vec(),
            ),
            (
                "surface/data/x/worldgen/noise_settings/s.json".to_owned(),
                serde_json::to_vec(&settings).unwrap(),
            ),
            (
                "inactive/data/x/worldgen/biome/inactive.json".to_owned(),
                b"{}".to_vec(),
            ),
        ]);
        let (out, report) = upgrade_pack(&files);
        let material_rule: Value = serde_json::from_slice(
            &out["surface/data/x/worldgen/material_rule/s/upgraded/material_rule.json"],
        )
        .unwrap();
        assert_eq!(material_rule["if_true"]["biome_is"], json!(["x:b"]));
        assert_eq!(
            report.lossy.get("surface rule: biomes nothing defines"),
            Some(&1)
        );
        assert!(report.unknown.contains_key(
            "format overlay \"inactive\" does not include target data pack format 121"
        ));
    }

    #[test]
    fn root_noise_references_keep_a_resource_defined_by_an_active_overlay() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"overlays":{"entries":[{"directory":"noise","formats":[121,121]}]}}"#.to_vec(),
            ),
            (
                "data/x/worldgen/density_function/f.json".to_owned(),
                br#"{"type":"minecraft:shifted_noise","noise":"tectonic:parameter/continentalness","shift_x":0.0,"shift_y":0.0,"shift_z":0.0,"xz_scale":1.0,"y_scale":1.0}"#.to_vec(),
            ),
            (
                "noise/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121}}"#.to_vec(),
            ),
            (
                "noise/data/tectonic/worldgen/noise/parameter/continentalness.json".to_owned(),
                br#"{"firstOctave":-2,"amplitudes":[1.0]}"#.to_vec(),
            ),
        ]);
        let (out, _) = upgrade_pack(&files);
        let density: Value =
            serde_json::from_slice(&out["data/x/worldgen/density_function/f.json"]).unwrap();
        assert_eq!(density["noise"], "tectonic:parameter/continentalness");
    }

    #[test]
    fn active_nested_overlay_survives_an_inactive_parent_overlay() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"overlays":{"entries":[{"directory":"outer/inner","formats":[1,999]}]},"neoforge:overlays":{"entries":[
                    {"directory":"outer","neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"missing"}]}
                ]}}"#.to_vec(),
            ),
            ("outer/parent.json".to_owned(), b"true".to_vec()),
            ("outer/inner/child.json".to_owned(), b"true".to_vec()),
        ]);
        let (selected, _) = tectonic_overlay_selection(files, None, &BTreeSet::new()).unwrap();
        assert!(!selected.contains_key("outer/parent.json"));
        assert!(selected.contains_key("outer/inner/child.json"));
    }

    #[test]
    fn unsupported_condition_stays_inactive_under_negation() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"fabric:overlays":{"entries":[
                    {"directory":"unknown","condition":{"condition":"fabric:not","value":{"condition":"fabric:and","values":[
                        {"condition":"fabric:any_mods_loaded","values":["missing"]},{"condition":"fabric:unknown"}
                    ]}}}
                ]}}"#.to_vec(),
            ),
            ("unknown/marker.json".to_owned(), b"true".to_vec()),
        ]);
        let (selected, skipped) =
            tectonic_overlay_selection(files, None, &BTreeSet::new()).unwrap();
        assert!(!selected.contains_key("unknown/marker.json"));
        assert!(!skipped.is_empty());
    }

    /// A world pack's 1.21.1 `lithostitched:weighted_selector` (Regions
    /// Unexplored's tree groups) comes out as 26.3's weighted selector.
    #[test]
    fn world_pack_weighted_selectors_are_vanillas() {
        let old = json!({"type": "lithostitched:weighted_selector", "config": {"features": [
            {"data": {"feature": "ru:tree/oak", "placement": []}, "weight": 2},
            {"feature": "ru:tree/big_oak", "placement": []}]}});
        let new = features::feature(&old, &mut Report::default());
        assert_eq!(new["type"], "minecraft:weighted_random_selector");
        assert_eq!(new["features"][0]["weight"], 2);
        assert_eq!(
            new["features"][1],
            json!({"data": {"feature": "ru:tree/big_oak", "placement": []}, "weight": 1})
        );
    }

    #[test]
    fn surface_rules_drop_biomes_nothing_defines() {
        // 1.21.1 read `biome_is` as keys, so a name nothing defines (Terralith's
        // "comment" biome) never matched; 26.3 resolves them and refuses the pack.
        let rule = json!({"type": "minecraft:condition", "if_true": {"type": "minecraft:biome",
            "biome_is": ["x:b", "x:comment_not_a_biome", "y:other_mods", "minecraft:plains"]},
            "then_run": {"type": "minecraft:block", "result_state": {"Name": "minecraft:dirt"}}});
        let settings = json!({"noise": {"min_y": -64, "height": 384, "size_horizontal": 1,
            "size_vertical": 2}, "noise_router": {}, "surface_rule": rule});
        let files = BTreeMap::from([
            (
                "data/x/worldgen/noise_settings/s.json".to_owned(),
                serde_json::to_vec(&settings).unwrap(),
            ),
            ("data/x/worldgen/biome/b.json".to_owned(), b"{}".to_vec()),
        ]);
        let (out, r) = upgrade_pack(&files);
        let rule: Value = serde_json::from_slice(
            &out["data/x/worldgen/material_rule/s/upgraded/material_rule.json"],
        )
        .unwrap();
        assert_eq!(
            rule["if_true"]["biome_is"],
            json!(["x:b", "minecraft:plains"])
        );
        assert_eq!(
            r.lossy.get("surface rule: biomes nothing defines"),
            Some(&1)
        );
    }

    #[test]
    fn settings_move_aquifers_veins_and_spawn_target() {
        let settings = json!({"noise": {"min_y": -64, "height": 384, "size_horizontal": 1, "size_vertical": 2},
            "noise_router": {"barrier": 1.0, "fluid_level_floodedness": 2.0, "fluid_level_spread": 3.0,
                "lava": 4.0, "temperature": "x:t", "vegetation": "x:v", "continents": "x:c",
                "erosion": "x:e", "depth": "x:d", "ridges": "x:r", "final_density": "x:f",
                "preliminary_surface_level": {"type": "minecraft:constant", "argument": 64.0},
                "vein_toggle": 0.5, "vein_ridged": -1.0, "vein_gap": 0.0},
            "surface_rule": {"type": "minecraft:block", "result_state": {"Name": "minecraft:dirt"}},
            "default_block": {"Name": "minecraft:stone"}, "default_fluid": {"Name": "minecraft:water"},
            "aquifers_enabled": true, "ore_veins_enabled": true, "sea_level": 63,
            "disable_mob_generation": false, "legacy_random_source": false,
            "spawn_target": [{"temperature": [-1, 1], "humidity": [-1, 1], "continentalness": [-0.11, 1],
                "erosion": [-1, 1], "weirdness": [-1, -0.16], "depth": 0, "offset": 0}]});
        let files = BTreeMap::from([(
            "data/x/worldgen/noise_settings/s.json".to_owned(),
            serde_json::to_vec(&settings).unwrap(),
        )]);
        let (out, _) = upgrade_pack(&files);
        let read = |p: &str| -> Value { serde_json::from_slice(&out[p]).unwrap() };
        let s = read("data/x/worldgen/noise_settings/s.json");
        assert_eq!(s["material_rule"], json!("x:s/upgraded/material_rule"));
        let rule = read("data/x/worldgen/material_rule/s/upgraded/material_rule.json");
        let aquifers = &s["aquifers"];
        assert_eq!(aquifers["barrier"], json!(1.0));
        assert_eq!(
            aquifers["surface_level"],
            json!("x:s/upgraded/preliminary_surface_level")
        );
        assert_eq!(aquifers["exclusion"]["left"]["right"], json!("x:e"));
        let rules = rule["sequence"].as_array().unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0]["type"], json!("minecraft:ore_vein"));
        assert_eq!(
            rules[2],
            json!({"type": "minecraft:block", "result_state": "minecraft:dirt"})
        );
        assert_eq!(
            s["spawn_target"],
            json!([{"x:t": [-1, 1], "x:v": [-1, 1], "x:c": [-0.11, 1], "x:e": [-1, 1], "x:r": [-1, -0.16]}])
        );
        assert_eq!(
            s["noise_router"]["chunk_surface_level"],
            json!({"type": "minecraft:interpolated", "cell_size_xz": 16, "cell_size_y": 1,
                "input": "x:s/upgraded/preliminary_surface_level"})
        );
    }

    #[test]
    fn features_lose_their_config_and_placements_their_spread() {
        let (v, _) = up(
            "data/x/worldgen/configured_feature/f.json",
            json!({"type": "minecraft:disk", "config": {"state_provider": {"type":
                "minecraft:simple_state_provider", "state": {"Name": "minecraft:clay"}}, "radius": 2}}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:disk", "state_provider": {"id": "minecraft:clay"}, "radius": 2})
        );
        let (v, _) = up(
            "data/x/worldgen/placed_feature/p.json",
            json!({"feature": "x:f", "placement": [{"type": "minecraft:random_offset",
                "xz_spread": 0, "y_spread": -1}]}),
        );
        assert_eq!(
            v,
            json!({"feature": "x:f", "placement": [{"type": "minecraft:offset", "x": 0, "y": -1, "z": 0}]})
        );
    }

    #[test]
    fn random_patches_become_a_counted_offset_placement() {
        // 1.21.1's random_patch (and flower) tries its placed feature around
        // the origin; 26.3 spells that as count + trapezoid offset modifiers.
        let trap =
            |n: i64| json!({"type": "minecraft:trapezoid", "min": -n, "max": n, "plateau": 0});
        let (v, r) = up(
            "data/x/worldgen/configured_feature/f.json",
            json!({"type": "minecraft:flower", "config": {"tries": 64, "xz_spread": 6, "y_spread": 2,
                "feature": {"feature": {"type": "minecraft:simple_block", "config": {"to_place": {
                    "type": "minecraft:simple_state_provider", "state": {"Name": "minecraft:poppy"}}}},
                "placement": [{"type": "minecraft:block_predicate_filter", "predicate": {
                    "type": "minecraft:matching_blocks", "blocks": "minecraft:air"}}]}}}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:simple_random_selector", "features": [{
                "feature": {"type": "minecraft:simple_block", "to_place": {"id": "minecraft:poppy"}},
                "placement": [{"type": "minecraft:count", "count": 64},
                    {"type": "minecraft:offset", "x": trap(6), "y": trap(2), "z": trap(6)},
                    {"type": "minecraft:block_predicate_filter", "predicate": {
                        "type": "minecraft:matching_blocks", "blocks": "minecraft:air"}}]}]})
        );
        assert!(r.unknown.is_empty(), "{:?}", r.unknown);
        // A patch of a placed feature by id, with the default spread.
        let (v, _) = up(
            "data/x/worldgen/configured_feature/g.json",
            json!({"type": "minecraft:random_patch", "config": {"feature": "x:grass"}}),
        );
        assert_eq!(
            v,
            json!({"type": "minecraft:simple_random_selector", "features": [{
                "feature": {"type": "minecraft:simple_random_selector", "features": ["x:grass"]},
                "placement": [{"type": "minecraft:count", "count": 128},
                    {"type": "minecraft:offset", "x": trap(7), "y": trap(3), "z": trap(7)}]}]})
        );
    }

    #[test]
    fn biome_effects_of_1_21_1_become_attributes_and_carvers_a_list() {
        // A 1.21.1 biome: the air carvers by step, and sky, fog, music and
        // sounds among its effects, colours as integers.
        let (v, r) = up(
            "data/x/worldgen/biome/b.json",
            json!({"temperature": 0.7, "downfall": 0.8, "has_precipitation": true,
                "carvers": {"air": ["minecraft:cave", "minecraft:canyon"]},
                "effects": {"sky_color": 7972607, "fog_color": 12638463, "water_color": 9614049,
                    "water_fog_color": 329011, "grass_color": 10400481, "foliage_color": 8177813,
                    "grass_color_modifier": "dark_forest",
                    "mood_sound": {"block_search_extent": 8, "offset": 2.0,
                        "sound": "minecraft:ambient.cave", "tick_delay": 6000},
                    "ambient_sound": "minecraft:ambient.crimson_forest.loop",
                    "additions_sound": {"sound": "minecraft:ambient.crimson_forest.additions",
                        "tick_chance": 0.0111},
                    "particle": {"options": {"type": "minecraft:white_ash"}, "probability": 0.1},
                    "music": {"sound": "minecraft:music.overworld.forest", "min_delay": 12000,
                        "max_delay": 24000, "replace_current_music": false}},
                "features": []}),
        );
        assert_eq!(v["carvers"], json!(["minecraft:cave", "minecraft:canyon"]));
        assert_eq!(
            v["effects"],
            json!({"water_color": "#92b2e1", "grass_color": "#9eb2e1", "foliage_color": "#7cc895",
                "grass_color_modifier": "dark_forest"})
        );
        let a = &v["attributes"];
        assert_eq!(a["minecraft:visual/sky_color"], json!("#79a6ff"));
        assert_eq!(a["minecraft:visual/fog_color"], json!("#c0d8ff"));
        assert_eq!(a["minecraft:visual/water_fog_color"], json!("#050533"));
        assert_eq!(
            a["minecraft:audio/background_music"],
            json!({"default": {"sound": "minecraft:music.overworld.forest", "min_delay": 12000,
                "max_delay": 24000}})
        );
        assert_eq!(
            a["minecraft:audio/ambient_sounds"],
            json!({"mood": {"block_search_extent": 8, "offset": 2.0,
                    "sound": "minecraft:ambient.cave", "tick_delay": 6000},
                "loop": "minecraft:ambient.crimson_forest.loop",
                "additions": {"sound": "minecraft:ambient.crimson_forest.additions", "tick_chance": 0.0111}})
        );
        assert_eq!(
            a["minecraft:visual/ambient_particles"],
            json!({"modifier": "append", "argument": [{"particle": {"type": "minecraft:white_ash"},
                "probability": 0.1}]})
        );
        assert!(r.lossy.is_empty(), "{:?}", r.lossy);
    }

    #[test]
    fn biome_spawns_become_attributes() {
        let (v, _) = up(
            "data/x/worldgen/biome/b.json",
            json!({"spawners": {"monster": [{"type": "minecraft:zombie", "minCount": 4, "maxCount": 4,
                "weight": 95}], "ambient": []}, "spawn_costs": {}, "creature_spawn_probability": 0.07,
                "attributes": {"minecraft:visual/sky_color": "#78a7ff"}}),
        );
        assert_eq!(
            v["attributes"]["minecraft:gameplay/natural_mob_spawns"],
            json!({"modifier": "overlay", "argument": {"spawn_costs": {}, "spawns_by_category": {
                "monster": [{"type": "minecraft:zombie", "count": 4, "weight": 95}], "ambient": []}}})
        );
        assert_eq!(
            v["attributes"]["minecraft:gameplay/creature_world_gen_spawn_probability"],
            json!(0.07)
        );
        assert!(v.get("spawners").is_none());
    }

    #[test]
    fn entries_outside_the_pack_are_refused() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("upgrade-escape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (i, name) in ["../escape.txt", "data/../../escape.txt", "/escape.txt"]
            .into_iter()
            .enumerate()
        {
            let zip_path = dir.join(format!("p{i}.zip"));
            let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
            for (file, bytes) in [("pack.mcmeta", &b"{}"[..]), (name, b"x")] {
                zip.start_file(file, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
            let out = dir.join(format!("out{i}/datapacks/p-26.3"));
            let err = upgrade_into(&zip_path, &out).unwrap_err();
            assert!(err.contains("leaves the pack"), "{name}: {err}");
            assert!(!out.exists(), "{name}");
        }
        assert!(!dir.join("escape.txt").exists());
        assert!(is_inside(Path::new("data/x/worldgen/biome/b.json")));
        assert!(!is_inside(Path::new("data/../x.json")));
        assert!(!is_inside(Path::new("")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upgrades_only_the_selected_resourcepack_inside_a_jar() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("upgrade-resourcepack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("tectonic.jar");
        let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let entries: [(&str, &[u8]); 7] = [
            ("pack.mcmeta", br#"{"pack":{"pack_format":15}}"#),
            ("data/root/ignored.json", b"{}"),
            (
                "resourcepacks/tectonic/pack.mcmeta",
                br#"{"pack":{"pack_format":15},"overlays":{"entries":[{"directory":"overlay.26_2","formats":[107,999]}]}}"#,
            ),
            (
                "resourcepacks/tectonic/data/tectonic/worldgen/density_function/test.json",
                br#"{"type":"minecraft:invert","argument":{"type":"minecraft:constant","argument":2}}"#,
            ),
            (
                "resourcepacks/tectonic/overlay.26_2/pack.mcmeta",
                br#"{"pack":{"pack_format":107}}"#,
            ),
            (
                "resourcepacks/tectonic/overlay.26_2/data/tectonic/worldgen/density_function/test.json",
                br#"{"type":"tectonic:config_constant","key":"min_y"}"#,
            ),
            ("resourcepacks/other/pack.mcmeta", br#"{"pack":{"pack_format":15}}"#),
        ];
        for (name, bytes) in entries {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();

        let out = dir.join("upgraded");
        let config = json!({"global_terrain": {"min_y": -80}});
        upgrade_resourcepack_into_with_config(&jar, "tectonic", &out, Some(&config)).unwrap();
        let density: Value = serde_json::from_slice(
            &fs::read(out.join("data/tectonic/worldgen/density_function/test.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(density["type"], "minecraft:reciprocal");
        assert!(out.join("overlay.26_2/pack.mcmeta").is_file());
        assert!(
            out.join("overlay.26_2/data/tectonic/worldgen/density_function/test.json")
                .is_file()
        );
        let overlay_density: Value = serde_json::from_slice(
            &fs::read(out.join("overlay.26_2/data/tectonic/worldgen/density_function/test.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(overlay_density, json!(-80));
        let metadata: Value =
            serde_json::from_slice(&fs::read(out.join("pack.mcmeta")).unwrap()).unwrap();
        assert_eq!(metadata["overlays"]["entries"][0]["min_format"], json!(107));
        assert_eq!(metadata["overlays"]["entries"][0]["max_format"], json!(999));
        assert!(!out.join("data/root/ignored.json").exists());
        assert!(!out.join("resourcepacks/other/pack.mcmeta").exists());
        assert!(read_resourcepack(&jar, "../tectonic").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn folder_resourcepack_selection_rejects_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = std::env::temp_dir().join(format!(
            "upgrade-resourcepack-symlink-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let mod_folder = dir.join("mod");
        let resourcepacks = mod_folder.join("resourcepacks");
        let outside = dir.join("outside");
        fs::create_dir_all(&resourcepacks).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(
            outside.join("pack.mcmeta"),
            br#"{"pack":{"pack_format":48}}"#,
        )
        .unwrap();
        symlink(&outside, resourcepacks.join("tectonic")).unwrap();

        let error = read_resourcepack(&mod_folder, "tectonic").unwrap_err();
        assert!(error.contains("symbolic links are not allowed"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tectonic_config_density_functions_become_vanilla_data() {
        let files = BTreeMap::from([(
            "data/tectonic/worldgen/density_function/configured.json".to_owned(),
            serde_json::to_vec(&json!({"type": "tectonic:config_clamp",
                "input": {"type": "tectonic:config_noise", "noise": "tectonic:parameter/continentalness",
                    "key": "continents", "shift_x": "minecraft:shift_x", "shift_z": "minecraft:shift_z"},
                "min": {"type": "tectonic:config_constant", "key": "cheese_enabled"},
                "max": {"type": "tectonic:invert", "argument":
                    {"type": "tectonic:config_constant", "key": "min_y"}}}))
                .unwrap(),
        )]);
        let config = json!({
            "caves": {"cheese_enabled": false},
            "global_terrain": {"min_y": -96},
            "continents": {"continents_scale": 0.5}
        });
        let (out, report) = upgrade_pack_with_config(&files, Some(&config));
        let density: Value =
            serde_json::from_slice(&out["data/tectonic/worldgen/density_function/configured.json"])
                .unwrap();
        assert_eq!(
            density,
            json!({"type": "minecraft:clamp",
            "input": {"type": "minecraft:noise", "noise": "minecraft:continentalness",
                "shift_x": "minecraft:shift_x", "shift_z": "minecraft:shift_z",
                "xz_scale": 0.5, "y_scale": 0}, "min": 0,
            "max": {"type": "minecraft:reciprocal", "input": -96}})
        );
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);
    }

    #[test]
    fn reports_overlay_whose_format_range_excludes_upgrade_target() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":48},"overlays":{"entries":[{"directory":"legacy","formats":[48,48]}]}}"#.to_vec(),
            ),
            (
                "legacy/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":48}}"#.to_vec(),
            ),
            (
                "legacy/data/tectonic/worldgen/density_function/configured.json".to_owned(),
                serde_json::to_vec(&json!({"type": "tectonic:config_constant", "key": "min_y"}))
                    .unwrap(),
            ),
        ]);
        let (out, report) = upgrade_pack_with_config(&files, None);
        let meta: Value = serde_json::from_slice(&out["pack.mcmeta"]).unwrap();
        assert_eq!(meta["overlays"]["entries"][0]["formats"], json!([48, 48]));
        assert_eq!(meta["overlays"]["entries"][0]["min_format"], json!(48));
        assert_eq!(meta["overlays"]["entries"][0]["max_format"], json!(48));
        assert_eq!(
            report
                .unknown
                .get("format overlay \"legacy\" does not include target data pack format 121"),
            Some(&1)
        );
        let density: Value = serde_json::from_slice(
            &out["legacy/data/tectonic/worldgen/density_function/configured.json"],
        )
        .unwrap();
        assert_eq!(density, json!(-64));
    }

    #[test]
    fn extracts_nested_declared_overlays_before_their_parent() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121},"overlays":{"entries":[{"directory":"outer","formats":[121,121]},{"directory":"outer/inner","formats":[121,121]}]}}"#.to_vec(),
            ),
            (
                "outer/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121}}"#.to_vec(),
            ),
            (
                "outer/inner/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":121}}"#.to_vec(),
            ),
            (
                "outer/inner/data/tectonic/worldgen/density_function/configured.json".to_owned(),
                serde_json::to_vec(&json!({"type": "tectonic:config_constant", "key": "min_y"}))
                    .unwrap(),
            ),
        ]);
        let (out, _) = upgrade_pack(&files);
        let density: Value = serde_json::from_slice(
            &out["outer/inner/data/tectonic/worldgen/density_function/configured.json"],
        )
        .unwrap();
        assert_eq!(density, json!(-64));
    }

    #[test]
    fn custom_pack_noise_references_keep_their_defined_id() {
        let files = BTreeMap::from([
            (
                "data/tectonic/worldgen/noise/parameter/custom.json".to_owned(),
                br#"{"firstOctave":-2,"amplitudes":[1.0]}"#.to_vec(),
            ),
            (
                "data/tectonic/worldgen/density_function/custom.json".to_owned(),
                br#"{"type":"minecraft:shifted_noise","noise":"tectonic:parameter/custom","shift_x":0.0,"shift_y":0.0,"shift_z":0.0,"xz_scale":1.0,"y_scale":1.0}"#.to_vec(),
            ),
        ]);
        let (out, report) = upgrade_pack(&files);
        let density: Value =
            serde_json::from_slice(&out["data/tectonic/worldgen/density_function/custom.json"])
                .unwrap();
        assert_eq!(density["noise"], "tectonic:parameter/custom");
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);

        let files = BTreeMap::from([(
            "data/tectonic/worldgen/density_function/custom.json".to_owned(),
            br#"{"type":"minecraft:shifted_noise","noise":"tectonic:parameter/custom","shift_x":0.0,"shift_y":0.0,"shift_z":0.0,"xz_scale":1.0,"y_scale":1.0}"#.to_vec(),
        )]);
        let (out, report) = upgrade_pack(&files);
        let density: Value =
            serde_json::from_slice(&out["data/tectonic/worldgen/density_function/custom.json"])
                .unwrap();
        assert_eq!(density["noise"], "tectonic:parameter/custom");
        assert!(report.unknown.contains_key(
            "Tectonic parameter noise tectonic:parameter/custom is not a recognized vanilla alias"
        ));
    }

    #[test]
    fn tectonic_runtime_settings_become_named_constant_density_functions() {
        let files = BTreeMap::from([(
            "data/tectonic/worldgen/density_function/configured.json".to_owned(),
            br#"{"type":"tectonic:config_constant","key":"min_y"}"#.to_vec(),
        )]);
        let config = json!({
            "general": {"snow_start_offset": 192},
            "oceans": {"monument_offset": -48}
        });

        let (out, report) = upgrade_pack_with_config(&files, Some(&config));
        assert_eq!(
            serde_json::from_slice::<Value>(
                &out["data/horizon/worldgen/density_function/tectonic/snow_start_offset.json"]
            )
            .unwrap(),
            json!(192)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(
                &out["data/horizon/worldgen/density_function/tectonic/monument_offset.json"]
            )
            .unwrap(),
            json!(-48)
        );
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);
    }

    #[test]
    fn tectonic_overlay_directory_must_be_a_safe_relative_path() {
        let files = BTreeMap::from([(
            "pack.mcmeta".to_owned(),
            br#"{"pack":{"pack_format":15},"fabric:overlays":{"entries":[{"directory":"../outside","condition":{"condition":"fabric:all_mods_loaded","values":["terralith"]}}]}}"#.to_vec(),
        )]);
        let error = tectonic_overlay_selection(files, None, &BTreeSet::new()).unwrap_err();
        assert!(error.contains("unsafe resource-pack path"), "{error}");
    }

    #[test]
    fn tectonic_default_config_values_are_used_when_no_config_is_given() {
        let files = BTreeMap::from([(
            "data/tectonic/worldgen/density_function/configured.json".to_owned(),
            serde_json::to_vec(&json!({"type": "minecraft:add",
                "argument1": {"type": "tectonic:config_constant", "key": "underground_rivers"},
                "argument2": {"type": "tectonic:config_noise", "noise": "tectonic:parameter/continentalness",
                    "key": "continents", "shift_x": 0, "shift_z": 0}}))
                .unwrap(),
        )]);
        let (out, report) = upgrade_pack_with_config(&files, None);
        let density: Value =
            serde_json::from_slice(&out["data/tectonic/worldgen/density_function/configured.json"])
                .unwrap();
        assert_eq!(
            density,
            json!({"type": "minecraft:add", "left": -1,
            "right": {"type": "minecraft:noise", "noise": "minecraft:continentalness",
                "shift_x": 0, "shift_z": 0, "xz_scale": 0.13, "y_scale": 0}})
        );
        assert_eq!(
            serde_json::from_slice::<Value>(
                &out["data/horizon/worldgen/density_function/tectonic/snow_start_offset.json"]
            )
            .unwrap(),
            json!(128)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(
                &out["data/horizon/worldgen/density_function/tectonic/monument_offset.json"]
            )
            .unwrap(),
            json!(-30)
        );
        assert!(report.unknown.is_empty(), "{:?}", report.unknown);
    }

    #[test]
    fn unsupported_tectonic_config_key_stops_before_writing_the_pack() {
        let files = BTreeMap::from([(
            "data/tectonic/worldgen/density_function/configured.json".to_owned(),
            serde_json::to_vec(&json!({"type": "tectonic:config_constant", "key": "unknown"}))
                .unwrap(),
        )]);
        let out =
            std::env::temp_dir().join(format!("upgrade-unknown-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        let err = upgrade_files_into(files, &out, None).unwrap_err();
        assert!(err.contains("unsupported"), "{err}");
        assert!(!out.exists());
    }

    #[test]
    fn unsupported_tectonic_config_in_inactive_overlay_does_not_block_output() {
        let files = BTreeMap::from([
            (
                "pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":48},"overlays":{"entries":[{"directory":"legacy","formats":[48,48]}]}}"#.to_vec(),
            ),
            (
                "legacy/pack.mcmeta".to_owned(),
                br#"{"pack":{"pack_format":48}}"#.to_vec(),
            ),
            (
                "legacy/data/tectonic/worldgen/density_function/configured.json".to_owned(),
                br#"{"type":"tectonic:config_constant","key":"unknown"}"#.to_vec(),
            ),
        ]);
        let out = std::env::temp_dir().join(format!(
            "upgrade-inactive-overlay-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&out);
        let report = upgrade_files_into(files, &out, None).unwrap();
        assert!(!report.unsupported_tectonic_config);
        assert!(
            report
                .unknown
                .contains_key("Tectonic config constant key \"unknown\" is unsupported")
        );
        assert!(
            out.join("legacy/data/tectonic/worldgen/density_function/configured.json")
                .is_file()
        );
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn carvers_move_and_spell_out_their_hard_coded_shape() {
        let files = BTreeMap::from([(
            "data/x/worldgen/configured_carver/c.json".to_owned(),
            serde_json::to_vec(&json!({"type": "minecraft:canyon", "config": {"probability": 0.01,
                "yScale": 3.0, "lava_level": {"above_bottom": 8}, "shape": {"width_smoothness": 3}}}))
            .unwrap(),
        )]);
        let (out, _) = upgrade_pack(&files);
        let v: Value = serde_json::from_slice(&out["data/x/worldgen/carver/c.json"]).unwrap();
        assert_eq!(
            v,
            json!({"type": "minecraft:canyon", "probability": 0.01,
                "shape": {"width_smoothness": 3, "y_scale": 3.0}})
        );
    }

    #[test]
    fn nether_forest_vegetation_becomes_a_spread_simple_block() {
        // 1.21.1's feature tried spread_width² times at nextInt(w) - nextInt(w)
        // (y: spread_height) on nylium; 26.3 writes crimson_forest_vegetation as
        // a simple_block whose placed feature counts, offsets and filters.
        let trap =
            |n: i64| json!({"type": "minecraft:trapezoid", "min": -n, "max": n, "plateau": 0});
        let (v, r) = up(
            "data/x/worldgen/configured_feature/f.json",
            json!({"type": "minecraft:nether_forest_vegetation", "config": {
                "spread_width": 8, "spread_height": 4, "state_provider": {
                    "type": "minecraft:weighted_state_provider", "entries": [
                        {"data": {"Name": "minecraft:crimson_roots"}, "weight": 87}]}}}),
        );
        let tag = |offset: Option<[i64; 3]>, tag: &str| {
            let mut p = json!({"type": "minecraft:matching_block_tag", "tag": tag});
            if let Some(o) = offset {
                p["offset"] = json!(o);
            }
            json!({"type": "minecraft:block_predicate_filter", "predicate": p})
        };
        assert_eq!(
            v,
            json!({"type": "minecraft:simple_random_selector", "features": [{
                "feature": {"type": "minecraft:simple_block", "to_place": {
                    "type": "minecraft:weighted", "entries": [
                        {"data": "minecraft:crimson_roots", "weight": 87}]}},
                "placement": [tag(Some([0, -1, 0]), "minecraft:nylium"),
                    {"type": "minecraft:count", "count": 64},
                    {"type": "minecraft:offset", "x": trap(7), "y": trap(3), "z": trap(7)},
                    tag(None, "minecraft:air")]}]})
        );
        assert!(r.unknown.is_empty(), "{:?}", r.unknown);
    }
}
