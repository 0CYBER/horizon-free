//! The Rust items the mod API's signatures name, found as rustc finds them: through each
//! module's items, `use`s and glob imports, into the crates `horizon-mod-api` builds on.
use std::{collections::HashMap, fs, path::Path};
use syn::{Item, UseTree};

/// The crates whose items mod API signatures name: crate name and source directory.
const CRATES: &[(&str, &str)] = &[
    ("mod_api", "crates/horizon-mod-vocab/src"),
    ("horizon_core", "crates/horizon-core/src"),
    ("horizon_mod_runtime", "crates/horizon-mod-runtime/src"),
    ("horizon_world", "crates/horizon-world/src"),
    ("horizon_items", "crates/horizon-items/src"),
    ("horizon_client_core", "crates/horizon-client-core/src"),
    ("horizon_assets", "crates/horizon-assets/src"),
    ("horizon_mod_package", "crates/horizon-mod-package/src"),
];

/// One module: its crate, its path below the crate root, and its items.
pub(super) struct Module {
    pub(super) krate: &'static str,
    pub(super) path: Vec<String>,
    pub(super) items: Vec<Item>,
}

/// A named item a signature refers to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct ItemId {
    pub(super) module: usize,
    pub(super) item: usize,
}

/// Where a name leads.
#[derive(Clone)]
pub(super) enum Found {
    Item(ItemId),
    /// A path outside the indexed crates (`std::…`, `serde_json::…`), as written.
    External(Vec<String>),
}

/// Imports on the current branch of a single lookup. A glob may revisit a
/// module for a different name, so only an identical binding is a cycle.
#[derive(Default)]
struct Lookup {
    active: Vec<(usize, String)>,
}

/// The indexed crates' modules, parsed as they are first reached.
pub(super) struct Index<'a> {
    root: &'a Path,
    /// Sources included into an inline module with `include!`, by file name.
    included: Vec<(&'a str, std::borrow::Cow<'a, str>)>,
    pub(super) modules: Vec<Module>,
    by_path: HashMap<(&'static str, Vec<String>), usize>,
    /// Every source file read, for the build script to track.
    pub(super) read: std::cell::RefCell<Vec<std::path::PathBuf>>,
    /// Successful [`Index::resolve`] answers by `(module, name)`. Modules are only
    /// appended, so an answer cannot go stale unless macro expansion replaces a
    /// module's items, which clears both caches ([`Index::clear_resolutions`]).
    resolved: HashMap<(usize, String), Found>,
    /// Successful top-level [`Index::resolve_path`] answers by `(module, path)`.
    resolved_paths: HashMap<(usize, Vec<String>), Found>,
    /// Crates added for one consumer beside [`CRATES`] ([`Index::add_crate`]).
    extra: Vec<(&'static str, &'static str)>,
}

/// The file a module's `#[path = "..."]` names.
fn path_attribute(attrs: &[syn::Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| match &attr.meta {
        syn::Meta::NameValue(meta) if meta.path.is_ident("path") => match &meta.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(file),
                ..
            }) => Some(file.value()),
            _ => None,
        },
        _ => None,
    })
}

/// The directory below the crate root that holds `path`'s last module, with its slash.
fn parent_dir(path: &[String]) -> String {
    path.split_last().map_or(String::new(), |(_, dir)| {
        dir.iter().map(|d| format!("{d}/")).collect()
    })
}

/// A type like `Extension` can open `extension.rs` on a case-insensitive volume.
/// For speculative module lookups, check the spelling of every directory entry.
fn exact_file(root: &Path, file: &str) -> bool {
    if !root.join(file).is_file() {
        return false;
    }
    let mut dir = root.to_owned();
    for name in Path::new(file) {
        let Ok(mut entries) = fs::read_dir(&dir) else {
            return false;
        };
        if !entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() == name)) {
            return false;
        }
        dir.push(name);
    }
    true
}

impl<'a> Index<'a> {
    pub(super) fn new(root: &'a Path, included: &'a [(&'a str, &'a str)]) -> Self {
        Self {
            root,
            included: included
                .iter()
                .map(|&(name, source)| (name, std::borrow::Cow::Borrowed(source)))
                .collect(),
            modules: Vec::new(),
            by_path: HashMap::new(),
            read: Default::default(),
            resolved: HashMap::new(),
            resolved_paths: HashMap::new(),
            extra: Vec::new(),
        }
    }

    /// Registers an additional generated source for later `include!` expansion.
    pub(super) fn add_included(
        &mut self,
        name: &'a str,
        source: impl Into<std::borrow::Cow<'a, str>>,
    ) {
        self.included.push((name, source.into()));
    }

    /// Indexes one more crate, for this index only: the surface walk reads the facade crate
    /// (`horizon_mod_api`), which no generated output resolves through.
    pub(super) fn add_crate(&mut self, name: &'static str, dir: &'static str) {
        if self.crate_dir(name).is_none() {
            self.extra.push((name, dir));
        }
    }

    fn crate_dir(&self, name: &str) -> Option<(&'static str, &'static str)> {
        CRATES
            .iter()
            .chain(&self.extra)
            .find(|(krate, _)| *krate == name)
            .copied()
    }

    pub(super) fn item(&self, id: ItemId) -> &Item {
        &self.modules[id.module].items[id.item]
    }

    /// The module at `path` in `krate`, parsed on first use.
    pub(super) fn module(&mut self, krate: &str, path: &[String]) -> Result<usize, String> {
        let (krate, src) = self
            .crate_dir(krate)
            .ok_or_else(|| format!("{krate} is not a crate the mod API builds on"))?;
        if let Some(&id) = self.by_path.get(&(krate, path.to_vec())) {
            return Ok(id);
        }
        let items = match path.split_last() {
            None => self.parse(krate, "lib.rs")?,
            Some((last, parent)) => {
                let parent = self.module(krate, parent)?;
                let declared = self.modules[parent]
                    .items
                    .iter()
                    .find_map(|item| match item {
                        Item::Mod(item) if item.ident == last.as_str() => {
                            Some((item.content.clone(), path_attribute(&item.attrs)))
                        }
                        _ => None,
                    });
                match declared {
                    Some((Some((_, items)), _)) => self.expand_includes(items)?,
                    // A generated `#[path]` is absolute.
                    Some((None, Some(file))) if Path::new(&file).is_absolute() => {
                        self.parse(krate, &file)?
                    }
                    // `#[path]` is relative to the declaring file's directory: `parent.rs`
                    // sits beside it, `parent/mod.rs` below.
                    Some((None, Some(file))) => {
                        let beside = parent_dir(&path[..path.len() - 1]);
                        let below = parent_dir(path);
                        self.parse(krate, &format!("{beside}{file}"))
                            .or_else(|_| self.parse(krate, &format!("{below}{file}")))?
                    }
                    declaration => {
                        let dir = path.join("/");
                        let parse = |file: &str| {
                            if declaration.is_none() && !exact_file(&self.root.join(src), file) {
                                return Err(format!("no module at {file}"));
                            }
                            self.parse(krate, file)
                        };
                        parse(&format!("{dir}.rs")).or_else(|_| parse(&format!("{dir}/mod.rs")))?
                    }
                }
            }
        };
        let id = self.modules.len();
        self.modules.push(Module {
            krate,
            path: path.to_vec(),
            items,
        });
        self.by_path.insert((krate, path.to_vec()), id);
        Ok(id)
    }

    fn parse(&self, krate: &str, file: &str) -> Result<Vec<Item>, String> {
        let dir = self.crate_dir(krate).expect("a known crate").1;
        let path = self.root.join(dir).join(file);
        let source = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        self.read.borrow_mut().push(path.clone());
        let source = crate::exports::expand(self.root, &source)?;
        let file = syn::parse_file(&source).map_err(|e| format!("{}: {e}", path.display()))?;
        self.expand_includes(file.items)
    }

    /// `items` with each `include!` of a generated file replaced by that file's items.
    fn expand_includes(&self, items: Vec<Item>) -> Result<Vec<Item>, String> {
        let mut out = Vec::new();
        for item in items {
            match &item {
                Item::Macro(mac) if mac.mac.path.is_ident("include") => {
                    let tokens = mac.mac.tokens.to_string();
                    // The wire impls are generated from what this reads, so it never reads them.
                    if tokens.contains("wire_") {
                        continue;
                    }
                    let (name, source) = self
                        .included
                        .iter()
                        .find(|(name, _)| tokens.contains(name))
                        .ok_or_else(|| format!("include!({tokens}) is not a generated file"))?;
                    let file = syn::parse_file(source).map_err(|e| format!("{name}: {e}"))?;
                    out.extend(file.items);
                }
                _ => out.push(item),
            }
        }
        Ok(out)
    }

    /// What `name` means in `module`: an item defined there, a `use` of it, or a glob import
    /// that provides it.
    pub(super) fn resolve(&mut self, module: usize, name: &str) -> Result<Found, String> {
        self.resolve_in(module, name, &mut Lookup::default())
    }

    fn resolve_in(
        &mut self,
        module: usize,
        name: &str,
        query: &mut Lookup,
    ) -> Result<Found, String> {
        self.binding(module, name, query)?.ok_or_else(|| {
            let m = &self.modules[module];
            format!("{name} not found in {}::{}", m.krate, m.path.join("::"))
        })
    }

    /// Only an absent binding can be an external crate. A broken or recursive
    /// import must propagate its error through every alias that depends on it.
    fn binding(
        &mut self,
        module: usize,
        name: &str,
        query: &mut Lookup,
    ) -> Result<Option<Found>, String> {
        let key = (module, name.to_owned());
        if let Some(found) = self.resolved.get(&key) {
            return Ok(Some(found.clone()));
        }
        if query.active.contains(&key) {
            let m = &self.modules[module];
            return Err(format!(
                "{name} in {}::{} imports itself",
                m.krate,
                m.path.join("::")
            ));
        }
        if query.active.len() >= 64 {
            return Err(format!("import depth limit exceeded resolving {name}"));
        }
        query.active.push(key);
        let result = self.lookup(module, name, &mut Vec::new(), query);
        let key = query.active.pop().unwrap();
        if let Ok(Some(found)) = &result {
            self.resolved.insert(key, found.clone());
        }
        result
    }

    /// Drops cached resolutions after module items are replaced (macro expansion
    /// shifts item indices, so a cached `ItemId` may name a different item).
    pub(super) fn clear_resolutions(&mut self) {
        self.resolved.clear();
        self.resolved_paths.clear();
    }

    fn lookup(
        &mut self,
        module: usize,
        name: &str,
        seen: &mut Vec<usize>,
        query: &mut Lookup,
    ) -> Result<Option<Found>, String> {
        if seen.contains(&module) {
            return Ok(None);
        }
        seen.push(module);
        let items = &self.modules[module].items;
        if let Some(item) = items.iter().position(|item| defines(item, name)) {
            return Ok(Some(Found::Item(ItemId { module, item })));
        }
        let mut named = None;
        let mut globs = Vec::new();
        for item in items {
            if let Item::Use(item) = item {
                uses(
                    &item.tree,
                    &mut Vec::new(),
                    &mut |path, alias| match alias {
                        Some(alias) if alias == name && named.is_none() => named = Some(path),
                        None => globs.push(path),
                        _ => {}
                    },
                );
            }
        }
        if let Some(path) = named {
            if let [root] = path.as_slice() {
                // `use std;` binds the crate itself, not a recursive alias. A
                // rename can instead refer to another binding, including a cycle.
                if root != name
                    && let Some(found) = self.binding(module, root, query)?
                {
                    return Ok(Some(found));
                }
                return Ok(Some(Found::External(path)));
            }
            return self.resolve_path_inner(module, &path, query).map(Some);
        }
        for glob in globs {
            if let Some((krate, path)) = self.absolute(module, &glob)
                && let Ok(target) = self.module(krate, &path)
                && let Some(found) = self.lookup(target, name, seen, query)?
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// What the path `path`, written in `module`, names.
    pub(super) fn resolve_path(&mut self, module: usize, path: &[String]) -> Result<Found, String> {
        let key = (module, path.to_vec());
        if let Some(found) = self.resolved_paths.get(&key) {
            return Ok(found.clone());
        }
        let found = self.resolve_path_inner(module, path, &mut Lookup::default())?;
        self.resolved_paths.insert(key, found.clone());
        Ok(found)
    }

    fn resolve_path_inner(
        &mut self,
        module: usize,
        path: &[String],
        query: &mut Lookup,
    ) -> Result<Found, String> {
        if path.len() == 1 {
            return self.resolve_in(module, &path[0], query);
        }
        let (last, parent) = path.split_last().unwrap();
        match self.absolute(module, parent) {
            Some((krate, parent)) => {
                // A path through a type (`Enum::Variant`) is not a module.
                let target = self.module(krate, &parent)?;
                self.resolve_in(target, last, query)
            }
            None => {
                // The first segment may be a name `use`d into `module` (a module alias).
                if let Some(Found::External(mut prefix)) = self.binding(module, &path[0], query)? {
                    prefix.extend(path[1..].iter().cloned());
                    return Ok(Found::External(prefix));
                }
                Ok(Found::External(path.to_vec()))
            }
        }
    }

    /// `path`, written in `module`, as a module of an indexed crate, if it is one.
    pub(super) fn absolute(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<(&'static str, Vec<String>)> {
        let m = &self.modules[module];
        let (first, rest) = path.split_first()?;
        let mut base = match first.as_str() {
            "crate" => (m.krate, Vec::new()),
            "self" => (m.krate, m.path.clone()),
            "super" => (m.krate, m.path[..m.path.len().checked_sub(1)?].to_vec()),
            name if m
                .items
                .iter()
                .any(|item| matches!(item, Item::Mod(item) if item.ident == name)) =>
            {
                let mut path = m.path.clone();
                path.push(name.to_string());
                (m.krate, path)
            }
            name => (self.crate_dir(name)?.0, Vec::new()),
        };
        for segment in rest {
            if segment == "super" {
                base.1.pop()?;
            } else {
                base.1.push(segment.clone());
            }
        }
        Some(base)
    }
}

/// Whether `item` defines the type or trait `name`.
fn defines(item: &Item, name: &str) -> bool {
    match item {
        Item::Struct(item) => item.ident == name,
        Item::Enum(item) => item.ident == name,
        Item::Type(item) => item.ident == name,
        Item::Trait(item) => item.ident == name,
        Item::Union(item) => item.ident == name,
        Item::Const(item) => item.ident == name,
        _ => false,
    }
}

/// Each path `tree` imports, with the name it binds (`None` for a glob).
pub(super) fn uses(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    f: &mut impl FnMut(Vec<String>, Option<String>),
) {
    match tree {
        UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            uses(&path.tree, prefix, f);
            prefix.pop();
        }
        UseTree::Name(name) => {
            let mut path = prefix.clone();
            if name.ident != "self" {
                path.push(name.ident.to_string());
            }
            let alias = path.last().cloned();
            f(path, alias);
        }
        UseTree::Rename(rename) => {
            let mut path = prefix.clone();
            if rename.ident != "self" {
                path.push(rename.ident.to_string());
            }
            f(path, Some(rename.rename.to_string()));
        }
        UseTree::Glob(_) => f(prefix.clone(), None),
        UseTree::Group(group) => {
            for tree in &group.items {
                uses(tree, prefix, f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn trait_name_does_not_open_a_differently_cased_module() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("crates/horizon-core/src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("lib.rs"),
            "mod extension; pub use extension::Extension;",
        )
        .unwrap();
        fs::write(src.join("extension.rs"), "pub trait Extension {}").unwrap();

        let mut index = Index::new(root.path(), &[]);
        index.module("horizon_core", &["extension".into()]).unwrap();
        assert!(index.module("horizon_core", &["Extension".into()]).is_err());
    }

    /// A `Target` re-exported through seventy modules: resolving it from the
    /// head runs out of depth, from the tail it does not.
    fn chain_root(test: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("index-depth-chain-{test}-{}", std::process::id()));
        let src = root.join("crates/horizon-core/src");
        std::fs::create_dir_all(&src).unwrap();
        let mut lib = String::new();
        for i in 0..70 {
            lib.push_str(&format!(
                "pub mod m{i} {{ pub use crate::m{}::Target; }}\n",
                i + 1
            ));
        }
        lib.push_str("pub mod m70 { pub struct Target; }\n");
        std::fs::write(src.join("lib.rs"), lib).unwrap();
        root
    }

    #[test]
    fn depth_limited_resolution_is_not_cached_as_a_success() {
        let root = chain_root("depth");
        let mut index = Index::new(&root, &[]);
        let head = index.module("horizon_core", &["m0".to_string()]).unwrap();
        let tail = index.module("horizon_core", &["m69".to_string()]).unwrap();
        // Through seventy re-exports the depth limit refuses the lookup...
        let deep = match index.resolve(head, "Target") {
            Err(error) => error,
            Ok(_) => panic!("seventy re-exports should run out of depth"),
        };
        assert!(deep.contains("depth limit"), "{deep}");
        // ...and refusing it again proves no truncated answer was cached.
        assert!(index.resolve(head, "Target").is_err());
        // The same name from the shallow end resolves to the struct, twice
        // (the second time through the caches), to that same item.
        let shallow = index.resolve(tail, "Target").unwrap();
        let Found::Item(id) = shallow else {
            panic!("Target should resolve to its struct");
        };
        let Item::Struct(item) = index.item(id) else {
            panic!("Target should be the struct in m70");
        };
        assert_eq!(item.ident, "Target");
        let api = index.module("horizon_core", &[]).unwrap();
        let by_path = index
            .resolve_path(
                api,
                &["crate".to_string(), "m69".to_string(), "Target".to_string()],
            )
            .unwrap();
        assert!(matches!(by_path, Found::Item(found) if found == id));
        assert!(matches!(
            index.resolve(tail, "Target").unwrap(),
            Found::Item(found) if found == id
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn single_segment_crate_imports_resolve_without_masking_alias_cycles() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("crates/horizon-core/src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("lib.rs"),
            "use std; use std::collections::HashMap as Map;
             use core as c; use c::fmt::Debug as Trait;
             use B as A; use A as B;",
        )
        .unwrap();
        let mut index = Index::new(root.path(), &[]);
        let module = index.module("horizon_core", &[]).unwrap();
        assert!(matches!(
            index.resolve(module, "Map"),
            Ok(Found::External(path)) if path == ["std", "collections", "HashMap"]
        ));
        assert!(matches!(
            index.resolve(module, "Trait"),
            Ok(Found::External(path)) if path == ["core", "fmt", "Debug"]
        ));
        assert!(matches!(
            index.resolve(module, "A"),
            Err(error) if error.contains("imports itself")
        ));
    }

    #[test]
    fn recursive_prefix_is_not_an_external_crate_or_a_cached_alias() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("crates/horizon-core/src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("lib.rs"),
            "use other::a as cycle; use cycle::b as other;
             use std::collections as good; use good::HashMap as Map;",
        )
        .unwrap();
        let mut index = Index::new(root.path(), &[]);
        let module = index.module("horizon_core", &[]).unwrap();
        let path = ["cycle".into(), "Thing".into()];
        assert!(matches!(
            index.resolve_path(module, &path),
            Err(error) if error.contains("imports itself")
        ));
        assert!(matches!(
            index.resolve(module, "Map"),
            Ok(Found::External(path)) if path == ["std", "collections", "HashMap"]
        ));
        assert!(index.resolve(module, "other").is_err());
        assert!(index.resolve(module, "cycle").is_err());
        assert!(index.resolve_path(module, &path).is_err());
    }

    #[test]
    fn depth_limited_prefix_resolves_fully_from_a_shallower_sibling() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("crates/horizon-core/src");
        fs::create_dir_all(&src).unwrap();
        let mut lib = String::new();
        for i in 0..64 {
            lib.push_str(&format!("use A{} as A{i};\n", i + 1));
        }
        lib.push_str("use std::collections as A64; use A64::HashSet as Set;");
        fs::write(src.join("lib.rs"), lib).unwrap();
        let mut index = Index::new(root.path(), &[]);
        let module = index.module("horizon_core", &[]).unwrap();
        let path = ["A0".into(), "HashMap".into()];
        assert!(matches!(
            index.resolve_path(module, &path),
            Err(error) if error.contains("depth limit")
        ));
        assert!(matches!(
            index.resolve(module, "Set"),
            Ok(Found::External(path)) if path == ["std", "collections", "HashSet"]
        ));
        assert!(matches!(
            index.resolve_path(module, &path),
            Ok(Found::External(path)) if path == ["std", "collections", "HashMap"]
        ));
    }

    #[test]
    fn clear_resolutions_drops_cached_answers() {
        let root = chain_root("clear");
        let mut index = Index::new(&root, &[]);
        let tail = index.module("horizon_core", &["m69".to_string()]).unwrap();
        index.resolve(tail, "Target").unwrap();
        assert!(!index.resolved.is_empty());
        index.clear_resolutions();
        assert!(index.resolved.is_empty() && index.resolved_paths.is_empty());
        assert!(index.resolve(tail, "Target").is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
}
