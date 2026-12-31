//! Catch definite conflicts between enabled Fabric jars before committing an install.
//! Missing IDs can be provided by nested jars or aliases. Leave those, loader overrides
//! and versions we cannot compare to Fabric Loader.
use super::installed::{checked, FileChange};
use crate::i18n::trf;
use horizon_port_pack::{entry::Budget, zip_intake};
use semver::Version;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Metadata {
    id: String,
    version: String,
    #[serde(default)]
    depends: BTreeMap<String, Requirement>,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    jars: Vec<Nested>,
    environment: Option<String>,
}

#[derive(Deserialize)]
struct Nested {
    file: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Requirement {
    One(String),
    Any(Vec<String>),
}

fn metadata(path: &Path) -> Option<Metadata> {
    let mut jar = zip_intake::open(fs::File::open(path).ok()?).ok()?;
    let info = read_metadata(&mut jar, &mut Budget::new(1 << 20))?;
    (info.environment.as_deref() != Some("server")).then_some(info)
}

fn read_metadata(
    jar: &mut zip_intake::Archive<impl Read + Seek>,
    budget: &mut Budget,
) -> Option<Metadata> {
    let entry = jar.by_name("fabric.mod.json").ok()?;
    let size = entry.size();
    let text = budget.read_text(entry, size, 1 << 20).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

// Only inflate bundled jars on a potential rejection. If discovery is incomplete
// or exceeds the shared budget, let Loader choose the providers itself.
fn alternatives(jars: &[(PathBuf, Metadata)]) -> Option<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    let mut budget = Budget::new(64 << 20);
    for (path, info) in jars {
        ids.extend(info.provides.iter().cloned());
        if !info.jars.is_empty() {
            let mut jar = zip_intake::open(fs::File::open(path).ok()?).ok()?;
            nested_ids(&mut jar, &info.jars, &mut ids, &mut budget, 8)?;
        }
    }
    Some(ids)
}

fn nested_ids(
    jar: &mut zip_intake::Archive<impl Read + Seek>,
    nested: &[Nested],
    ids: &mut BTreeSet<String>,
    budget: &mut Budget,
    depth: usize,
) -> Option<()> {
    for child in nested {
        let remaining = depth.checked_sub(1)?;
        let entry = jar.by_name(&child.file).ok()?;
        let size = entry.size();
        let bytes = budget
            .read(entry, size, horizon_port_pack::entry::MAX_FILE)
            .ok()?;
        let mut archive = zip_intake::open(Cursor::new(bytes)).ok()?;
        let info = read_metadata(&mut archive, budget)?;
        if info.environment.as_deref() != Some("server") {
            ids.insert(info.id);
            ids.extend(info.provides);
            nested_ids(&mut archive, &info.jars, ids, budget, remaining)?;
        }
    }
    Some(())
}

// Fabric fills missing numeric components with zero. Its comparison ignores
// build metadata (such as +mc1.21.1) and a bare version means equality.
fn version(text: &str) -> Option<Version> {
    let end = text.find(['-', '+']).unwrap_or(text.len());
    let suffix = match text[..end].matches('.').count() {
        0 => ".0.0",
        1 => ".0",
        _ => "",
    };
    Version::parse(&format!("{}{suffix}{}", &text[..end], &text[end..])).ok()
}

fn matches_term(actual: &Version, term: &str) -> Option<bool> {
    if term == "*" {
        return Some(true);
    }
    let op = [">=", "<=", ">", "<", "=", "^", "~", ""]
        .into_iter()
        .find(|op| term.starts_with(op))?;
    let value = &term[op.len()..];
    if let Some((prefix, "x" | "X" | "*")) = value.rsplit_once('.') {
        return match (op, prefix.split_once('.')) {
            ("" | "=", None) => Some(actual.major == prefix.parse::<u64>().ok()?),
            ("" | "=", Some((major, minor))) => Some(
                actual.major == major.parse::<u64>().ok()?
                    && actual.minor == minor.parse::<u64>().ok()?,
            ),
            _ => None,
        };
    }
    let required = version(value)?;
    let order = actual.cmp_precedence(&required);
    Some(match op {
        ">=" => order.is_ge(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        "<" => order.is_lt(),
        "^" => order.is_ge() && actual.major == required.major,
        "~" => order.is_ge() && actual.major == required.major && actual.minor == required.minor,
        _ => order.is_eq(),
    })
}

impl Requirement {
    fn conflict(&self, installed: &str) -> Option<String> {
        let actual = version(installed)?;
        let alternatives = match self {
            Self::One(text) => std::slice::from_ref(text),
            Self::Any(texts) => texts.as_slice(),
        };
        // Array entries are alternatives, terms within an entry all apply.
        let rejected = alternatives.iter().all(|range| {
            range
                .split_ascii_whitespace()
                .any(|term| matches_term(&actual, term) == Some(false))
        });
        (rejected && !alternatives.is_empty()).then(|| alternatives.join(" | "))
    }
}

pub(in crate::browser) fn check_dependencies(
    home: &Path,
    changes: &[FileChange<'_>],
) -> Result<(), String> {
    if home.join("config/fabric_loader_dependencies.json").exists() {
        return Ok(());
    }
    let mut jars = Vec::new();
    for change in changes {
        if let Some((name, path)) = change.new {
            if name.starts_with("mods/") && name.ends_with(".jar") {
                checked(home, name).map_err(|e| e.to_string())?;
                if let Some(info) = metadata(path) {
                    jars.push((path.to_owned(), info));
                }
            }
        }
    }
    let incoming = jars.len();
    if incoming == 0 {
        return Ok(());
    }
    if let Ok(files) = fs::read_dir(home.join("mods")) {
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|ext| ext == "jar")
                && file.file_type().is_ok_and(|t| t.is_file())
                && !file.file_name().to_string_lossy().starts_with('.')
                && !changes
                    .iter()
                    .any(|change| change.old.is_some_and(|old| home.join(old) == path))
            {
                if let Some(info) = metadata(&path) {
                    jars.push((path, info));
                }
            }
        }
    }
    // Fabric chooses among duplicate providers. Only compare unique IDs.
    let mut providers = BTreeMap::new();
    for (index, (_, jar)) in jars.iter().enumerate() {
        providers
            .entry(&jar.id)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(index));
    }
    let mut alternatives_cache = None;
    for (index, (_, jar)) in jars.iter().enumerate() {
        if providers[&jar.id] != Some(index) {
            continue;
        }
        for (id, requirement) in &jar.depends {
            let Some(&Some(other_index)) = providers.get(id) else {
                continue;
            };
            if index >= incoming && other_index >= incoming {
                continue;
            }
            let other = &jars[other_index].1;
            if let Some(required) = requirement.conflict(&other.version) {
                let Some(ids) = alternatives_cache.get_or_insert_with(|| alternatives(&jars))
                else {
                    return Ok(());
                };
                if ids.contains(id) || ids.contains(&jar.id) {
                    continue;
                }
                return Err(trf(
                    "{addon} requires {dependency} {required}, but this install would use {actual}.",
                    &[("addon", &jar.id), ("dependency", id), ("required", &required), ("actual", &other.version)],
                ));
            }
        }
    }
    Ok(())
}
