use super::signatures::{TypeUses, configuration, shape_signature};
use super::source_edit::read_outline;
use crate::game_modules::Parses;
use mod_source::modules::{ModuleFile, conditions, test_only};
use quote::ToTokens;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::Item;

/// What a module's own items and imports name, with `self` and `super`, but not what its globs do.
pub(super) fn bound<'a>(items: impl Iterator<Item = &'a Item>) -> Result<Scope, String> {
    let mut scope = Scope::default();
    scope.names.extend(["self".into(), "super".into()]);
    for item in items {
        let (ident, attrs) = match item {
            Item::Use(value) => {
                if !test_only(&value.attrs) {
                    scope.import("", &value.tree);
                }
                continue;
            }
            Item::Impl(_) => continue,
            Item::Macro(mac)
                if mac.mac.path.is_ident("include")
                    && syn::parse2::<syn::LitStr>(mac.mac.tokens.clone()).is_ok() =>
            {
                continue;
            }
            Item::Const(value) => (&value.ident, &value.attrs),
            Item::Enum(value) => (&value.ident, &value.attrs),
            Item::Fn(value) => (&value.sig.ident, &value.attrs),
            Item::Mod(value) => (&value.ident, &value.attrs),
            Item::Static(value) => (&value.ident, &value.attrs),
            Item::Struct(value) => (&value.ident, &value.attrs),
            Item::Trait(value) => (&value.ident, &value.attrs),
            Item::Type(value) => (&value.ident, &value.attrs),
            Item::Union(value) => (&value.ident, &value.attrs),
            _ => return Err("its module has an item that may name anything (a macro)".into()),
        };
        if !test_only(attrs) {
            scope.names.insert(ident.to_string());
        }
    }
    scope.names.extend(scope.imports.keys().cloned());
    scope.names = scope
        .names
        .iter()
        .map(|name| name.trim_start_matches("r#").to_owned())
        .collect();
    Ok(scope)
}

/// A type's declaration, as its entry lists it.
pub(super) struct Definition {
    pub(super) module: String,
    pub(super) kind: &'static str,
    pub(super) cfg: String,
    pub(super) signature: String,
    pub(super) uses: TypeUses,
}

#[derive(Default)]
pub(super) struct Scope {
    pub(super) names: BTreeSet<String>,
    pub(super) imports: BTreeMap<String, Vec<String>>,
    pub(super) globs: BTreeSet<String>,
}

impl Scope {
    fn import(&mut self, prefix: &str, tree: &syn::UseTree) {
        let join = |name: &str| {
            if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}::{name}")
            }
        };
        match tree {
            syn::UseTree::Path(path) => self.import(&join(&path.ident.to_string()), &path.tree),
            syn::UseTree::Name(name) => {
                let (name, path) = if name.ident == "self" {
                    (
                        prefix.rsplit("::").next().unwrap_or(prefix).to_owned(),
                        prefix.to_owned(),
                    )
                } else {
                    (name.ident.to_string(), join(&name.ident.to_string()))
                };
                self.imports.entry(name).or_default().push(path);
            }
            syn::UseTree::Rename(rename) => {
                let path = if rename.ident == "self" {
                    prefix.to_owned()
                } else {
                    join(&rename.ident.to_string())
                };
                self.imports
                    .entry(rename.rename.to_string())
                    .or_default()
                    .push(path);
            }
            syn::UseTree::Glob(_) => {
                self.globs.insert(prefix.to_owned());
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.import(prefix, tree);
                }
            }
        }
    }
}

/// What modules declare and import, as text.
#[derive(Default)]
pub(super) struct NameIndex {
    pub(super) scopes: BTreeMap<String, Scope>,
    pub(super) definitions: BTreeMap<String, Vec<Definition>>,
}

impl NameIndex {
    /// The names one module file declares.
    pub(super) fn of(file: &ModuleFile, parsed: &syn::File) -> Self {
        let mut names = Self::default();
        names.items(&file.module, &file.cfg, &parsed.items);
        names
    }

    /// Adds the names of a later file.
    pub(super) fn merge(&mut self, later: Self) {
        for (module, scope) in later.scopes {
            let known = self.scopes.entry(module).or_default();
            known.names.extend(scope.names);
            known.globs.extend(scope.globs);
            for (name, paths) in scope.imports {
                known.imports.entry(name).or_default().extend(paths);
            }
        }
        for (path, definitions) in later.definitions {
            self.definitions
                .entry(path)
                .or_default()
                .extend(definitions);
        }
    }

    fn items(&mut self, module: &str, cfg: &[String], items: &[Item]) {
        self.scopes.entry(module.to_owned()).or_default();
        for item in items {
            let (ident, attrs) = match item {
                Item::Fn(value) => (&value.sig.ident, &value.attrs),
                Item::Struct(value) => (&value.ident, &value.attrs),
                Item::Enum(value) => (&value.ident, &value.attrs),
                Item::Type(value) => (&value.ident, &value.attrs),
                Item::Union(value) => (&value.ident, &value.attrs),
                Item::Trait(value) => (&value.ident, &value.attrs),
                Item::Mod(value) => (&value.ident, &value.attrs),
                Item::Use(value) if !test_only(&value.attrs) => {
                    self.scopes
                        .get_mut(module)
                        .expect("scope")
                        .import("", &value.tree);
                    continue;
                }
                Item::ExternCrate(value) if !test_only(&value.attrs) => {
                    let name = value
                        .rename
                        .as_ref()
                        .map_or(&value.ident, |(_, name)| name)
                        .to_string();
                    let path = if value.ident == "self" {
                        "crate".to_owned()
                    } else {
                        value.ident.to_string()
                    };
                    self.scopes
                        .get_mut(module)
                        .expect("scope")
                        .imports
                        .entry(name)
                        .or_default()
                        .push(path);
                    continue;
                }
                _ => continue,
            };
            if test_only(attrs) {
                continue;
            }
            self.scopes
                .get_mut(module)
                .expect("scope")
                .names
                .insert(ident.to_string());
            let path = format!("{module}::{ident}");
            if let Item::Mod(value) = item {
                if let Some((_, inner)) = &value.content {
                    let cfg: Vec<_> = cfg.iter().cloned().chain(conditions(attrs)).collect();
                    self.items(&path, &cfg, inner);
                }
            } else if matches!(
                item,
                Item::Struct(_) | Item::Enum(_) | Item::Type(_) | Item::Trait(_)
            ) {
                let kind = match item {
                    Item::Struct(_) => "struct",
                    Item::Enum(_) => "enum",
                    Item::Type(_) => "type",
                    _ => "trait",
                };
                self.definitions.entry(path).or_default().push(Definition {
                    module: module.to_owned(),
                    kind,
                    cfg: configuration(cfg, attrs),
                    signature: shape_signature(item)
                        .expect("a type definition")
                        .to_token_stream()
                        .to_string(),
                    uses: TypeUses::item(item),
                });
            }
        }
    }
}

/// A source-level name index, not a compiler: macros and associated types remain opaque. Crates
/// are loaded only when a signature reaches them; no visibility edits are made through this index.
pub(super) struct Shapes {
    /// The pass's parsed files; without them, a crate's files are read side by side.
    parses: Option<Rc<Parses>>,
    pub(super) roots: BTreeMap<String, PathBuf>,
    pub(super) loaded: BTreeSet<String>,
    pub(super) names: NameIndex,
}

impl Shapes {
    pub(super) fn new(root: &Path, parses: Option<Rc<Parses>>) -> Result<Self, String> {
        let mut roots = BTreeMap::new();
        let crates = root.join("crates");
        for package in fs::read_dir(&crates).map_err(|e| format!("{}: {e}", crates.display()))? {
            let package = package
                .map_err(|e| format!("{}: {e}", crates.display()))?
                .path();
            let Some(name) = package.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name.starts_with("horizon-") || !package.join("Cargo.toml").is_file() {
                continue;
            }
            let (_, lib) = crate::source::crate_root(root, name)?;
            if !lib.is_file() {
                continue;
            }
            let manifest_path = package.join("Cargo.toml");
            let text = fs::read_to_string(&manifest_path)
                .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
            let manifest: toml::Value =
                toml::from_str(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
            let name = manifest
                .get("lib")
                .and_then(|lib| lib.get("name"))
                .and_then(toml::Value::as_str)
                .map_or_else(|| name.replace('-', "_"), str::to_owned);
            roots.insert(name, lib);
        }
        Ok(Self {
            parses,
            roots,
            loaded: BTreeSet::new(),
            names: NameIndex::default(),
        })
    }

    fn load(&mut self, krate: &str) -> Result<(), String> {
        if self.loaded.contains(krate) {
            return Ok(());
        }
        let Some(lib) = self.roots.get(krate) else {
            return Ok(());
        };
        let dir = lib.parent().expect("source parent");
        let (lib, dir) = (lib.clone(), dir.to_owned());
        let Some(parses) = &self.parses else {
            let files = crate::source::module_files(krate.to_owned(), lib, dir, false)?;
            self.loaded.insert(krate.to_owned());
            for names in crate::source::side_by_side(&files, |file| {
                Ok(NameIndex::of(file, &read_outline(&file.path)?))
            })? {
                self.names.merge(names);
            }
            return Ok(());
        };
        let files = crate::source::shared_module_files(krate.to_owned(), lib, dir, parses)?;
        self.loaded.insert(krate.to_owned());
        for file in files {
            let text = fs::read_to_string(&file.path)
                .map_err(|e| format!("{}: {e}", file.path.display()))?;
            let parsed = parses.parse(&file.path, &text)?;
            self.names.items(&file.module, &file.cfg, &parsed.items);
        }
        Ok(())
    }

    pub(super) fn resolve(
        &mut self,
        module: &str,
        path: &str,
        seen: &mut BTreeSet<(String, String)>,
    ) -> Result<BTreeMap<String, bool>, String> {
        if !seen.insert((module.to_owned(), path.to_owned())) {
            return Ok(BTreeMap::new());
        }
        if let Some(path) = path.strip_prefix("::") {
            let parts: Vec<_> = path.split("::").collect();
            if !self.roots.contains_key(parts[0]) {
                return Ok(BTreeMap::new());
            }
            self.load(parts[0])?;
            return self.tail(parts[0], &parts[1..], seen);
        }
        let parts: Vec<_> = path.split("::").collect();
        let first = parts[0];
        let krate = module.split("::").next().expect("crate");
        self.load(krate)?;
        let tail = &parts[1..];
        match first {
            "crate" => return self.tail(krate, tail, seen),
            "self" => return self.tail(module, tail, seen),
            "super" => {
                return match module.rsplit_once("::") {
                    Some((parent, _)) => self.tail(parent, tail, seen),
                    None => Ok(BTreeMap::new()),
                };
            }
            "std" | "core" | "alloc" => return Ok(BTreeMap::from([(path.to_owned(), false)])),
            _ if crate::crossing::foreign(path).is_some() => {
                return Ok(BTreeMap::from([(path.to_owned(), false)]));
            }
            _ => {}
        }
        if self
            .names
            .scopes
            .get(module)
            .is_some_and(|scope| scope.names.contains(first))
        {
            return self.tail(&format!("{module}::{first}"), tail, seen);
        }
        let imports = self
            .names
            .scopes
            .get(module)
            .and_then(|scope| scope.imports.get(first))
            .cloned();
        if let Some(imports) = imports {
            let mut found = BTreeMap::new();
            for import in imports {
                let path = if tail.is_empty() {
                    import
                } else {
                    format!("{import}::{}", tail.join("::"))
                };
                for (path, _) in self.resolve(module, &path, seen)? {
                    found.insert(path, true);
                }
            }
            return Ok(found);
        }
        if self.roots.contains_key(first) {
            self.load(first)?;
            return self.tail(first, tail, seen);
        }
        let globs = self
            .names
            .scopes
            .get(module)
            .map(|scope| scope.globs.clone())
            .unwrap_or_default();
        let mut found = BTreeMap::new();
        for glob in globs {
            for (path, _) in self.resolve(module, &format!("{glob}::{path}"), seen)? {
                found.insert(path, true);
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
        if module != krate {
            return self.resolve(krate, path, seen);
        }
        Ok(found)
    }

    fn tail(
        &mut self,
        base: &str,
        tail: &[&str],
        seen: &mut BTreeSet<(String, String)>,
    ) -> Result<BTreeMap<String, bool>, String> {
        if tail.is_empty() {
            return Ok(BTreeMap::from([(base.to_owned(), false)]));
        }
        if self.names.scopes.contains_key(base) {
            self.resolve(base, &tail.join("::"), seen)
        } else if self.names.definitions.contains_key(base) {
            Ok(BTreeMap::from([(
                format!("{base}::{}", tail.join("::")),
                false,
            )]))
        } else {
            Ok(BTreeMap::new())
        }
    }
}
