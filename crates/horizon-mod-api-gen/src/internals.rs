//! The staged internals view (arismoko/horizon#589). Source copies only: the working tree keeps its visibility.
mod lower;
mod pass;
mod shapes;
mod signatures;
mod source_edit;

use mod_source::modules::ModuleFile;
use pass::{Extension, Pass};
pub(crate) use signatures::{shape_signature, signature_hash};
use source_edit::Source;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    rc::Rc,
};

/// One exposed signature or a reachable lower-crate type shape.
#[derive(Debug, serde::Serialize, PartialEq, Eq)]
pub struct Internal {
    pub path: String,
    pub kind: &'static str,
    /// The `cfg` it exists under (`all(...)` of several), empty where every build has it: a
    /// guarded alternative is listed under its own condition, not in place of the other.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cfg: String,
    pub signature: String,
    pub hash: String,
    /// A reachable lower-crate type's layout, without exposing it to native mods.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shape_only: bool,
    /// Why this reachable layout cannot be accessed by the generated game table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opaque_reason: Option<&'static str>,
    /// Type and called-value paths resolved through imports, keyed by their source spelling.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<String, String>,
}

/// The result of widening a source copy, including the deterministic manifest.
#[derive(Debug, Default)]
pub struct Widened {
    pub entries: Vec<Internal>,
    /// Named lower-crate exports a marked trait method uses from outside its own module.
    pub(crate) staged_exports: BTreeSet<String>,
    /// Items whose visibility actually changed, grouped by kind.
    pub changed: BTreeMap<&'static str, usize>,
    pub files: usize,
}

/// Apply the same internals visibility edits to a build-generated game source unit.
pub(crate) fn widen_generated(path: &Path, text: String) -> Result<String, String> {
    let parsed = Rc::new(syn::parse_file(&text).map_err(|e| format!("{}: {e}", path.display()))?);
    let lines = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut pass = Pass::default();
    pass.sources.push(Source {
        path: path.to_owned(),
        text,
        lines,
        parsed: Rc::clone(&parsed),
        edits: BTreeMap::new(),
        annotations: BTreeMap::new(),
    });
    pass.items(0, "horizon_client::game", &parsed.items);
    Ok(pass.sources.remove(0).rendered())
}

/// Widen game internals and the declared lower-crate items in a staged source copy.
/// Fails before writing anything if a declaration in `internals.txt` cannot be resolved.
/// A marked replaceable lower-crate function is an internal too: its copy names the function's types.
pub fn widen(root: &Path) -> Result<Widened, String> {
    stage(root, false)
}

/// Instrument a discovery-only source copy. Its catalog is identical to [`widen`]'s, but
/// compiler deprecation diagnostics identify each use by kind and catalog path.
/// Never use this copy for a normal build or a published prebuilt.
pub fn discover(root: &Path) -> Result<Widened, String> {
    stage(root, true)
}

/// Read the same original signatures and reachable layouts as staging, without changing files.
/// Visibility edits are collected but never emitted, so build-time consumers can safely build
/// a crossing rule over the catalog in a normal source checkout.
pub fn catalog(root: &Path) -> Result<Vec<Internal>, String> {
    let path = root.join("crates/horizon-mod-api-gen/internals.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let pass = Pass {
        listing: true,
        ..Pass::default()
    };
    Ok(collect(root, &[("internals.txt", text)], pass)?
        .entries
        .into_values()
        .collect())
}

/// [`catalog`] with the listed foreign layouts (`winit::event_loop::ControlFlow`...), as
/// `internals.json` has them: what a crossing rule over the game reads.
pub fn rule_catalog(root: &Path) -> Result<Vec<Internal>, String> {
    let mut entries = catalog(root)?;
    entries.extend(crate::crossing::foreign_internals());
    Ok(entries)
}

fn stage(root: &Path, discovery: bool) -> Result<Widened, String> {
    let path = root.join("crates/horizon-mod-api-gen/internals.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    widen_mode(root, &[("internals.txt", text)], discovery)
}

/// [`widen`] with each list's file name and text, so an error names the file and line it came from.
#[cfg(test)]
fn widen_with(root: &Path, lists: &[(&str, String)]) -> Result<Widened, String> {
    widen_mode(root, lists, false)
}

fn widen_mode(root: &Path, lists: &[(&str, String)], discovery: bool) -> Result<Widened, String> {
    let pass = Pass {
        discovery,
        ..Pass::default()
    };
    collect(root, lists, pass)?.finish()
}

fn collect(root: &Path, lists: &[(&str, String)], mut pass: Pass) -> Result<Pass, String> {
    let src = root.join("crates/horizon-client/src");
    let entry = ModuleFile {
        module: "horizon_client::entry".into(),
        path: src.join("entry.rs"),
        cfg: Vec::new(),
    };
    if pass.listing {
        let mut game = crate::source::game_files(&src, false)?;
        game.push(entry);
        pass.list_game(root, &game)?;
    } else {
        for source in crate::source::shared_module_files(
            "horizon_client::game".to_owned(),
            src.join("game.rs"),
            src.join("game"),
            &pass.parses,
        )?
        .into_iter()
        .chain(std::iter::once(entry))
        {
            let file = pass.load(&source.path)?;
            pass.cfg = source.cfg;
            let parsed = Rc::clone(&pass.sources[file].parsed);
            pass.items(file, &source.module, &parsed.items);
        }
    }
    pass.cfg.clear();
    let mut declared = Vec::new();
    for (name, list) in lists {
        for (line, declaration) in list.lines().enumerate() {
            let path = declaration.split('#').next().unwrap_or_default().trim();
            if !path.is_empty() {
                declared.push((format!("{name}:{}", line + 1), path));
            }
        }
    }
    let split = pass.each_run(&declared, |pass, declared| {
        for (at, path) in declared {
            pass.lower(root, path, false)
                .map_err(|e| format!("{at}: {path}: {e}"))?;
        }
        Ok(())
    })?;
    for path in &split {
        pass.lower(root, path, false)?;
    }
    let marked = crate::replace::marked(root)?;
    // Sorted by module, so the functions of one module are neighbours: it is widened once for all.
    let modules: Vec<_> = marked
        .chunk_by(|a, b| a.module == b.module)
        .filter_map(|functions| functions.first())
        .collect();
    pass.each_run(&modules, |pass, functions| {
        for function in functions {
            pass.lower(root, &function.module, true)
                .map_err(|error| function.error(&error))?;
        }
        Ok(())
    })?;
    for extension in std::mem::take(&mut pass.extensions) {
        pass.extend(&extension).map_err(|e| {
            let Extension { home, ident, .. } = &extension;
            format!("internals.txt: the methods split from {home}::{ident}: {e}")
        })?;
    }
    pass.widen_trait_declarations(root, &marked)?;
    pass.shapes(root)?;
    if pass.discovery {
        let crates: BTreeSet<_> = pass
            .entries
            .values()
            .filter(|entry| !entry.shape_only)
            .filter_map(|entry| entry.path.split("::").next())
            .map(str::to_owned)
            .collect();
        for krate in crates {
            let (_, lib) = crate::source::crate_root(root, &krate)?;
            let file = pass.load(&lib)?;
            let start = pass.sources[file]
                .parsed
                .shebang
                .as_ref()
                .map_or(0, |s| s.len() + 1);
            pass.sources[file]
                .annotations
                .entry(start)
                .and_modify(|(_, text)| text.insert_str(0, "#![allow(deprecated)]\n"))
                .or_insert_with(|| (start, "#![allow(deprecated)]\n".into()));
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests;
