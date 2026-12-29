//! The SDK's list of names that a mod made for one earlier build has to use here
//! (`mod-renames.toml`). An SDK can hold only one form of a type: a mod whose source has another
//! published form gets that form's name in this SDK, in the launcher's own copy, before it
//! compiles. The installed package, its checksum and the player's consent stay as they are.
//!
//! A rename changes whole tokens. A complete old dimension literal can also gain a default base,
//! on the same line, so an error names the author's own line. A
//! mod made for a build the list doesn't name is not touched.
#[path = "own_names.rs"]
mod own_names;

use super::api::Project;
use super::Bundle;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The list's file, in the `api` slice.
pub(super) const FILE: &str = "mod-renames.toml";
/// The form of the list this launcher reads. A later one is left alone: the mods then build as
/// they would without a list.
const FORMAT: i64 = 1;

/// A row of tokens and the row that takes its place, token for token.
struct Rename {
    from: Vec<String>,
    to: Vec<String>,
}

/// The renames for mods made for `pin`.
fn read(api: &Path, pin: &str) -> Result<(Vec<Rename>, bool), String> {
    let text = match fs::read_to_string(api.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), false))
        }
        Err(error) => return Err(format!("{FILE}: {error}")),
    };
    let list: toml::Table = text.parse().map_err(|e| format!("{FILE}: {e}"))?;
    if list.get("format").and_then(toml::Value::as_integer) != Some(FORMAT) {
        return Ok((Vec::new(), false));
    }
    let rows = |table: &toml::Table, key: &str| {
        let rows = table.get(key).and_then(toml::Value::as_array);
        rows.cloned().unwrap_or_default()
    };
    let mut renames = Vec::new();
    let mut dimensions = false;
    for made_for in rows(&list, "made_for") {
        let made_for = made_for.as_table().cloned().unwrap_or_default();
        if made_for.get("horizon").and_then(toml::Value::as_str) != Some(pin) {
            continue;
        }
        dimensions |= made_for
            .get("dimension_defaults")
            .and_then(toml::Value::as_bool)
            == Some(true);
        for row in rows(&made_for, "rename") {
            let tokens = |key: &str| -> Vec<String> {
                let text = row.get(key).and_then(toml::Value::as_str);
                text.unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            };
            let (from, to) = (tokens("from"), tokens("to"));
            if from.is_empty() || from.len() != to.len() {
                return Err(format!(
                    "{FILE}: a rename needs as many tokens as it replaces"
                ));
            }
            // Only a name may change, into one name: nothing else about the code does.
            // The whole text is the name: the parser would pass over a comment beside one.
            let name =
                |token: &str| syn::parse_str::<syn::Ident>(token).is_ok_and(|name| name == token);
            let changes_a_name_only =
                (from.iter().zip(&to)).all(|(from, to)| from == to || (name(from) && name(to)));
            if !changes_a_name_only {
                return Err(format!("{FILE}: a rename may only change names"));
            }
            renames.push(Rename { from, to });
        }
    }
    Ok((renames, dimensions))
}

/// One token of a file and where it is. A group's two ends are tokens of their own.
type Token = (String, std::ops::Range<usize>);

fn tokens(stream: proc_macro2::TokenStream, out: &mut Vec<Token>) {
    for tree in stream {
        if let proc_macro2::TokenTree::Group(group) = tree {
            let (open, close) = match group.delimiter() {
                proc_macro2::Delimiter::Parenthesis => ("(", ")"),
                proc_macro2::Delimiter::Brace => ("{", "}"),
                proc_macro2::Delimiter::Bracket => ("[", "]"),
                proc_macro2::Delimiter::None => ("", ""),
            };
            out.push((open.to_owned(), group.span_open().byte_range()));
            tokens(group.stream(), out);
            out.push((close.to_owned(), group.span_close().byte_range()));
        } else {
            out.push((tree.to_string(), tree.span().byte_range()));
        }
    }
}

/// `source`'s tokens, or none when it isn't Rust this launcher can read: rustc then says so.
fn lex(source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    if let Ok(stream) = source.parse() {
        tokens(stream, &mut out);
    }
    out
}

/// The name written at `at` as a path into the SDK.
fn of_the_sdk(tokens: &[Token], at: usize) -> bool {
    let text = |back: usize| at.checked_sub(back).map(|at| tokens[at].0.as_str());
    matches!(text(3), Some("mod_api" | "horizon_mod_api"))
        && text(2) == Some(":")
        && text(1) == Some(":")
}

/// `source` with every row of `renames` applied, or none when nothing in it has a new name. The
/// names in `file.own` are the file's own unless written as the SDK's path, and the tokens in
/// `file.held` stay.
fn rename(source: &str, renames: &[Rename], file: &own_names::File) -> Option<String> {
    let tokens = lex(source);
    let mut changes: Vec<(&std::ops::Range<usize>, &str)> = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let here = renames.iter().find(|rename| {
            let there = tokens[at..].iter().map(|(text, _)| text);
            there.take(rename.from.len()).eq(rename.from.iter())
        });
        for (n, to) in here.iter().flat_map(|rename| rename.to.iter().enumerate()) {
            let (text, range) = &tokens[at + n];
            let own = file.own.contains(text) && !of_the_sdk(&tokens, at + n);
            if text != to && !own && !file.held.contains_key(&(at + n)) {
                changes.push((range, to));
            }
        }
        at += here.map_or(1, |rename| rename.from.len());
    }
    if changes.is_empty() {
        return None;
    }
    let mut renamed = source.to_owned();
    for (range, to) in changes.into_iter().rev() {
        renamed.replace_range(range.clone(), to);
    }
    Some(renamed)
}

/// #31425: only the complete literal from the old SDK needs a base. Leave patterns,
/// macro arguments, literals with an explicit base and incomplete literals alone.
fn dimension_defaults(source: &str) -> Option<String> {
    use syn::visit::{self, Visit};
    // Only a direct, unconditional SDK import establishes the name here. A glob,
    // a macro-generated type or an import in a different module is not enough.
    fn imports_settings(tree: &syn::UseTree) -> bool {
        match tree {
            syn::UseTree::Name(name) => name.ident == "DimensionSettings",
            syn::UseTree::Group(group) => group.items.iter().any(imports_settings),
            _ => false,
        }
    }
    let file = syn::parse_file(source).ok()?;
    let imported = file.items.iter().any(|item| {
        let syn::Item::Use(item) = item else {
            return false;
        };
        let syn::UseTree::Path(path) = &item.tree else {
            return false;
        };
        item.attrs.is_empty()
            && (path.ident == "mod_api" || path.ident == "horizon_mod_api")
            && imports_settings(&path.tree)
    });
    if !imported {
        return None;
    }

    struct Literals(Vec<(usize, bool)>);
    impl<'ast> Visit<'ast> for Literals {
        // A child module has a separate namespace. Local items (including imports)
        // and statement macros can shadow the SDK name throughout a block.
        fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {}
        fn visit_block(&mut self, block: &'ast syn::Block) {
            if !block
                .stmts
                .iter()
                .any(|stmt| matches!(stmt, syn::Stmt::Item(_) | syn::Stmt::Macro(_)))
            {
                visit::visit_block(self, block);
            }
        }

        fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
            visit::visit_expr_struct(self, expr);
            const OLD: [&str; 44] = [
                "min_y",
                "height",
                "logical_height",
                "has_skylight",
                "has_ceiling",
                "generator",
                "noise_settings",
                "biome",
                "biome_source",
                "mod_biome_source",
                "biomes",
                "biome_points",
                "biome_scale",
                "biome_preset",
                "has_fixed_time",
                "has_ender_dragon_fight",
                "coordinate_scale",
                "ambient_light",
                "infiniburn",
                "monster_spawn_light_level",
                "monster_spawn_block_light_limit",
                "skybox",
                "cardinal_light",
                "water_evaporates",
                "fast_lava",
                "respawn_anchor_works",
                "nether_portal_spawns_piglin",
                "piglins_zombify",
                "snow_golem_melts",
                "can_start_raid",
                "sky_light_level",
                "sea_level",
                "bed_can_sleep",
                "bed_can_set_spawn",
                "bed_destroy_on_use",
                "bed_destroy_on_leave",
                "straw_bed_can_sleep",
                "straw_bed_can_set_spawn",
                "straw_bed_destroy_on_use",
                "straw_bed_destroy_on_leave",
                "sky_color",
                "fog_color",
                "cloud_height",
                "day_cycle",
            ];
            if !expr.path.is_ident("DimensionSettings")
                || expr.dot2_token.is_some()
                || expr.fields.len() != OLD.len()
            {
                return;
            }
            let names: HashSet<_> = expr
                .fields
                .iter()
                .filter_map(|field| match &field.member {
                    syn::Member::Named(name) => Some(name.to_string()),
                    _ => None,
                })
                .collect();
            if OLD.iter().all(|name| names.contains(*name)) {
                self.0.push((
                    expr.brace_token.span.close().byte_range().start,
                    expr.fields.trailing_punct(),
                ));
            }
        }
    }
    let mut edits = Literals(Vec::new());
    edits.visit_file(&file);
    if edits.0.is_empty() {
        return None;
    }
    // parse_file strips the BOM and the shebang (but keeps its newline) before
    // parsing tokens. Span byte offsets start after that prefix.
    let prefix = source
        .strip_prefix('\u{feff}')
        .map_or(0, |_| '\u{feff}'.len_utf8())
        + file.shebang.as_ref().map_or(0, String::len);
    let mut copy = source.to_owned();
    for (at, comma) in edits.0.into_iter().rev() {
        copy.insert_str(
            prefix + at,
            if comma {
                "..::core::default::Default::default()"
            } else {
                ", ..::core::default::Default::default()"
            },
        );
    }
    Some(copy)
}

/// The Rust files under `dir` and their text.
fn rust_files(dir: &Path, out: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
        if kind.is_dir() {
            rust_files(&path, out)?;
        } else if kind.is_file() && path.extension().is_some_and(|end| end == "rs") {
            // A file that isn't text is no module; rustc names it when it is one.
            if let Ok(text) = fs::read_to_string(&path) {
                out.push((path, text));
            }
        }
    }
    Ok(())
}

/// What the list does to a mod.
enum Adjusted {
    /// The files that get a new name, none when the list has nothing for this mod; and the
    /// names left in a macro's arguments, each with that macro.
    Files(Vec<(PathBuf, String)>, BTreeSet<(String, String)>),
    /// The mod stays as it was written: it has this name for something of its own, and it
    /// can't be told apart from the SDK's.
    AsWritten(String),
}

/// `bundle`'s files that need a new name in the SDK whose `api` slice is given, renamed.
fn renamed(bundle: &Bundle, api: &Path) -> Result<Adjusted, String> {
    const DIMENSION_NAMES: [&str; 3] = ["DimensionSettings", "mod_api", "horizon_mod_api"];
    let (renames, dimensions) = read(api, &bundle.native().horizon)?;
    if renames.is_empty() && !dimensions {
        return Ok(Adjusted::Files(Vec::new(), BTreeSet::new()));
    }
    let mut files = Vec::new();
    rust_files(&bundle.dir, &mut files)?;
    let files: Vec<_> = (files.into_iter())
        .map(|(path, source)| {
            let tokens = lex(&source).into_iter().map(|(text, _)| text).collect();
            (path, source, tokens)
        })
        .collect::<Vec<(PathBuf, String, Vec<String>)>>();
    let pairs = || {
        (renames.iter())
            .flat_map(|rename| rename.from.iter().zip(&rename.to))
            .filter(|(from, to)| from != to)
    };
    // A renamed call could otherwise reach the mod's own thing of the new name.
    let new: HashSet<&str> = pairs().map(|(_, to)| to.as_str()).collect();
    let taken = (files.iter())
        .flat_map(|(_, _, tokens)| tokens)
        .find(|token| new.contains(&***token));
    if let Some(name) = taken {
        return Ok(Adjusted::AsWritten(name.clone()));
    }
    let mut old: HashSet<&str> = pairs().map(|(from, _)| from.as_str()).collect();
    if dimensions {
        old.extend(DIMENSION_NAMES);
    }
    let found = match own_names::in_files(&files, &old) {
        Ok(found) => found,
        Err(name) => return Ok(Adjusted::AsWritten(name)),
    };
    let none = own_names::File::default();
    let mut held = BTreeSet::new();
    let changed = (files.into_iter())
        .filter_map(|(path, source, tokens)| {
            let file = found.get(&path).unwrap_or(&none);
            let left = (file.held.iter()).map(|(at, called)| (tokens[*at].clone(), called.clone()));
            held.extend(left);
            let renamed = if dimensions
                && source.contains("DimensionSettings")
                && !DIMENSION_NAMES.iter().any(|name| file.own.contains(*name))
            {
                dimension_defaults(&source)
            } else {
                None
            };
            let renamed =
                rename(renamed.as_deref().unwrap_or(&source), &renames, file).or(renamed)?;
            Some((path, renamed))
        })
        .collect();
    Ok(Adjusted::Files(changed, held))
}

/// What the mods compile from.
pub(super) struct Sources {
    /// Each mod's bundle, or a renamed copy of it.
    pub bundles: Vec<Bundle>,
    /// The ids of the renamed ones.
    pub renamed: Vec<String>,
    /// The ids of those left as written, each with the name that is why.
    pub as_written: Vec<(String, String)>,
    /// A mod's id, a name left as written and the macro whose arguments hold it.
    pub held: Vec<(String, String, String)>,
}

/// What `projects` compile from: each mod's bundle, or a copy of it under `to` when the SDK's list
/// renames something in it.
pub(super) fn sources(projects: &[Project<'_>], api: &Path, to: &Path) -> Result<Sources, String> {
    let mut sources = Sources {
        bundles: Vec::new(),
        renamed: Vec::new(),
        as_written: Vec::new(),
        held: Vec::new(),
    };
    for project in projects {
        let mut bundle = project.bundle.clone();
        let id = bundle.manifest.id.clone();
        let files = match renamed(&bundle, api)? {
            Adjusted::AsWritten(name) => {
                sources.as_written.push((id.clone(), name));
                Vec::new()
            }
            Adjusted::Files(files, held) => {
                let held = held
                    .into_iter()
                    .map(|(name, called)| (id.clone(), name, called));
                sources.held.extend(held);
                files
            }
        };
        if !files.is_empty() {
            // A fresh copy: a file an earlier version had must not stay in the build.
            let dir = to.join(&id);
            if dir.exists() {
                fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            super::copy_bundle(&bundle, &dir)?;
            for (path, source) in files {
                let inside = path.strip_prefix(&bundle.dir).map_err(|e| e.to_string())?;
                let path = dir.join(inside);
                fs::write(&path, source).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            sources.renamed.push(id);
            bundle.dir = dir;
        }
        sources.bundles.push(bundle);
    }
    Ok(sources)
}

#[cfg(test)]
#[path = "renames_tests.rs"]
mod tests;
