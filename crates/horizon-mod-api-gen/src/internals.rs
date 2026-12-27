//! The staged internals view (arismoko/horizon#589). Source copies only: the working tree keeps its visibility.
use crate::{game_modules::Parses, source::owner};
use proc_macro2::Span;
use quote::{ToTokens, quote};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::{Fields, ImplItem, Item, Visibility, ext::IdentExt, spanned::Spanned, visit::Visit};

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

struct Source {
    path: PathBuf,
    text: String,
    lines: Vec<usize>,
    /// Shared, so a pass can walk the items while it edits the source.
    parsed: Rc<syn::File>,
    edits: BTreeMap<usize, (usize, &'static str)>,
    annotations: BTreeMap<usize, (usize, String)>,
}

impl Source {
    fn rendered(mut self) -> String {
        let mut edits = Vec::new();
        for (start, (end, _)) in self.edits {
            edits.push((
                start,
                1,
                end,
                if start == end { "pub " } else { "pub" }.to_owned(),
            ));
        }
        for (start, (end, text)) in self.annotations {
            edits.push((start, 0, end, text));
        }
        edits.sort_by_key(|(start, order, _, _)| (*start, *order));
        for (start, _, end, text) in edits.into_iter().rev() {
            self.text.replace_range(start..end, &text);
        }
        self.text
    }

    fn offset(&self, position: proc_macro2::LineColumn) -> usize {
        crate::source::offset(&self.text, &self.lines, position)
    }

    fn annotate(&mut self, attrs: &[syn::Attribute], start: Span, kind: &str, path: &str) {
        let note = format!("horizon-internal:{kind}:{path}");
        let attr = format!("#[deprecated(note = {note:?})]\n");
        // Replace an existing deprecation rather than creating a duplicate attribute.
        let existing = attrs.iter().find(|attr| attr.path().is_ident("deprecated"));
        let (start, end) = existing.map_or_else(
            || {
                let offset = self.offset(start.start());
                (offset, offset)
            },
            |attr| {
                (
                    self.offset(attr.span().start()),
                    self.offset(attr.span().end()),
                )
            },
        );
        self.annotations.insert(start, (end, attr));
    }

    fn public(&mut self, vis: &Visibility, start: Span, kind: &'static str) {
        if matches!(vis, Visibility::Public(_)) {
            return;
        }
        let (start, end) = match vis {
            Visibility::Inherited => (self.offset(start.start()), self.offset(start.start())),
            _ => (
                self.offset(vis.span().start()),
                self.offset(vis.span().end()),
            ),
        };
        self.edits.insert(start, (end, kind));
    }
}

type EntryKey = (String, &'static str, String);

#[derive(Clone, Default)]
struct TypeUses {
    paths: BTreeSet<String>,
    parameters: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for TypeUses {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() {
            let path = ty
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            self.paths.insert(if ty.path.leading_colon.is_some() {
                format!("::{path}")
            } else {
                path
            });
        }
        syn::visit::visit_type_path(self, ty);
    }

    // A `dyn Trait` names a listed trait: the object crosses as its method table. A bound of
    // a generic does not.
    fn visit_type_trait_object(&mut self, object: &'ast syn::TypeTraitObject) {
        for bound in &object.bounds {
            if let syn::TypeParamBound::Trait(bound) = bound
                && bound.path.leading_colon.is_none()
                && bound
                    .path
                    .segments
                    .iter()
                    .all(|s| matches!(s.arguments, syn::PathArguments::None))
            {
                self.paths.insert(
                    bound
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                );
            }
        }
        syn::visit::visit_type_trait_object(self, object);
    }

    fn visit_type_param(&mut self, param: &'ast syn::TypeParam) {
        self.parameters.insert(param.ident.to_string());
        syn::visit::visit_type_param(self, param);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        struct Calls<'a>(&'a mut BTreeSet<String>);
        impl<'ast> Visit<'ast> for Calls<'_> {
            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                if let syn::Expr::Path(path) = &*call.func {
                    self.0.insert(
                        path.path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .collect::<Vec<_>>()
                            .join("::"),
                    );
                }
                syn::visit::visit_expr_call(self, call);
            }
            fn visit_item(&mut self, _: &'ast Item) {}
        }
        Calls(&mut self.paths).visit_block(block);
    }
    fn visit_expr(&mut self, _: &'ast syn::Expr) {}
    fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {}
}

impl TypeUses {
    fn item(item: &Item) -> Self {
        let mut uses = Self::default();
        uses.visit_item(item);
        uses
    }
}

#[derive(Default)]
struct Pass {
    /// Every file read, parsed once for the module walks, the edits and the name index.
    parses: Rc<Parses>,
    sources: Vec<Source>,
    /// Each loaded file's index in `sources`, by the path it was loaded with.
    indices: HashMap<PathBuf, usize>,
    /// The library root of each lower crate visited, from its manifest.
    libraries: HashMap<String, PathBuf>,
    /// By path, kind and condition: a field and a method of one name are two entries, and so are
    /// two guarded alternatives of one item.
    entries: BTreeMap<EntryKey, Internal>,
    uses: BTreeMap<EntryKey, (String, TypeUses)>,
    staged_exports: BTreeSet<String>,
    /// The conditions of the module being visited.
    cfg: Vec<String>,
    /// Widening only: the items and fields visited are made public and listed nowhere, for a
    /// lower-crate shape the wasm internals table walks (arismoko/horizon#589 W).
    reaching: bool,
    discovery: bool,
    extensions: Vec<Extension>,
    /// The list alone is wanted: no edit is kept, and files are read side by side.
    listing: bool,
    /// The name index, where an earlier step already read the game's crate into it.
    shapes: Option<Shapes>,
}

/// The game's crate, by its library name.
const GAME_CRATE: &str = "horizon_client";

/// `items` in one run per reader.
fn runs<T>(items: &[T]) -> Vec<&[T]> {
    let length = items.len().div_ceil(crate::source::reader_count()).max(1);
    items.chunks(length).collect()
}

/// A line of `internals.txt` that names a type in the file its methods were split into: `path` is
/// the line's, `items` are that module's, and its parent `home` declares the type.
struct Extension {
    path: String,
    file: usize,
    home: String,
    home_cfg: String,
    ident: String,
    cfg: Vec<String>,
    items: Vec<Item>,
}

/// What a module's own items and imports name, with `self` and `super`, but not what its globs do.
fn bound(items: &[Item]) -> Result<Scope, String> {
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

/// The first segments of a signature's paths, and its macros as `name!`.
#[derive(Default)]
struct Names(BTreeSet<String>);

impl<'ast> Visit<'ast> for Names {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.leading_colon.is_none() {
            self.0.insert(path.segments[0].ident.unraw().to_string());
        }
        syn::visit::visit_path(self, path);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.0.insert(format!("{}!", mac.path.to_token_stream()));
    }
}

/// Crates whose types are the mod API's own: their fields stay private in every build.
const API_CRATES: &[&str] = &["mod_api"];

// Only test-only declarations are excluded. Other cfgs keep their spelling and visibility, and
// each entry records them: changing visibility doesn't select an OS or feature for the build.
use mod_source::modules::{ModuleFile, conditions, test_only};

/// The attributes a layout's signature keeps: which fields exist, and whether another crate may
/// build it.
fn clean_attrs(attrs: &mut Vec<syn::Attribute>) {
    attrs.retain(|attr| {
        attr.path().is_ident("cfg")
            || attr.path().is_ident("cfg_attr")
            || attr.path().is_ident("non_exhaustive")
    });
}

fn clean_fields(fields: &Fields) -> Fields {
    let mut fields = fields.clone();
    match &mut fields {
        Fields::Named(fields) => {
            fields.named = fields
                .named
                .iter()
                .filter(|field| !test_only(&field.attrs))
                .cloned()
                .collect()
        }
        Fields::Unnamed(fields) => {
            fields.unnamed = fields
                .unnamed
                .iter()
                .filter(|field| !test_only(&field.attrs))
                .cloned()
                .collect()
        }
        Fields::Unit => {}
    }
    for field in &mut fields {
        clean_attrs(&mut field.attrs);
        field.vis = Visibility::Inherited;
    }
    fields
}

/// A trait's signature: its items without docs, defaults or visibility, which are not contract.
fn trait_signature(value: &syn::ItemTrait) -> syn::ItemTrait {
    let mut signature = value.clone();
    signature.attrs.clear();
    signature.vis = Visibility::Inherited;
    for member in &mut signature.items {
        match member {
            syn::TraitItem::Fn(method) => {
                method.attrs.retain(|attr| !attr.path().is_ident("doc"));
                method.default = None;
                method.semi_token = Some(Default::default());
            }
            syn::TraitItem::Const(value) => value.attrs.retain(|attr| !attr.path().is_ident("doc")),
            syn::TraitItem::Type(value) => value.attrs.retain(|attr| !attr.path().is_ident("doc")),
            _ => {}
        }
    }
    signature
}

pub(crate) fn shape_signature(item: &Item) -> Option<Item> {
    match item {
        Item::Trait(value) => Some(Item::Trait(trait_signature(value))),
        Item::Type(value) => {
            let mut value = value.clone();
            value.attrs.clear();
            value.vis = Visibility::Inherited;
            Some(Item::Type(value))
        }
        Item::Struct(value) => {
            let mut value = value.clone();
            value
                .attrs
                .retain(|attr| attr.path().is_ident("non_exhaustive"));
            value.vis = Visibility::Inherited;
            value.fields = clean_fields(&value.fields);
            Some(Item::Struct(value))
        }
        Item::Enum(value) => {
            let mut value = value.clone();
            value
                .attrs
                .retain(|attr| attr.path().is_ident("non_exhaustive"));
            value.vis = Visibility::Inherited;
            value.variants = value
                .variants
                .iter()
                .filter(|variant| !test_only(&variant.attrs))
                .cloned()
                .collect();
            for variant in &mut value.variants {
                clean_attrs(&mut variant.attrs);
                variant.fields = clean_fields(&variant.fields);
            }
            Some(Item::Enum(value))
        }
        _ => None,
    }
}

/// A listed signature's hash: what a mod's declaration pins.
pub(crate) fn signature_hash(signature: &str) -> String {
    Sha256::digest(signature.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn configuration(outer: &[String], attrs: &[syn::Attribute]) -> String {
    let all: Vec<String> = outer.iter().cloned().chain(conditions(attrs)).collect();
    match &all[..] {
        [] => String::new(),
        [one] => one.clone(),
        many => format!("all({})", many.join(", ")),
    }
}

/// A type's declaration, as its entry lists it.
struct Definition {
    module: String,
    kind: &'static str,
    cfg: String,
    signature: String,
    uses: TypeUses,
}

#[derive(Default)]
struct Scope {
    names: BTreeSet<String>,
    imports: BTreeMap<String, Vec<String>>,
    globs: BTreeSet<String>,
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
struct NameIndex {
    scopes: BTreeMap<String, Scope>,
    definitions: BTreeMap<String, Vec<Definition>>,
}

impl NameIndex {
    /// The names one module file declares.
    fn of(file: &ModuleFile, parsed: &syn::File) -> Self {
        let mut names = Self::default();
        names.items(&file.module, &file.cfg, &parsed.items);
        names
    }

    /// Adds the names of a later file.
    fn merge(&mut self, later: Self) {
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
struct Shapes {
    /// The pass's parsed files; without them, a crate's files are read side by side.
    parses: Option<Rc<Parses>>,
    roots: BTreeMap<String, PathBuf>,
    loaded: BTreeSet<String>,
    names: NameIndex,
}

impl Shapes {
    fn new(root: &Path, parses: Option<Rc<Parses>>) -> Result<Self, String> {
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

    fn resolve(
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

/// The file at `path`, parsed with the game's generated module lists expanded.
fn read_source(path: &Path) -> Result<syn::File, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::game_modules::parse(path, &text)
}

/// [`read_source`] without function bodies, for a reader of declarations.
fn read_outline(path: &Path) -> Result<syn::File, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::game_modules::parse_outline(path, &text)
}

fn type_path(module: &str, ident: &syn::Ident, generics: &syn::Generics) -> String {
    let (_, arguments, _) = generics.split_for_impl();
    let ty: syn::Type = syn::parse_quote!(#ident #arguments);
    format!("{module}::{}", owner(&ty))
}

impl Pass {
    fn load(&mut self, path: &Path) -> Result<usize, String> {
        if let Some(&index) = self.indices.get(path) {
            return Ok(index);
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Staged source copies materialize directory-derived declarations before widening them.
        // Store that same text so source spans and edits still address the exact bytes parsed.
        let text = crate::game_modules::expand(path, &text)?;
        let parsed = if self.listing && self.reaching {
            Rc::new(crate::game_modules::parse_outline(path, &text)?)
        } else {
            self.parses.expanded(path, text.clone())?
        };
        let lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let index = self.sources.len();
        self.sources.push(Source {
            path: path.to_owned(),
            text,
            parsed: Rc::clone(&parsed),
            lines,
            edits: BTreeMap::new(),
            annotations: BTreeMap::new(),
        });
        self.indices.insert(path.to_owned(), index);
        if self.listing {
            return Ok(index);
        }
        // A loaded staging unit may have widened fields or methods whose signatures
        // were not catalogued (layout-only traversal). Give its concrete type declarations the
        // same visibility, independently of whether their layouts can cross the ABI.
        // Macro-generated declarations need the equivalent rule on expansion tokens.
        fn declarations(source: &mut Source, tokens: proc_macro2::TokenStream) {
            use proc_macro2::TokenTree;
            let tokens: Vec<_> = tokens.into_iter().collect();
            for (index, token) in tokens.iter().enumerate() {
                if let TokenTree::Group(group) = token {
                    declarations(source, group.stream());
                }
                if let TokenTree::Ident(keyword) = token
                    && matches!(
                        keyword.to_string().as_str(),
                        "struct" | "enum" | "trait" | "union"
                    )
                    && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                    && !matches!(index.checked_sub(1).and_then(|i| tokens.get(i)), Some(TokenTree::Ident(previous)) if previous == "pub")
                {
                    let visibility = if index >= 2
                        && matches!(&tokens[index - 2], TokenTree::Ident(previous) if previous == "pub")
                        && matches!(&tokens[index - 1], TokenTree::Group(_))
                    {
                        syn::parse2(tokens[index - 2..index].iter().cloned().collect())
                            .expect("restricted macro visibility")
                    } else {
                        Visibility::Inherited
                    };
                    // `$vis struct` is unsupported: inserting `pub` here would produce `$vis pub struct`.
                    source.public(&visibility, keyword.span(), "macro type");
                }
            }
        }
        struct StagedTypes<'a>(&'a mut Source);
        impl<'ast> syn::visit::Visit<'ast> for StagedTypes<'_> {
            fn visit_block(&mut self, _: &'ast syn::Block) {}
            fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
                if !test_only(&item.attrs) {
                    syn::visit::visit_item_mod(self, item);
                }
            }
            fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.struct_token.span(), "struct");
            }
            fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.enum_token.span(), "enum");
            }
            fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.union_token.span(), "union");
            }
            fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
                if test_only(&item.attrs) {
                    return;
                }
                // `unsafe trait` is unsupported: keyword insertion would produce `unsafe pub trait`, not `pub unsafe trait`.
                self.0.public(&item.vis, item.trait_token.span(), "trait");
            }
            fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
                if item.mac.path.is_ident("macro_rules") {
                    let tokens: Vec<_> = item.mac.tokens.clone().into_iter().collect();
                    for window in tokens.windows(3) {
                        if matches!(&window[0], proc_macro2::TokenTree::Punct(p) if p.as_char() == '=')
                            && matches!(&window[1], proc_macro2::TokenTree::Punct(p) if p.as_char() == '>')
                            && let proc_macro2::TokenTree::Group(group) = &window[2]
                        {
                            declarations(self.0, group.stream());
                        }
                    }
                }
            }
        }
        syn::visit::Visit::visit_file(&mut StagedTypes(&mut self.sources[index]), &parsed);
        Ok(index)
    }

    /// Makes a declaration in `file` public, unless only the list is wanted.
    fn publish(&mut self, file: usize, vis: &Visibility, start: Span, kind: &'static str) {
        if !self.listing {
            self.sources[file].public(vis, start, kind);
        }
    }

    fn entry(
        &mut self,
        module: &str,
        path: &str,
        kind: &'static str,
        attrs: &[syn::Attribute],
        tokens: impl ToTokens,
        uses: TypeUses,
    ) {
        if self.reaching {
            return;
        }
        let cfg = configuration(&self.cfg, attrs);
        let signature = tokens.to_token_stream().to_string();
        self.record(module, path, kind, cfg, signature, uses);
    }

    fn record(
        &mut self,
        module: &str,
        path: &str,
        kind: &'static str,
        cfg: String,
        signature: String,
        uses: TypeUses,
    ) {
        let hash = signature_hash(&signature);
        let key = (path.to_owned(), kind, cfg.clone());
        self.uses.insert(key.clone(), (module.to_owned(), uses));
        self.entries.insert(
            key,
            Internal {
                path: path.to_owned(),
                kind,
                cfg,
                signature,
                hash,
                shape_only: false,
                opaque_reason: None,
                refs: BTreeMap::new(),
            },
        );
    }

    fn fields(
        &mut self,
        file: usize,
        module: &str,
        path: &str,
        fields: &Fields,
        generics: &syn::Generics,
        widen: bool,
    ) {
        for (index, field) in fields.iter().enumerate() {
            if test_only(&field.attrs) {
                continue;
            }
            let name = field
                .ident
                .as_ref()
                .map_or_else(|| index.to_string(), ToString::to_string);
            if widen {
                let start = field
                    .ident
                    .as_ref()
                    .map_or_else(|| field.ty.span(), |ident| ident.span());
                self.publish(file, &field.vis, start, "field");
            }
            if self.discovery {
                self.sources[file].annotate(
                    &field.attrs,
                    field.span(),
                    "field",
                    &format!("{path}::{name}"),
                );
            }
            let mut uses = TypeUses::default();
            uses.parameters
                .extend(generics.type_params().map(|param| param.ident.to_string()));
            uses.visit_type(&field.ty);
            self.entry(
                module,
                &format!("{path}::{name}"),
                "field",
                &field.attrs,
                &field.ty,
                uses,
            );
        }
    }

    /// A member of `block`: its fingerprint includes the `impl`'s generics and bounds, which decide
    /// who may call it as much as its own signature does. Names in `hidden` are not `module`'s.
    fn member(
        &mut self,
        file: usize,
        module: &str,
        path: &str,
        block: &syn::ItemImpl,
        item: &ImplItem,
        hidden: &BTreeSet<String>,
    ) {
        let (impl_generics, self_ty) = (&block.generics, &block.self_ty);
        let where_clause = &impl_generics.where_clause;
        let mut uses = TypeUses::default();
        uses.visit_generics(impl_generics);
        uses.visit_type(self_ty);
        uses.visit_impl_item(item);
        uses.paths
            .retain(|path| !hidden.contains(path.split("::").next().expect("a path")));
        match item {
            ImplItem::Fn(method) if !test_only(&method.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &method.attrs,
                        method.span(),
                        "method",
                        &format!("{path}::{}", method.sig.ident),
                    );
                }
                self.publish(file, &method.vis, method.sig.span(), "method");
                let sig = &method.sig;
                self.entry(
                    module,
                    &format!("{path}::{}", method.sig.ident),
                    "method",
                    &method.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { #sig }),
                    uses,
                );
            }
            ImplItem::Const(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "const",
                        &format!("{path}::{}", value.ident),
                    );
                }
                self.publish(file, &value.vis, value.const_token.span(), "const");
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                self.entry(
                    module,
                    &format!("{path}::{ident}"),
                    "const",
                    &value.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { const #ident #generics: #ty }),
                    uses,
                );
            }
            ImplItem::Type(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "type",
                        &format!("{path}::{}", value.ident),
                    );
                }
                self.publish(file, &value.vis, value.type_token.span(), "type");
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                self.entry(
                    module,
                    &format!("{path}::{ident}"),
                    "type",
                    &value.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { type #ident #generics = #ty; }),
                    uses,
                );
            }
            _ => {}
        }
    }

    // Does not visit expressions or blocks: local items, macros, uses and trait impls stay intact.
    fn items(&mut self, file: usize, module: &str, items: &[Item]) {
        for item in items {
            self.item(file, module, item, true);
        }
    }

    fn item(&mut self, file: usize, module: &str, item: &Item, children: bool) {
        macro_rules! expose {
            ($value:expr, $kind:literal, $start:expr, $signature:expr) => {{
                let value = $value;
                if test_only(&value.attrs) {
                    return;
                }
                let path = format!("{module}::{}", value.ident);
                if self.discovery {
                    self.sources[file].annotate(&value.attrs, value.span(), $kind, &path);
                }
                self.publish(file, &value.vis, $start, $kind);
                self.entry(
                    module,
                    &path,
                    $kind,
                    &value.attrs,
                    $signature,
                    TypeUses::item(item),
                );
                path
            }};
        }
        match item {
            Item::Fn(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "fn",
                        &format!("{module}::{}", value.sig.ident),
                    );
                }
                self.publish(file, &value.vis, value.sig.span(), "fn");
                self.entry(
                    module,
                    &format!("{module}::{}", value.sig.ident),
                    "fn",
                    &value.attrs,
                    &value.sig,
                    TypeUses::item(item),
                );
            }
            Item::Struct(value) => {
                let (ident, generics) = (&value.ident, &value.generics);
                let signature = shape_signature(item).expect("a struct");
                expose!(value, "struct", value.struct_token.span(), signature);
                if children || self.reaching {
                    self.fields(
                        file,
                        module,
                        &type_path(module, ident, generics),
                        &value.fields,
                        &value.generics,
                        true,
                    );
                }
            }
            Item::Union(value) => {
                let (ident, generics) = (&value.ident, &value.generics);
                let mut signature = value.clone();
                signature.attrs.clear();
                signature.vis = Visibility::Inherited;
                let Fields::Named(fields) = clean_fields(&Fields::Named(signature.fields)) else {
                    unreachable!()
                };
                signature.fields = fields;
                expose!(value, "struct", value.union_token.span(), signature);
                if children || self.reaching {
                    self.fields(
                        file,
                        module,
                        &type_path(module, ident, generics),
                        &Fields::Named(value.fields.clone()),
                        &value.generics,
                        true,
                    );
                }
            }
            Item::Enum(value) => {
                let signature = shape_signature(item).expect("an enum");
                let path = expose!(value, "enum", value.enum_token.span(), signature);
                if children {
                    for variant in &value.variants {
                        if !test_only(&variant.attrs) {
                            self.fields(
                                file,
                                module,
                                &format!("{path}::{}", variant.ident),
                                &variant.fields,
                                &value.generics,
                                false,
                            );
                        }
                    }
                }
            }
            Item::Const(value) if value.ident != "_" => {
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                expose!(
                    value,
                    "const",
                    value.const_token.span(),
                    quote!(const #ident #generics: #ty)
                );
            }
            Item::Static(value) => {
                let (ident, mutability, ty) = (&value.ident, &value.mutability, &value.ty);
                expose!(
                    value,
                    "static",
                    value.static_token.span(),
                    quote!(static #mutability #ident: #ty)
                );
            }
            Item::Type(value) => {
                let mut signature = value.clone();
                signature.attrs.clear();
                signature.vis = Visibility::Inherited;
                expose!(value, "type", value.type_token.span(), signature);
            }
            Item::Trait(value) => {
                let signature = trait_signature(value);
                expose!(value, "trait", value.trait_token.span(), signature);
            }
            Item::Mod(value) => {
                let ident = &value.ident;
                let path = expose!(value, "mod", value.mod_token.span(), quote!(mod #ident));
                if children && let Some((_, items)) = &value.content {
                    let outer = self.cfg.len();
                    self.cfg.extend(conditions(&value.attrs));
                    self.items(file, &path, items);
                    self.cfg.truncate(outer);
                }
            }
            Item::Impl(value) if children && value.trait_.is_none() && !test_only(&value.attrs) => {
                let path = format!("{module}::{}", owner(&value.self_ty));
                let outer = self.cfg.len();
                self.cfg.extend(conditions(&value.attrs));
                for member in &value.items {
                    self.member(file, module, &path, value, member, &BTreeSet::new());
                }
                self.cfg.truncate(outer);
            }
            _ => {}
        }
    }

    fn library(&mut self, root: &Path, krate: &str) -> Result<PathBuf, String> {
        if let Some(lib) = self.libraries.get(krate) {
            return Ok(lib.clone());
        }
        let (_, lib) = crate::source::crate_root(root, krate)?;
        self.libraries.insert(krate.to_owned(), lib.clone());
        Ok(lib)
    }

    /// An explicit internals entry names an item. A replacement's body can use other items
    /// in the source module, so a marker passes the module path and widens it as a unit.
    fn lower(&mut self, root: &Path, path: &str, whole_module: bool) -> Result<(), String> {
        self.cfg.clear();
        let parsed: syn::Path = syn::parse_str(path).map_err(|e| format!("invalid path: {e}"))?;
        let mut segments = parsed.segments.iter().peekable();
        let crate_name = segments.next().ok_or("empty path")?.ident.to_string();
        let lib = self.library(root, &crate_name)?;
        let mut file = self.load(&lib)?;
        let mut dir = self.sources[file]
            .path
            .parent()
            .expect("source parent")
            .to_owned();
        let mut tree = Rc::clone(&self.sources[file].parsed);
        let mut items: &[Item] = &tree.items;
        let mut module = crate_name;
        let (mut home_cfg, mut inline, mut guarded) = (String::new(), false, false);
        while let Some(segment) = segments.next() {
            let ident = &segment.ident;
            let child = items.iter().find_map(|item| match item {
                Item::Mod(value) if value.ident == *ident && !test_only(&value.attrs) => {
                    Some((item, value))
                }
                _ => None,
            });
            if let Some((item, child)) = child {
                self.item(file, &module, item, false);
                module = format!("{module}::{ident}");
                if !whole_module && segments.peek().is_none() {
                    return Ok(());
                }
                home_cfg = configuration(&self.cfg, &[]);
                self.cfg.extend(conditions(&child.attrs));
                inline = child.content.is_some();
                if let Some((_, inner)) = &child.content {
                    items = inner;
                    dir = dir.join(ident.to_string());
                } else {
                    let explicit = child.attrs.iter().find_map(|attr| match &attr.meta {
                        syn::Meta::NameValue(value) if attr.path().is_ident("path") => {
                            match &value.value {
                                syn::Expr::Lit(syn::ExprLit {
                                    lit: syn::Lit::Str(path),
                                    ..
                                }) => Some(path.value()),
                                _ => None,
                            }
                        }
                        _ => None,
                    });
                    let child_path = if let Some(relative) = explicit {
                        self.sources[file]
                            .path
                            .parent()
                            .expect("source parent")
                            .join(relative)
                    } else if dir.join(format!("{ident}.rs")).is_file() {
                        dir.join(format!("{ident}.rs"))
                    } else {
                        dir.join(ident.to_string()).join("mod.rs")
                    };
                    dir = if child_path.file_name().is_some_and(|name| name == "mod.rs") {
                        child_path.parent().expect("source parent").to_owned()
                    } else {
                        child_path.with_extension("")
                    };
                    file = self.load(&child_path)?;
                    tree = Rc::clone(&self.sources[file].parsed);
                    items = &tree.items;
                    guarded |= tree.attrs.iter().any(|attr| {
                        attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr")
                    });
                }
                continue;
            }
            if whole_module {
                return Err("module not found".into());
            }
            let Some(member) = segments.next() else {
                let selected = items.iter().find(|item| match item {
                    Item::Fn(value) => value.sig.ident == *ident && !test_only(&value.attrs),
                    Item::Struct(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Enum(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Union(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Const(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Static(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Type(value) => value.ident == *ident && !test_only(&value.attrs),
                    Item::Trait(value) => value.ident == *ident && !test_only(&value.attrs),
                    _ => false,
                });
                let Some(selected) = selected else {
                    let extends = items.iter().any(|item| {
                        matches!(item, Item::Impl(block) if block.trait_.is_none()
                            && matches!(&*block.self_ty, syn::Type::Path(ty)
                                if ty.path.segments.last().is_some_and(|ty| ty.ident == *ident)))
                    });
                    let Some((home, _)) = module.rsplit_once("::").filter(|_| extends) else {
                        return Err("item not found".into());
                    };
                    if self.reaching {
                        return Err("item not found".into());
                    }
                    if inline {
                        return Err("its methods are in an inline module, not a file".into());
                    }
                    if guarded {
                        return Err("its file, or one above it, starts with a `#![cfg]`".into());
                    }
                    self.extensions.push(Extension {
                        path: path.to_owned(),
                        file,
                        home: home.to_owned(),
                        home_cfg,
                        ident: ident.to_string(),
                        cfg: self.cfg.clone(),
                        items: items.to_vec(),
                    });
                    return Ok(());
                };
                self.item(file, &module, selected, false);
                return Ok(());
            };
            if segments.next().is_none() {
                let member_name = &member.ident;
                let mut found = false;
                for item in items {
                    if let Item::Impl(block) = item
                        && block.trait_.is_none()
                        && !test_only(&block.attrs)
                        && let syn::Type::Path(ty) = &*block.self_ty
                        && ty
                            .path
                            .segments
                            .last()
                            .is_some_and(|part| part.ident == *ident)
                    {
                        for member in &block.items {
                            let matches = match member {
                                ImplItem::Fn(value) => {
                                    value.sig.ident == *member_name && !test_only(&value.attrs)
                                }
                                ImplItem::Const(value) => {
                                    value.ident == *member_name && !test_only(&value.attrs)
                                }
                                ImplItem::Type(value) => {
                                    value.ident == *member_name && !test_only(&value.attrs)
                                }
                                _ => false,
                            };
                            if matches {
                                self.member(
                                    file,
                                    &module,
                                    &format!("{module}::{}", owner(&block.self_ty)),
                                    block,
                                    member,
                                    &BTreeSet::new(),
                                );
                                found = true;
                            }
                        }
                    }
                }
                if found {
                    for item in items {
                        if matches!(item, Item::Struct(value) if value.ident == *ident)
                            || matches!(item, Item::Enum(value) if value.ident == *ident)
                            || matches!(item, Item::Union(value) if value.ident == *ident)
                        {
                            self.item(file, &module, item, false);
                        }
                    }
                    return Ok(());
                }
            }
            return Err("item not found".into());
        }
        if whole_module {
            self.whole(file, &module, items)
        } else {
            Err("path names a crate, not an item".into())
        }
    }

    /// `visit` of `items`: all in this pass, or, for a list, one run of them on each core, whose
    /// entries this pass takes over in the items' order. Returns the paths of the [`Extension`]s
    /// those readers found: the syntax trees stay on their threads, so this pass reads them again.
    fn each_run<T: Sync>(
        &mut self,
        items: &[T],
        visit: impl Fn(&mut Pass, &[T]) -> Result<(), String> + Sync,
    ) -> Result<Vec<String>, String> {
        let mut split = Vec::new();
        if !self.listing {
            visit(self, items)?;
            return Ok(split);
        }
        for (entries, uses, extensions) in crate::source::side_by_side(&runs(items), |run| {
            let mut pass = Pass {
                listing: true,
                ..Pass::default()
            };
            visit(&mut pass, run)?;
            let extensions: Vec<_> = pass.extensions.into_iter().map(|it| it.path).collect();
            Ok((pass.entries, pass.uses, extensions))
        })? {
            self.entries.extend(entries);
            self.uses.extend(uses);
            split.extend(extensions);
        }
        Ok(split)
    }

    /// `items`, in `file`, with the fragments they `include!` by a literal path, which rustc
    /// reads relative to the including file (`villager_brain.rs` with
    /// `villager_brain/hostile_sensor.rs`): the fragment's items are the module's too.
    fn whole(&mut self, file: usize, module: &str, items: &[Item]) -> Result<(), String> {
        self.items(file, module, items);
        for item in items {
            let Item::Macro(mac) = item else { continue };
            if !mac.mac.path.is_ident("include") {
                continue;
            }
            let Ok(at) = syn::parse2::<syn::LitStr>(mac.mac.tokens.clone()) else {
                continue;
            };
            let dir = self.sources[file].path.parent().expect("source parent");
            let mut path = PathBuf::new();
            for component in dir.join(at.value()).components() {
                match component {
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        path.pop();
                    }
                    component => path.push(component),
                }
            }
            let fragment = self.load(&path)?;
            let parsed = Rc::clone(&self.sources[fragment].parsed);
            self.whole(fragment, module, &parsed.items)?;
        }
        Ok(())
    }

    /// The methods an [`Extension`] names, listed under the type's own path. Every name in their
    /// signatures has to come from `use super::*`: the same text then means the same in both
    /// modules. Anything else is refused, not resolved.
    fn extend(&mut self, extension: &Extension) -> Result<(), String> {
        let Extension { home, ident, .. } = extension;
        let scope = bound(&extension.items)?;
        if scope.globs != BTreeSet::from(["super".to_owned()]) {
            return Err("its module needs `use super::*` and no other glob import".into());
        }
        let declared = format!("{home}::{ident}");
        let mut types = self.entries.values().filter(|entry| {
            entry.path == declared && matches!(entry.kind, "struct" | "enum") && !entry.shape_only
        });
        match (types.next(), types.next()) {
            (Some(entry), None) if entry.cfg == extension.home_cfg => {}
            (None, _) => return Err(format!("{declared} is not a listed struct or enum")),
            _ => return Err(format!("{declared} depends on a cfg")),
        }
        let before = self.entries.len();
        for item in &extension.items {
            let Item::Impl(block) = item else { continue };
            let syn::Type::Path(ty) = &*block.self_ty else {
                continue;
            };
            let last = ty.path.segments.last().expect("a type's name");
            if block.trait_.is_some() || test_only(&block.attrs) || last.ident.unraw() != *ident {
                continue;
            }
            let plain = ty.qself.is_none()
                && last.ident == *ident
                && ty.path.leading_colon.is_none()
                && ty.path.segments.len() == 1
                && match &last.arguments {
                    syn::PathArguments::None => true,
                    syn::PathArguments::AngleBracketed(arguments) => arguments
                        .args
                        .iter()
                        .all(|argument| matches!(argument, syn::GenericArgument::Lifetime(_))),
                    syn::PathArguments::Parenthesized(_) => false,
                };
            if !plain {
                return Err(format!(
                    "write `impl {ident}`, without a path or type arguments"
                ));
            }
            self.cfg = extension.cfg.clone();
            self.cfg.extend(conditions(&block.attrs));
            let path = format!("{home}::{}", owner(&block.self_ty));
            for member in &block.items {
                let mut names = Names::default();
                names.visit_generics(&block.generics);
                names.visit_type(&block.self_ty);
                let (name, attrs) = match member {
                    ImplItem::Fn(value) => {
                        names.visit_signature(&value.sig);
                        (&value.sig.ident, &value.attrs)
                    }
                    ImplItem::Const(value) => {
                        names.visit_generics(&value.generics);
                        names.visit_type(&value.ty);
                        (&value.ident, &value.attrs)
                    }
                    ImplItem::Type(value) => {
                        names.visit_impl_item_type(value);
                        (&value.ident, &value.attrs)
                    }
                    _ => return Err("an `impl` has a macro".into()),
                };
                if test_only(attrs) {
                    continue;
                }
                if let Some(other) = names
                    .0
                    .iter()
                    .find(|name| scope.names.contains(*name) || name.ends_with('!'))
                {
                    return Err(format!(
                        "{name}: its signature's `{other}` is not taken from {home} by `use super::*`"
                    ));
                }
                let listed = self.entries.len();
                self.member(extension.file, home, &path, block, member, &scope.names);
                if self.entries.len() == listed {
                    return Err(format!("{path}::{name} is listed already"));
                }
            }
        }
        if self.entries.len() == before {
            return Err("it adds nothing".into());
        }
        self.cfg.clear();
        Ok(())
    }

    /// A moved trait method can access private fields of its owner in another module.
    /// Widen the referenced declarations and keep their paths for the pristine-source mirror.
    fn widen_trait_declarations(
        &mut self,
        root: &Path,
        markers: &[crate::replace::MarkedFunction],
    ) -> Result<(), String> {
        let mut marked_traits = markers
            .iter()
            .filter_map(|marker| Some((marker, marker.trait_path.as_deref()?)))
            .peekable();
        if marked_traits.peek().is_none() {
            return Ok(());
        }
        let mut shapes = self.name_index(root)?;
        let mut only_known_crates = true;
        let mut declarations = BTreeMap::new();
        for (marker, trait_path) in marked_traits {
            let crate_name = marker.module.split("::").next().expect("a crate");
            if !shapes.roots.contains_key(crate_name) {
                let (_, lib) = crate::source::crate_root(root, crate_name)?;
                shapes.roots.insert(crate_name.to_owned(), lib);
                only_known_crates = false;
            }
            let (_, owner, _) = crate::patch::target_path(&marker.target)
                .and_then(|target| target.qualified)
                .expect("a marked trait method has a qualified target");
            let owners = shapes.resolve(&marker.module, &owner, &mut BTreeSet::new())?;
            let prefix = format!("{crate_name}::");
            if owners.len() != 1 || !owners.keys().any(|path| path.starts_with(&prefix)) {
                return Err(marker.error("cannot resolve the trait owner's declaration"));
            }
            let traits = shapes.resolve(&marker.module, trait_path, &mut BTreeSet::new())?;
            for path in owners
                .into_keys()
                .chain(traits.into_keys().filter(|path| path.starts_with(&prefix)))
            {
                if let Some((module, _)) = path.rsplit_once("::")
                    && module != marker.module
                {
                    declarations.insert(path, marker);
                }
            }
        }
        if self.listing && only_known_crates {
            self.shapes = Some(shapes);
        }
        self.reaching = true;
        for (path, marker) in declarations {
            self.lower(root, &path, false)
                .map_err(|error| marker.error(&format!("cannot widen {path}: {error}")))?;
            let mut path = path.as_str();
            while let Some((parent, _)) = path.rsplit_once("::") {
                self.staged_exports.insert(path.to_owned());
                path = parent;
            }
        }
        self.reaching = false;
        Ok(())
    }

    /// The name index an earlier step left, or a new one.
    fn name_index(&mut self, root: &Path) -> Result<Shapes, String> {
        match self.shapes.take() {
            Some(shapes) => Ok(shapes),
            None => Shapes::new(root, (!self.listing).then(|| Rc::clone(&self.parses))),
        }
    }

    fn shapes(&mut self, root: &Path) -> Result<(), String> {
        let mut shapes = self.name_index(root)?;
        let mut aliases = BTreeSet::new();
        // What each module's written paths name: a name resolves alike at every use.
        let mut resolutions: HashMap<(String, String), BTreeMap<String, bool>> = HashMap::new();
        while let Some((key, (module, uses))) = self.uses.pop_first() {
            for written in uses.paths {
                if uses
                    .parameters
                    .contains(written.split("::").next().expect("type path"))
                    || written == "Self"
                {
                    continue;
                }
                let name = (module.clone(), written);
                if !resolutions.contains_key(&name) {
                    let resolved = shapes.resolve(&name.0, &name.1, &mut BTreeSet::new())?;
                    resolutions.insert(name.clone(), resolved);
                }
                let resolved = &resolutions[&name];
                let (_, written) = name;
                let unique = resolved.len() == 1;
                for (path, &imported) in resolved {
                    if imported
                        && unique
                        && let Some(entry) = self.entries.get_mut(&key)
                    {
                        entry.refs.insert(written.clone(), path.clone());
                    }
                    let Some(definitions) = shapes.names.definitions.get(path) else {
                        continue;
                    };
                    for definition in definitions {
                        let kind = definition.kind;
                        let key = (path.clone(), kind, definition.cfg.clone());
                        // Native source records expand local aliases rather than naming
                        // a private alias from another extension-impl module.
                        let listed = kind == "type" || !path.starts_with("horizon_client::");
                        if listed && !self.entries.contains_key(&key) {
                            self.record(
                                &definition.module,
                                path,
                                kind,
                                definition.cfg.clone(),
                                definition.signature.clone(),
                                definition.uses.clone(),
                            );
                            self.entries
                                .get_mut(&key)
                                .expect("inserted shape")
                                .shape_only = true;
                        }
                        if kind == "type" && aliases.insert(key.clone()) {
                            self.uses.entry(key).or_insert_with(|| {
                                (definition.module.clone(), definition.uses.clone())
                            });
                        }
                    }
                }
            }
        }
        self.cfg.clear();
        // Each shape's module path, item and fields, public in the staged copy, so the wasm
        // internals table at the game's root can walk it. The mod API's own types keep theirs.
        let reached: Vec<String> = self
            .entries
            .values()
            .filter(|entry| {
                matches!(entry.kind, "struct" | "enum")
                    && !entry.path.starts_with("horizon_client::")
                    && !API_CRATES.contains(&entry.path.split("::").next().unwrap_or_default())
            })
            .map(|entry| entry.path.clone())
            .collect();
        let manifest = root.join("crates/horizon-client/Cargo.toml");
        let text =
            fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
        let manifest: toml::Value =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", manifest.display()))?;
        // The table lives in the game crate. A transitive or optional dependency's name is
        // not available in every game build, even if an unconditional layout was discovered.
        let dependencies: BTreeSet<String> = manifest
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .filter(|(_, dep)| dep.get("optional").and_then(toml::Value::as_bool) != Some(true))
            .map(|(name, _)| name.replace('-', "_"))
            .collect();
        let unwalkable = self.unwalkable(root, &reached, &dependencies)?;
        self.reaching = true;
        for path in reached {
            let krate = path.split("::").next().expect("shape path");
            let reason = if !dependencies.contains(krate) {
                Some("not an unconditional game dependency")
            } else if unwalkable.contains(&path)
                || (!self.listing && self.lower(root, &path, false).is_err())
            {
                // A declaration can be discovered through a re-export that lower() cannot
                // walk. Keep its metadata, but never emit code against an unproven layout.
                Some("shape module walk failed")
            } else {
                None
            };
            if let Some(reason) = reason {
                for entry in self.entries.values_mut().filter(|entry| entry.path == path) {
                    entry.opaque_reason = Some(reason);
                }
            }
        }
        self.reaching = false;
        Ok(())
    }

    /// For a list, the `reached` shapes of `dependencies` whose module walk fails, looked up side
    /// by side. Widening walks them itself, for the edits.
    fn unwalkable(
        &self,
        root: &Path,
        reached: &[String],
        dependencies: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, String> {
        if !self.listing {
            return Ok(BTreeSet::new());
        }
        let reached: Vec<&String> = reached
            .iter()
            .filter(|path| dependencies.contains(path.split("::").next().unwrap_or_default()))
            .collect();
        // Neighbours share their files, so each reader takes one run of them.
        let failed = crate::source::side_by_side(&runs(&reached), |paths| {
            let mut pass = Pass {
                listing: true,
                reaching: true,
                ..Pass::default()
            };
            Ok(paths
                .iter()
                .filter(|path| pass.lower(root, path, false).is_err())
                .map(|path| (*path).clone())
                .collect::<Vec<_>>())
        })?;
        Ok(failed.into_iter().flatten().collect())
    }

    /// Lists the game's own items, and reads the names of the game's crate from the same trees.
    fn list_game(&mut self, root: &Path, game: &[ModuleFile]) -> Result<(), String> {
        let mut shapes = Shapes::new(root, None)?;
        let client = match shapes.roots.get(GAME_CRATE) {
            Some(lib) => crate::source::module_files(
                GAME_CRATE.to_owned(),
                lib.clone(),
                lib.parent().expect("source parent").to_owned(),
                false,
            )?,
            None => Vec::new(),
        };
        let mut jobs: Vec<(Option<&ModuleFile>, Option<&ModuleFile>)> =
            game.iter().map(|file| (Some(file), None)).collect();
        let listed: HashMap<&Path, usize> = game
            .iter()
            .enumerate()
            .map(|(job, file)| (file.path.as_path(), job))
            .collect();
        for file in &client {
            match listed.get(file.path.as_path()) {
                Some(&job) if jobs[job].1.is_none() => jobs[job].1 = Some(file),
                _ => jobs.push((None, Some(file))),
            }
        }
        let read = crate::source::side_by_side(&jobs, |&(listed, named)| {
            // An item's uses include what its body calls; a name's don't.
            let parsed = match (listed, named) {
                (Some(file), _) => read_source(&file.path)?,
                (None, Some(file)) => read_outline(&file.path)?,
                (None, None) => unreachable!("a job has a file"),
            };
            let mut pass = Pass {
                listing: true,
                ..Pass::default()
            };
            if let Some(file) = listed {
                pass.cfg = file.cfg.clone();
                pass.items(0, &file.module, &parsed.items);
            }
            let names = named.map(|file| (file.path.clone(), NameIndex::of(file, &parsed)));
            Ok((pass.entries, pass.uses, names))
        })?;
        let mut names = Vec::new();
        for (entries, uses, named) in read {
            self.entries.extend(entries);
            self.uses.extend(uses);
            names.extend(named);
        }
        // As the crate's own walk orders them.
        names.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (_, named) in names {
            shapes.names.merge(named);
        }
        if !client.is_empty() {
            shapes.loaded.insert(GAME_CRATE.to_owned());
        }
        self.shapes = Some(shapes);
        Ok(())
    }

    fn finish(self) -> Result<Widened, String> {
        let mut widened = Widened {
            entries: self.entries.into_values().collect(),
            staged_exports: self.staged_exports,
            ..Widened::default()
        };
        for source in self.sources {
            if source.edits.is_empty() && source.annotations.is_empty() {
                continue;
            }
            for (_, kind) in source.edits.values() {
                *widened.changed.entry(*kind).or_default() += 1;
            }
            let path = source.path.clone();
            fs::write(&path, source.rendered()).map_err(|e| format!("{}: {e}", path.display()))?;
            widened.files += 1;
        }
        Ok(widened)
    }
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
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(game: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "internals-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let fixture = Self(root);
            fixture.put(
                "crates/horizon-client/Cargo.toml",
                "[package]\nname = 'horizon-client'\nversion = '0.1.0'\n",
            );
            fixture.put("crates/horizon-client/src/lib.rs", "mod game; mod entry;\n");
            fixture.put("crates/horizon-client/src/game.rs", game);
            fixture.put("crates/horizon-client/src/entry.rs", "fn start() {}\n");
            fixture
        }
        fn put(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn game(&self) -> String {
            fs::read_to_string(self.0.join("crates/horizon-client/src/game.rs")).unwrap()
        }
        fn lower(&self) {
            self.put(
                "crates/lower/Cargo.toml",
                "[package]\nname = 'lower'\nversion = '0.1.0'\n",
            );
            self.put("crates/lower/src/lib.rs", "mod hidden;\n");
            self.put(
                "crates/lower/src/hidden.rs",
                "#[path = \"other.rs\"] mod inner;\nfn sibling() {}\n",
            );
            self.put(
                "crates/lower/src/other.rs",
                "struct Thing(u32); impl Thing { fn run(&self) {} fn unrelated(&self) {} }\n",
            );
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    /// The list reads outlines and the staged copy whole files; both see what the source says.
    #[test]
    fn unusual_spellings_are_listed_as_they_are_staged() {
        let fixture = Fixture::new(
            "mod leaf;\n#[path = \"child.rs\"] mod q\u{301};\nfn takes(_: horizon_lower::Count) {}\n",
        );
        fixture.put(
            "crates/horizon-client/src/game/leaf.rs",
            "# ![cfg(feature = \"extra\")]\nfn helper() {}\n",
        );
        fixture.put("crates/horizon-client/src/child.rs", "fn inner() {}\n");
        fixture.put(
            "crates/horizon-lower/Cargo.toml",
            "[package]\nname = 'horizon-lower'\nversion = '0.1.0'\n",
        );
        fixture.put(
            "crates/horizon-lower/src/lib.rs",
            "pub type Count = [u8; { const fn n() -> usize { 4 } n() }];\n",
        );
        fixture.put("crates/horizon-mod-api-gen/internals.txt", "");
        let listed = catalog(&fixture.0).unwrap();
        let entry = |path: &str| {
            let found = listed.iter().find(|entry| entry.path == path);
            found.unwrap_or_else(|| panic!("{path} is not listed"))
        };
        let helper = entry("horizon_client::game::leaf::helper");
        assert_eq!(helper.cfg, "feature = \"extra\"");
        entry("horizon_client::game::q\u{301}::inner");
        assert!(entry("horizon_lower::Count").signature.contains("{ 4 }"));
        assert_eq!(listed, widen(&fixture.0).unwrap().entries);
    }

    #[test]
    fn catalog_is_read_only_and_staging_output_keeps_its_goldens() {
        fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut result = BTreeMap::new();
            for entry in fs::read_dir(root).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    result.extend(files(&path));
                } else {
                    let bytes = fs::read(&path).unwrap();
                    result.insert(path, bytes);
                }
            }
            result
        }
        let plain = Fixture::new("fn f() {}\n");
        plain.put("crates/horizon-mod-api-gen/internals.txt", "");
        let before = files(&plain.0);
        let original = catalog(&plain.0).unwrap();
        assert_eq!(files(&plain.0), before);
        let widened = widen(&plain.0).unwrap();
        assert_eq!(plain.game(), "pub fn f() {}\n");
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(widened.entries).unwrap()
        );

        let diagnostic = Fixture::new("fn f() {}\n");
        diagnostic.put("crates/horizon-mod-api-gen/internals.txt", "");
        let original = catalog(&diagnostic.0).unwrap();
        let discovered = discover(&diagnostic.0).unwrap();
        assert_eq!(
            diagnostic.game(),
            "#[deprecated(note = \"horizon-internal:fn:horizon_client::game::f\")]\npub fn f() {}\n"
        );
        assert_eq!(
            fs::read_to_string(diagnostic.0.join("crates/horizon-client/src/lib.rs")).unwrap(),
            "#![allow(deprecated)]\nmod game; mod entry;\n"
        );
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(discovered.entries).unwrap()
        );
    }

    #[test]
    fn file_inner_conditions_filter_files_and_internals() {
        let fixture = Fixture::new("mod test_only; mod optional; mod runtime;");
        fixture.put(
            "crates/horizon-client/src/game/test_only.rs",
            "#![cfg(test)]\nmod missing; struct Hidden(u32); fn test_helper() {}",
        );
        fixture.put(
            "crates/horizon-client/src/game/optional.rs",
            "#![cfg(feature = \"extra\")]\nfn optional_helper() {}",
        );
        fixture.put("crates/horizon-client/src/game/runtime.rs", "fn live() {}");
        let src = fixture.0.join("crates/horizon-client/src");
        for every_build in [false, true] {
            let files = crate::source::game_files(&src, every_build).unwrap();
            assert!(
                !files
                    .iter()
                    .any(|file| file.module.ends_with("::test_only"))
            );
            assert!(files.iter().any(|file| file.module.ends_with("::runtime")));
            let optional = files
                .iter()
                .find(|file| file.module.ends_with("::optional"));
            if every_build {
                assert!(optional.is_none());
            } else {
                assert_eq!(optional.unwrap().cfg, ["feature = \"extra\""]);
            }
        }
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        assert!(
            !entries
                .iter()
                .any(|entry| entry.path.contains("::test_only::"))
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.path.ends_with("::runtime::live"))
        );
        let optional = entries
            .iter()
            .find(|entry| entry.path.ends_with("::optional::optional_helper"))
            .unwrap();
        assert_eq!(optional.cfg, "feature = \"extra\"");
    }

    #[test]
    fn game_area_moves_preserve_internals_and_modules() {
        let source = "struct Game; mod feature;";
        let module = "use super::Game; impl Game { fn action(&self) -> u8 { 7 } }";
        let before = Fixture::new(source);
        before.put("crates/horizon-client/src/game/feature.rs", module);
        let after = Fixture::new(
            "struct Game;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));",
        );
        after.put("crates/horizon-client/src/game/runtime/.game-area", "");
        after.put(
            "crates/horizon-client/src/game/runtime/feature.rs",
            "include!(\"feature/shared.rs\");",
        );
        after.put(
            "crates/horizon-client/src/game/runtime/feature/shared.rs",
            module,
        );
        fn modules(root: &Path) -> BTreeSet<String> {
            crate::source::game_files(&root.join("crates/horizon-client/src"), true)
                .unwrap()
                .into_iter()
                .map(|file| file.module)
                .collect()
        }
        assert_eq!(modules(&before.0), modules(&after.0));
        assert_eq!(
            widen_with(&before.0, &[]).unwrap().entries,
            widen_with(&after.0, &[]).unwrap().entries
        );
        assert!(after.game().contains("pub mod feature;"));
        assert!(!after.game().contains("game_modules.rs"));
    }

    #[test]
    fn materialized_game_modules_survive_source_tree_relocation() {
        let mut fixture = Fixture::new(
            "struct Game;\nmod native_hooks;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));",
        );
        fixture.put("crates/horizon-client/src/game/runtime/.game-area", "");
        fixture.put(
            "crates/horizon-client/src/game/runtime/feature.rs",
            "use super::Game; impl Game { fn action(&self) {} }",
        );
        fixture.put("crates/horizon-client/src/game/native_hooks/mod.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/native_hook_modules.rs\"));\ninclude!(\"shared.rs\");");
        fixture.put(
            "crates/horizon-client/src/game/native_hooks/shared.rs",
            "struct State;",
        );
        fixture.put(
            "crates/horizon-client/src/game/native_hooks/area.rs",
            "use super::super::Game; impl Game { fn native_action(&self) {} }",
        );
        fixture.put("crates/horizon-client/src/game/network/.game-area", "");
        fixture.put("crates/horizon-client/src/game/network/lan_actions/mod.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/lan_action_modules.rs\"));\ninclude!(\"shared.rs\");");
        fixture.put(
            "crates/horizon-client/src/game/network/lan_actions/shared.rs",
            "struct GuestState;",
        );
        fixture.put(
            "crates/horizon-client/src/game/network/lan_actions/turns.rs",
            "use crate::game::Game; impl Game { fn guest_action(&self) {} }",
        );
        let before = widen_with(&fixture.0, &[]).unwrap().entries;
        let moved = fixture.0.with_extension("relocated");
        fs::rename(&fixture.0, &moved).unwrap();
        fixture.0 = moved;
        let files =
            crate::source::game_files(&fixture.0.join("crates/horizon-client/src"), true).unwrap();
        assert!(files.iter().all(|file| file.path.starts_with(&fixture.0)));
        let modules: BTreeSet<_> = files.iter().map(|file| file.module.as_str()).collect();
        assert!(modules.contains("horizon_client::game::feature"));
        assert!(modules.contains("horizon_client::game::native_hooks::area"));
        assert!(modules.contains("horizon_client::game::lan_actions::turns"));
        assert_eq!(before, widen_with(&fixture.0, &[]).unwrap().entries);
    }

    fn shapes_fixture(game: &str) -> Fixture {
        let fixture = Fixture::new(game);
        fixture.put(
            "crates/horizon-client/Cargo.toml",
            "[package]\nname = 'horizon-client'\nversion = '0.1.0'\n[dependencies]\nhorizon-items = { path = '../horizon-items' }\n",
        );
        fixture.put(
            "crates/horizon-items/Cargo.toml",
            "[package]\nname = 'horizon-items'\nversion = '0.1.0'\n[lib]\npath = 'src/items.rs'\n",
        );
        fixture.put(
            "crates/horizon-items/src/items.rs",
            "mod item_stack; mod kinds; pub use item_stack::ItemStack;\n",
        );
        fixture.put(
            "crates/horizon-items/src/item_stack.rs",
            r#"use super::kinds::Kind as StackKind;
/// Source docs are not part of the shape.
#[derive(Clone)]
pub(crate) struct ItemStack { #[allow(dead_code)] kind: StackKind }
"#,
        );
        fixture.put(
            "crates/horizon-items/src/kinds.rs",
            "#[cfg(feature = \"extra\")]\nenum Kind { Empty, Count(#[allow(dead_code)] u32) }\n",
        );
        fixture
    }

    #[test]
    #[ignore = "daily"]
    fn discovery_keeps_the_catalog_and_normal_output_and_reports_compiler_uses() {
        let game = "struct Thing { field: u32 }\nimpl Thing { fn method(&self) -> u32 { self.field } }\nfn free() {}\n";
        let normal = Fixture::new(game);
        let repeat = Fixture::new(game);
        let discovery = Fixture::new(game);
        for fixture in [&normal, &repeat, &discovery] {
            fixture.put(
                "crates/horizon-client/src/lib.rs",
                "pub mod game; mod entry;\n",
            );
            fixture.put(
                "crates/lower/Cargo.toml",
                "[package]\nname='lower'\nversion='0.1.0'\n",
            );
            fixture.put("crates/lower/src/lib.rs", "pub fn direct() {}\n");
        }
        let lists = [("internals.txt", "lower::direct".into())];
        let expected = widen_with(&normal.0, &lists).unwrap();
        let ordinary = widen_mode(&repeat.0, &lists, false).unwrap();
        let marked = widen_mode(&discovery.0, &lists, true).unwrap();
        assert_eq!(expected.entries, marked.entries);
        assert_eq!(
            serde_json::to_vec(&expected.entries).unwrap(),
            serde_json::to_vec(&ordinary.entries).unwrap()
        );
        assert_eq!(normal.game(), repeat.game());
        assert!(!normal.game().contains("horizon-internal:"));
        assert!(
            discovery
                .game()
                .contains("horizon-internal:field:horizon_client::game::Thing::field")
        );
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/isync-rustc-fixture")
            .join(std::process::id().to_string());
        fs::create_dir_all(&out).unwrap();
        let library = out.join("libhorizon_client.rlib");
        let compiled = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--crate-name=horizon_client",
                "--error-format=json",
            ])
            .arg(discovery.0.join("crates/horizon-client/src/lib.rs"))
            .arg("-o")
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&compiled.stderr)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .any(|message| message["code"]["code"] == "deprecated"),
            "game must suppress its own deprecations"
        );
        let lower = out.join("liblower.rlib");
        let compiled = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=lib", "--crate-name=lower"])
            .arg(discovery.0.join("crates/lower/src/lib.rs"))
            .arg("-o")
            .arg(&lower)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let mod_source = out.join("mod.rs");
        fs::write(&mod_source, "use horizon_client::game::*; macro_rules! run { ($t:expr) => { $t.method() } } pub fn uses(t: &Thing) -> u32 { free(); lower::direct(); run!(t) + t.field }").unwrap();
        let checked = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--crate-name=example",
                "--emit=metadata",
                "--error-format=json",
                "--extern",
            ])
            .arg(format!("horizon_client={}", library.display()))
            .arg("--extern")
            .arg(format!("lower={}", lower.display()))
            .arg(&mod_source)
            .arg("-o")
            .arg(out.join("mod.rmeta"))
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let messages = String::from_utf8(checked.stderr).unwrap();
        for note in [
            "struct:horizon_client::game::Thing",
            "field:horizon_client::game::Thing::field",
            "method:horizon_client::game::Thing::method",
            "fn:horizon_client::game::free",
            "fn:lower::direct",
        ] {
            assert!(
                messages.contains(&format!("horizon-internal:{note}")),
                "{note}: {messages}"
            );
        }
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn signatures_keep_field_and_variant_configuration() {
        let fixture = Fixture::new(
            r#"
struct Game {
    #[cfg(windows)] #[cfg_attr(unix, cfg(feature = "extra"))] #[doc = "hidden"] #[serde(default)] windows: u32,
    #[cfg(test)] test_field: u32,
}
enum Choice {
    #[cfg(windows)] #[doc = "hidden"] #[serde(rename = "x")] Windows,
    #[cfg(test)] Test,
}
union Value { #[cfg(windows)] windows: u32, #[cfg(test)] test_field: u32 }
"#,
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let signature = |name: &str| {
            &entries
                .iter()
                .find(|e| e.path == format!("horizon_client::game::{name}"))
                .unwrap()
                .signature
        };
        assert!(signature("Game").contains("cfg_attr"));
        for name in ["Game", "Choice", "Value"] {
            let signature = signature(name);
            assert!(signature.contains("cfg (windows)"), "{signature}");
            assert!(
                !signature.contains("test_field") && !signature.contains("Test"),
                "{signature}"
            );
            assert!(
                !signature.contains("doc") && !signature.contains("serde"),
                "{signature}"
            );
        }
    }

    #[test]
    fn ordinary_entry_resolves_glob_and_std_imports() {
        let fixture = shapes_fixture(
            "use horizon_items::kinds::*; use std::cell::Cell; struct Game { kind: Kind, cell: Cell<u32> }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let game = entries
            .iter()
            .find(|e| e.path == "horizon_client::game::Game")
            .unwrap();
        assert!(!game.shape_only);
        assert_eq!(game.refs["Kind"], "horizon_items::kinds::Kind");
        assert_eq!(game.refs["Cell"], "std::cell::Cell");
    }

    #[test]
    fn imports_of_crossing_foreign_types_resolve_and_the_rest_of_their_crate_does_not() {
        let fixture = shapes_fixture(
            "use winit::keyboard::KeyCode; use winit::event::ElementState as State; use winit::window::Window;\nstruct Game { key: KeyCode, state: State, window: Window }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let game = entries
            .iter()
            .find(|e| e.path == "horizon_client::game::Game")
            .unwrap();
        assert_eq!(game.refs["KeyCode"], "winit::keyboard::KeyCode");
        assert_eq!(game.refs["State"], "winit::event::ElementState");
        assert!(!game.refs.contains_key("Window"));
    }

    #[test]
    fn reachable_lower_shapes_are_transitive_and_widened_for_the_wasm_table() {
        let fixture = shapes_fixture(
            "use std::time::Duration; struct Game { stack: horizon_items::ItemStack, external: Duration }\n",
        );
        let result = widen_with(&fixture.0, &[]).unwrap();
        let shapes: Vec<_> = result
            .entries
            .iter()
            .filter(|entry| entry.shape_only)
            .collect();
        assert_eq!(
            shapes
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            [
                "horizon_items::item_stack::ItemStack",
                "horizon_items::kinds::Kind"
            ]
        );
        assert_eq!(shapes[0].kind, "struct");
        assert_eq!(shapes[0].signature, "struct ItemStack { kind : StackKind }");
        assert_eq!(
            shapes[0].refs,
            BTreeMap::from([("StackKind".into(), "horizon_items::kinds::Kind".into())])
        );
        assert_eq!(shapes[1].kind, "enum");
        assert_eq!(shapes[1].signature, "enum Kind { Empty , Count (u32) }");
        assert_eq!(shapes[1].cfg, "feature = \"extra\"");
        assert!(
            result
                .entries
                .iter()
                .all(|entry| !entry.path.starts_with("std::"))
        );
        let external = result
            .entries
            .iter()
            .find(|entry| entry.path == "horizon_client::game::Game::external")
            .unwrap();
        assert_eq!(external.refs["Duration"], "std::time::Duration");
        // Each shape's module path, item and fields are public in the staged copy, and listed as
        // nothing more than the one shape entry.
        let source = |path: &str| {
            fs::read_to_string(fixture.0.join("crates/horizon-items/src").join(path)).unwrap()
        };
        assert!(source("items.rs").starts_with("pub mod item_stack; pub mod kinds;"));
        assert!(
            source("item_stack.rs")
                .contains("pub struct ItemStack { #[allow(dead_code)] pub kind: StackKind }")
        );
        assert!(source("kinds.rs").contains("pub enum Kind"));
        assert!(
            result
                .entries
                .iter()
                .all(|entry| !entry.path.starts_with("horizon_items::") || entry.shape_only)
        );
        assert_eq!(result.files, 5);
        let again = widen_with(&fixture.0, &[]).unwrap();
        assert_eq!(result.entries, again.entries);
        assert!(again.changed.is_empty());
    }

    #[test]
    fn macro_generated_types_widen_only_in_expansions() {
        let fixture = shapes_fixture(
            "macro_rules! types { () => { enum Hidden { Value } pub(crate) struct Restricted; pub struct Public; }; } types!(); fn value() -> Hidden { Hidden::Value }\n",
        );
        widen_with(&fixture.0, &[]).unwrap();
        let staged = fixture.game();
        assert!(staged.contains("pub enum Hidden"), "{staged}");
        assert!(staged.contains("pub struct Restricted"), "{staged}");
        assert!(staged.contains("pub struct Public"), "{staged}");
        assert!(!staged.contains("pub pub"), "{staged}");
        syn::parse_file(&staged).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn staged_signatures_expose_private_types_and_traits() {
        let fixture = shapes_fixture("struct Game;\n");
        fixture.put("crates/horizon-items/src/items.rs",
            "struct Hidden; trait Screen { type Page; } fn hidden() -> Hidden { Hidden } fn screen(_: &dyn Screen<Page = Hidden>) {}\n");
        widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "horizon_items::hidden\nhorizon_items::screen\n".into(),
            )],
        )
        .unwrap();
        let staged =
            fs::read_to_string(fixture.0.join("crates/horizon-items/src/items.rs")).unwrap();
        assert!(staged.contains("pub struct Hidden"), "{staged}");
        assert!(staged.contains("pub trait Screen"), "{staged}");
        assert!(staged.contains("pub fn hidden"), "{staged}");
        let output = fixture.0.join("staged.rlib");
        let compile = |source: &str| {
            let path = fixture.0.join("visibility.rs");
            fs::write(&path, source).unwrap();
            std::process::Command::new("rustc")
                .args([
                    "--crate-type=lib",
                    "--edition=2024",
                    "-Dprivate_interfaces",
                    "-Adead_code",
                ])
                .arg(path)
                .arg("-o")
                .arg(&output)
                .output()
                .unwrap()
        };
        assert!(compile(&staged).status.success());
        let mutant = staged.replace("pub struct Hidden", "struct Hidden");
        let refused = compile(&mutant);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("more private"));
    }

    #[test]
    fn explicitly_listed_lower_layouts_are_widened() {
        let fixture = shapes_fixture("struct Game {}\n");
        fixture.put(
            "crates/horizon-items/src/item_stack.rs",
            "pub(crate) struct ItemStack { count: u8 }\n",
        );
        let result = widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "horizon_items::item_stack::ItemStack\n".into(),
            )],
        )
        .unwrap();
        let path = "horizon_items::item_stack::ItemStack";
        let entry = result
            .entries
            .iter()
            .find(|entry| entry.path == path)
            .unwrap();
        assert!(!entry.shape_only);
        assert_eq!(entry.opaque_reason, None);
        let text =
            fs::read_to_string(fixture.0.join("crates/horizon-items/src/item_stack.rs")).unwrap();
        assert!(
            text.contains("pub struct ItemStack { pub count: u8 }"),
            "{text}"
        );
    }

    #[test]
    fn shapes_from_optional_or_transitive_dependencies_stay_opaque() {
        for dependencies in [
            "horizon-items = { path = '../horizon-items', optional = true }",
            "",
        ] {
            let fixture = shapes_fixture("struct Game { stack: horizon_items::ItemStack }\n");
            fixture.put(
                "crates/horizon-client/Cargo.toml",
                &format!("[package]\nname = 'horizon-client'\n[dependencies]\n{dependencies}\n"),
            );
            let widened = widen_with(&fixture.0, &[]).unwrap();
            let stack = widened
                .entries
                .iter()
                .find(|entry| entry.path == "horizon_items::item_stack::ItemStack")
                .unwrap();
            assert_eq!(
                stack.opaque_reason,
                Some("not an unconditional game dependency")
            );
            let source =
                fs::read_to_string(fixture.0.join("crates/horizon-items/src/item_stack.rs"))
                    .unwrap();
            assert!(source.contains("pub(crate) struct ItemStack"));
        }
    }

    #[test]
    fn a_list_read_side_by_side_is_the_one_staging_makes() {
        let fixture = shapes_fixture(
            "mod feature; use horizon_items::ItemStack; type Held = ItemStack; struct Game { held: Held, #[cfg(unix)] raw: ItemStack }",
        );
        fixture.put(
            "crates/horizon-client/src/game/feature.rs",
            "use super::Game; impl Game { fn act(&self) { helper() } }\nfn helper() {}\n#[cfg(test)]\nmod tests { fn hidden() {} }\n",
        );
        fixture.put(
            "crates/horizon-mod-api-gen/internals.txt",
            "horizon_items::kinds::Kind\n",
        );
        let listed = catalog(&fixture.0).unwrap();
        assert!(listed.iter().any(|entry| entry.shape_only));
        assert!(!listed.iter().any(|entry| entry.path.contains("hidden")));
        assert_eq!(listed, widen(&fixture.0).unwrap().entries);
    }

    #[test]
    fn an_unwalkable_shape_stays_opaque_instead_of_failing_staging() {
        let fixture = shapes_fixture("");
        let mut pass = Pass::default();
        pass.entry(
            "horizon_items::missing",
            "horizon_items::missing::Stack",
            "struct",
            &[],
            quote!(
                struct Stack {
                    count: u8,
                }
            ),
            TypeUses::default(),
        );
        pass.entries.values_mut().next().unwrap().shape_only = true;
        pass.shapes(&fixture.0).unwrap();
        let widened = pass.finish().unwrap();
        assert_eq!(
            widened.entries[0].opaque_reason,
            Some("shape module walk failed")
        );
    }

    #[test]
    fn non_exhaustive_stays_in_layout_signatures() {
        let fixture = Fixture::new(
            "#[non_exhaustive] #[derive(Clone)] struct Open { value: u8 }\nenum Cases { #[non_exhaustive] One { value: u8 } }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let signature = |name: &str| {
            entries
                .iter()
                .find(|e| e.path == format!("horizon_client::game::{name}"))
                .unwrap()
                .signature
                .clone()
        };
        assert_eq!(
            signature("Open"),
            "# [non_exhaustive] struct Open { value : u8 }"
        );
        assert_eq!(
            signature("Cases"),
            "enum Cases { # [non_exhaustive] One { value : u8 } }"
        );
    }

    #[test]
    fn listed_types_are_not_duplicated_and_shape_hashes_match_exposed_types() {
        let game = "struct Game { stack: horizon_items::ItemStack }\n";
        let fixture = shapes_fixture(game);
        let shapes = widen_with(&fixture.0, &[]).unwrap();
        let listed = widen_with(
            &shapes_fixture(game).0,
            &[(
                "internals.txt",
                "horizon_items::item_stack::ItemStack\nhorizon_items::kinds::Kind\n".into(),
            )],
        )
        .unwrap();
        for shape in shapes.entries.iter().filter(|entry| entry.shape_only) {
            let entries: Vec<_> = listed
                .entries
                .iter()
                .filter(|entry| entry.path == shape.path)
                .collect();
            assert_eq!(entries.len(), 1);
            assert!(!entries[0].shape_only);
            assert_eq!(entries[0].signature, shape.signature);
            assert_eq!(entries[0].hash, shape.hash);
            assert_eq!(entries[0].cfg, shape.cfg);
        }
    }

    #[test]
    fn resolution_uses_lexical_items_imports_reexports_and_the_crate_root() {
        let fixture = shapes_fixture(
            r#"use horizon_items::ItemStack as RootStack;
struct Game;
mod nested {
    use super::RootStack;
    use horizon_items::kinds::*;
    fn take(_: Option<RootStack>, _: Kind) -> horizon_items::ItemStack { loop {} }
}
mod shadow {
    struct RootStack;
    fn take(_: RootStack) {}
}
mod root_lookup { fn take(_: RootStack, _: RootOnly) {} }
"#,
        );
        fixture.put(
            "crates/horizon-client/src/lib.rs",
            "pub use horizon_items::ItemStack as RootOnly; mod game; mod entry;\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let find = |path: &str| {
            entries
                .iter()
                .find(|entry| entry.path == format!("horizon_client::game::{path}"))
                .unwrap()
        };
        assert_eq!(
            find("nested::take").refs["RootStack"],
            "horizon_items::item_stack::ItemStack"
        );
        assert_eq!(
            find("nested::take").refs["Kind"],
            "horizon_items::kinds::Kind"
        );
        assert!(find("shadow::take").refs.is_empty());
        // An enclosing module's imports are not inherited. Rust only falls back to the crate root.
        assert_eq!(
            find("root_lookup::take").refs,
            BTreeMap::from([(
                "RootOnly".into(),
                "horizon_items::item_stack::ItemStack".into()
            )])
        );
        let json = serde_json::to_value(find("shadow::RootStack")).unwrap();
        assert!(json.get("shape_only").is_none());
        assert!(json.get("refs").is_none());
    }

    #[test]
    fn cyclic_shapes_keep_distinct_imports_and_skip_generic_parameters() {
        let fixture =
            shapes_fixture("struct Game<T> { stack: ::horizon_items::ItemStack, marker: T }\n");
        fixture.put(
            "crates/horizon-client/src/lib.rs",
            "pub use horizon_items::Ignored as T; mod game; mod entry;\n",
        );
        fixture.put(
            "crates/horizon-items/src/items.rs",
            r#"pub mod item_stack;
pub use item_stack::ItemStack;
pub struct Ignored;
#[cfg(feature = "shapes")]
pub mod first {
    use crate::item::item_stack::ItemStack;
    pub enum Kind { Stack(Box<ItemStack>) }
}
pub mod second { pub enum Kind { Empty } }
"#,
        );
        fixture.put(
            "crates/horizon-items/src/item_stack.rs",
            r#"use crate::{first::Kind as First, second::{self, Kind as Second}};
pub struct ItemStack { a: First, b: Second, c: second::Kind }
"#,
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        assert!(!entries.iter().any(|entry| entry.path.ends_with("Ignored")));
        let shapes: Vec<_> = entries.iter().filter(|entry| entry.shape_only).collect();
        assert_eq!(shapes.len(), 3);
        let stack = shapes
            .iter()
            .find(|entry| entry.path.ends_with("ItemStack"))
            .unwrap();
        assert_eq!(
            stack.refs,
            BTreeMap::from([
                ("First".into(), "horizon_items::first::Kind".into()),
                ("Second".into(), "horizon_items::second::Kind".into()),
                ("second::Kind".into(), "horizon_items::second::Kind".into()),
            ])
        );
        let first = shapes
            .iter()
            .find(|entry| entry.path == "horizon_items::first::Kind")
            .unwrap();
        assert_eq!(first.cfg, "feature = \"shapes\"");
        let listed = widen_with(
            &fixture.0,
            &[("internals.txt", "horizon_items::first::Kind".into())],
        )
        .unwrap()
        .entries;
        let declared = listed
            .iter()
            .find(|entry| entry.path == first.path)
            .unwrap();
        assert!(!declared.shape_only);
        assert_eq!(declared.cfg, first.cfg);
        assert_eq!(declared.hash, first.hash);
    }

    #[test]
    fn conditional_layouts_remain_unwalkable_after_staging() {
        let fixture = Fixture::new(
            "struct Guarded { #[cfg(feature = \"audio\")] sound: u8 }\nenum Cases { #[cfg_attr(feature = \"audio\", cfg(unix))] Audio, Normal }\n",
        );
        let widened = widen_with(&fixture.0, &[]).unwrap();
        // Opacity is decided by the crossing rule, not the source collector. Check
        // the staged signatures too: widening must not discard conditional members.
        for entries in [
            widened.entries,
            collect(&fixture.0, &[], Pass::default())
                .unwrap()
                .entries
                .into_values()
                .collect(),
        ] {
            let rule = crate::crossing::Rule::new(&entries);
            for name in ["Guarded", "Cases"] {
                let ty = syn::parse_str(name).unwrap();
                let shape = rule.shape("horizon_client::game", None, &ty);
                assert!(matches!(shape, crate::crossing::Shape::Named(..)));
                assert_eq!(
                    rule.crossing_of(&shape),
                    crate::crossing::Crossing::Opaque,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn widens_items_without_touching_uses_trait_impls_or_local_items() {
        let fixture = Fixture::new(
            r#"use std::fmt;
pub(crate) struct Game<'a> { world: u32, marker: &'a str }
struct Tuple(#[allow(dead_code)] u8, pub(crate) u16);
enum Kind { Named { value: u8 }, Tuple(u16) }
union Bits { byte: u8, word: u32 }
const LIMIT: u32 = 4;
const _: () = assert!(LIMIT == 4);
static COUNT: u32 = 0;
type Alias = u32;
trait Trait { fn call(&self); }
impl<'a> Game<'a> {
    const SIZE: u32 = 4;
    #[inline] pub(super) async fn call(&self) { struct Local; }
    #[cfg(test)] fn test_method() {}
}
impl Trait for Game<'_> { fn call(&self) {} }
macro_rules! untouched { () => { struct MacroItem; } }
#[cfg(test)] mod tests { struct Private; }
#[cfg(test)] struct TestItem;
#[test] fn test_function() {}
#[bench] fn bench_function() {}
mod inline { struct Inner; }
// café: span columns after non-ASCII text are character-based.
const LABEL: &str = "é"; struct AfterUnicode;
"#,
        );
        let result = widen_with(&fixture.0, &[]).unwrap();
        let source = fixture.game();
        for expected in [
            "pub struct Game",
            "pub world: u32",
            "pub marker:",
            "pub struct Tuple(#[allow(dead_code)] pub u8, pub u16)",
            "pub enum Kind { Named { value: u8 }, Tuple(u16) }",
            "pub union Bits { pub byte: u8, pub word: u32 }",
            "pub const LIMIT",
            "pub static COUNT",
            "pub type Alias",
            "pub trait Trait",
            "pub const SIZE",
            "pub async fn call",
            "pub mod inline { pub struct Inner; }",
            "pub struct AfterUnicode;",
        ] {
            assert!(
                source.contains(expected),
                "missing {expected:?} in {source}"
            );
        }
        assert!(!source.contains("pub const _:"));
        for unchanged in [
            "const _: () = assert!(LIMIT == 4);",
            "use std::fmt;",
            "struct Local;",
            "#[cfg(test)] fn test_method() {}",
            "impl Trait for Game<'_> { fn call(&self) {} }",
            "macro_rules! untouched { () => { pub struct MacroItem; } }",
            "#[cfg(test)] mod tests { struct Private; }",
            "#[cfg(test)] struct TestItem;",
            "#[test] fn test_function() {}",
            "#[bench] fn bench_function() {}",
        ] {
            assert!(source.contains(unchanged), "changed {unchanged:?}");
        }
        syn::parse_file(&source).unwrap();
        let field = result
            .entries
            .iter()
            .find(|entry| entry.path == "horizon_client::game::Game<'_>::world")
            .unwrap();
        assert_eq!(field.signature, "u32");
        assert_eq!(field.hash, "d7649d428b9ff33d");
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "horizon_client::game::Game<'_>::call")
        );
        assert!(
            !result
                .entries
                .iter()
                .any(|entry| entry.path.contains("TestItem")
                    || entry.path.contains("Local")
                    || entry.path.ends_with("test_function")
                    || entry.path.ends_with("bench_function")
                    || entry.path.ends_with("::_"))
        );
    }

    #[test]
    fn selected_lower_method_and_its_modules_and_receiver_become_reachable() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        let result = widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "# list\nlower::hidden::inner::Thing::run\n".into(),
            )],
        )
        .unwrap();
        let read = |path| fs::read_to_string(fixture.0.join(path)).unwrap();
        assert_eq!(read("crates/lower/src/lib.rs"), "pub mod hidden;\n");
        assert_eq!(
            read("crates/lower/src/hidden.rs"),
            "#[path = \"other.rs\"] pub mod inner;\nfn sibling() {}\n"
        );
        assert_eq!(
            read("crates/lower/src/other.rs"),
            "pub struct Thing(u32); impl Thing { pub fn run(&self) {} fn unrelated(&self) {} }\n"
        );
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
        );
        assert!(
            !result
                .entries
                .iter()
                .any(|entry| entry.path.contains("unrelated") || entry.path.contains("sibling"))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn listed_function_module_helpers_compile_from_outside() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        fixture.put("crates/lower/src/hidden.rs", "const VALUE: u32 = 5; fn helper() -> u32 { 7 } #[horizon_mod_api_macros::replaceable] fn listed() -> u32 { VALUE + helper() }\n");

        widen_with(&fixture.0, &[]).unwrap();
        // This standalone rustc fixture has no Cargo dependencies; the marker is a no-op.
        let file = fixture.0.join("crates/lower/src/hidden.rs");
        fs::write(
            &file,
            fs::read_to_string(&file)
                .unwrap()
                .replace("#[horizon_mod_api_macros::replaceable]", ""),
        )
        .unwrap();
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("fnr-lower-external-{}", std::process::id()));
        fs::create_dir_all(&out).unwrap();
        let result = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=rlib", "--crate-name=lower"])
            .arg(fixture.0.join("crates/lower/src/lib.rs"))
            .arg("--out-dir")
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let copied = out.join("copied.rs");
        fs::write(
            &copied,
            "pub fn copied() -> u32 { lower::hidden::VALUE + lower::hidden::helper() }",
        )
        .unwrap();
        let result = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=metadata",
                "-Dwarnings",
                "--extern",
            ])
            .arg(format!("lower={}", out.join("liblower.rlib").display()))
            .arg(&copied)
            .arg("--out-dir")
            .arg(&out)
            .output()
            .unwrap();
        fs::remove_dir_all(out).unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    /// A crate whose module `parts` holds an `impl` of a type that `hidden`, listed as a whole for
    /// its marked function, declares.
    fn split_impl(hidden: &str, parts: &str) -> Fixture {
        let fixture = Fixture::new("struct Game;\n");
        fixture.put(
            "crates/horizon-lower/Cargo.toml",
            "[package]\nname = 'horizon-lower'\nversion = '0.1.0'\n",
        );
        fixture.put(
            "crates/horizon-lower/src/lib.rs",
            "mod hidden; pub mod other;\n",
        );
        fixture.put(
            "crates/horizon-lower/src/other.rs",
            "pub struct Thing; pub struct Size;\n",
        );
        fixture.put(
            "crates/horizon-lower/src/hidden.rs",
            &format!("#[horizon_mod_api_macros::replaceable] fn listed() {{}}\n{hidden}"),
        );
        fixture.put("crates/horizon-lower/src/hidden/parts.rs", parts);
        fixture
    }

    const PARTS: &str = "horizon_lower::hidden::parts::";

    const KEPT: &str = "use crate::other::Size;\n#[cfg(windows)] use crate::other::Size as String;\nstruct Thing<'a>(&'a u32);\nimpl<'a> Thing<'a> { fn new(x: &'a u32) -> Self { Self(x) } }\n";
    const MOVED: &str = "impl Thing<'_> { fn size(&self, _: &Size) -> u32 { *self.0 } fn named(&self, _: &String) {} }\n";

    /// `KEPT` with `MOVED` in a module of its own, widened, and the entries it lists.
    fn moved_impl() -> (Fixture, Vec<Internal>) {
        let fixture = split_impl(
            &format!("{KEPT}mod parts;\n"),
            &format!("use super::*;\n{MOVED}"),
        );
        let list = [("internals.txt", format!("{PARTS}Thing\n"))];
        let pass = Pass {
            listing: true,
            ..Pass::default()
        };
        let listed = collect(&fixture.0, &list, pass).unwrap().entries;
        let entries = widen_with(&fixture.0, &list).unwrap().entries;
        assert_eq!(listed.into_values().collect::<Vec<_>>(), entries);
        (fixture, entries)
    }

    #[test]
    fn an_impl_moved_to_another_module_keeps_its_entries() {
        let before = split_impl(&format!("{KEPT}{MOVED}"), "");
        let before = widen_with(&before.0, &[]).unwrap().entries;
        let (_after, mut entries) = moved_impl();
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == "horizon_lower::hidden::Thing<'_>::size")
        );
        // The parent's conditional import is read as it is for a method that stands there.
        assert!(entries.iter().any(|entry| {
            entry
                .refs
                .get("String")
                .is_some_and(|to| to.ends_with("::Size"))
        }));
        entries.retain(|entry| entry.path != "horizon_lower::hidden::parts");
        assert_eq!(before, entries);
    }

    #[test]
    #[ignore = "daily"]
    fn a_method_moved_to_another_module_compiles_from_outside() {
        let (after, _) = moved_impl();
        // As a mod reaches it: the declared method's type, re-exported from the staged crate.
        let file = after.0.join("crates/horizon-lower/src/hidden.rs");
        let staged = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            staged.replace("#[horizon_mod_api_macros::replaceable]", ""),
        )
        .unwrap();
        let user = after.0.join("user.rs");
        fs::write(&user, "pub use horizon_lower::hidden::Thing;\npub fn uses(size: &horizon_lower::other::Size) -> u32 { Thing::new(&3).size(size) }\n").unwrap();
        for (source, name) in [
            (
                after.0.join("crates/horizon-lower/src/lib.rs"),
                "horizon_lower",
            ),
            (user, "user"),
        ] {
            let result = std::process::Command::new("rustc")
                .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
                .args(["--crate-name", name, "-L"])
                .arg(&after.0)
                .arg("--extern=horizon_lower")
                .args(if name == "user" {
                    &["-Dwarnings"][..]
                } else {
                    &[]
                })
                .arg(source)
                .arg("--out-dir")
                .arg(&after.0)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{error}");
        }
    }

    #[test]
    fn an_impl_that_is_no_plain_file_split_is_refused() {
        let refused = |hidden: &str, parts: &str, error: &str| {
            let module = if hidden.contains("mod parts") {
                ""
            } else {
                "mod parts;"
            };
            let fixture = split_impl(&format!("{hidden}\n{module}\n"), parts);
            let list = [("internals.txt", format!("{PARTS}Thing\n"))];
            let result = widen_with(&fixture.0, &list).map(|widened| widened.entries.len());
            assert!(
                result.as_ref().is_err_and(|e| e.contains(error)),
                "{parts}: {result:?}"
            );
        };
        let thing = "struct Thing; struct Size;";
        let run = "impl Thing { fn run(&self) {} }";
        for (parts, error) in [
            // The type under another name, beside another type of its name.
            (
                "use super::*; use super::Thing as Owner; use crate::other::Thing; impl Owner { fn compare(&self, _: Thing) {} }",
                "item not found",
            ),
            // The type or an argument may be another one, on some systems.
            (
                "use super::*; #[cfg(windows)] use crate::other::Thing; impl Thing { fn run(&self) {} }",
                "`Thing` is not taken from",
            ),
            (
                "use super::*; #[cfg(windows)] use crate::other::Size; impl Thing { fn fit(&self, _: [Size; 2]) {} }",
                "`Size` is not taken from",
            ),
            (
                "use super::*; use crate::other::Thing as r#Thing; impl Thing { fn run(&self) {} }",
                "`Thing` is not taken from",
            ),
            (
                "#![cfg(windows)] use super::*; impl Thing { fn run(&self) {} }",
                "starts with a `#![cfg]`",
            ),
            (
                "#![cfg(test)] use super::*; impl Thing { fn run(&self) {} }",
                "starts with a `#![cfg]`",
            ),
            (
                "use super::*; struct Size; impl Thing { fn fit(&self, _: Size) {} }",
                "`Size` is not taken from",
            ),
            (
                "use super::*; impl Thing { fn fit(&self, _: super::Size) {} }",
                "`super` is not taken from",
            ),
            (
                "use super::*; impl Thing { fn fit(&self, _: size!()) {} }",
                "`size!` is not taken from",
            ),
            (
                "use super::*; use crate::other::*; impl Thing { fn run(&self) {} }",
                "no other glob",
            ),
            ("impl super::Thing { fn run(&self) {} }", "no other glob"),
            (
                "use super::*; make_types!(); impl Thing { fn run(&self) {} }",
                "a macro",
            ),
            (
                "use super::*; impl super::Thing { fn run(&self) {} }",
                "without a path",
            ),
            ("use super::*; impl Thing {}", "adds nothing"),
            (
                "use super::*; impl Thing { #[cfg(test)] fn run(&self) {} }",
                "adds nothing",
            ),
        ] {
            refused(thing, parts, error);
        }
        let run = format!("use super::*; {run}");
        // Two specializations would share one path.
        refused(
            "use crate::other::Size; struct Thing<T>(T); impl Thing<Size> { fn run(&self) {} }",
            "use super::*; impl Thing<u8> { fn run(&self) {} }",
            "type arguments",
        );
        refused(
            &format!("{thing} impl Thing {{ fn run(&self) {{}} }}"),
            &run,
            "listed already",
        );
        refused(
            &format!("struct Thing; mod parts {{ {run} }}"),
            &run,
            "inline module",
        );
        refused("#[cfg(windows)] struct Thing;", &run, "depends on a cfg");
        refused("use crate::other::Thing;", &run, "not a listed struct");
    }

    #[test]
    fn marked_replaceable_functions_are_widened() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        let file = fixture.0.join("crates/lower/src/other.rs");
        let text = fs::read_to_string(&file)
            .unwrap()
            .replace("fn run", "#[horizon_mod_api_macros::replaceable] fn run");
        fs::write(file, text).unwrap();
        let result = widen_with(&fixture.0, &[]).unwrap();
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
        );
        assert!(
            fs::read_to_string(fixture.0.join("crates/lower/src/other.rs"))
                .unwrap()
                .contains("pub fn run")
        );
    }

    #[test]
    fn a_marked_function_widens_the_fragments_its_module_includes() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        fixture.put(
            "crates/lower/src/hidden.rs",
            "#[horizon_mod_api_macros::replaceable] fn sibling() {}\ninclude!(\"hidden/sensor.rs\");\n",
        );
        fixture.put("crates/lower/src/hidden/sensor.rs", "fn sense() {}\n");
        let result = widen_with(&fixture.0, &[]).unwrap();
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "lower::hidden::sense")
        );
        assert!(
            fs::read_to_string(fixture.0.join("crates/lower/src/hidden/sensor.rs"))
                .unwrap()
                .contains("pub fn sense")
        );
    }

    #[test]
    fn ineligible_marker_is_an_error_and_does_not_write_sources() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        fixture.put(
            "crates/lower/src/other.rs",
            "#[horizon_mod_api_macros::replaceable] const fn missing() {} ",
        );
        let error =
            widen_with(&fixture.0, &[("internals.txt", "# one\n# two\n".into())]).unwrap_err();
        assert!(
            error.replace('\\', "/").contains(
                "#[horizon_mod_api_macros::replaceable] on lower::hidden::inner::missing"
            ),
            "{error}"
        );
        assert_eq!(fixture.game(), "struct Game;\n");
    }

    #[test]
    fn signatures_track_bounds_and_types_but_not_bodies_or_docs() {
        let one = Fixture::new(
            "/// one\nstruct Game<T> where T: Copy { value: T }\nfn work() -> u32 { 1 }\n",
        );
        let two = Fixture::new(
            "/// two\nstruct Game<T> where T: Clone { value: T }\nfn work() -> u32 { 2 }\n",
        );
        let first = widen_with(&one.0, &[]).unwrap();
        let second = widen_with(&two.0, &[]).unwrap();
        let lookup = |entries: Vec<Internal>| {
            entries
                .into_iter()
                .map(|entry| (entry.path.clone(), entry))
                .collect::<BTreeMap<_, _>>()
        };
        let (first, second) = (lookup(first.entries), lookup(second.entries));
        assert_ne!(
            first["horizon_client::game::Game"].hash,
            second["horizon_client::game::Game"].hash
        );
        assert_eq!(
            first["horizon_client::game::work"],
            second["horizon_client::game::work"]
        );
    }

    #[test]
    fn manifest_is_sorted_deterministic_and_independent_of_visibility() {
        let game = "pub struct Game;\nimpl Game { pub fn z(&self) {} fn a(&self) {} }\n";
        let one = Fixture::new(game);
        let two = Fixture::new(game);
        let first = widen_with(&one.0, &[]).unwrap();
        let second = widen_with(&two.0, &[]).unwrap();
        assert_eq!(
            serde_json::to_string(&first.entries).unwrap(),
            serde_json::to_string(&second.entries).unwrap()
        );
        assert!(
            first
                .entries
                .windows(2)
                .all(|pair| pair[0].path < pair[1].path)
        );
        let again = widen_with(&one.0, &[]).unwrap();
        assert_eq!(first.entries, again.entries);
        assert!(again.changed.is_empty());
    }

    fn by_key(entries: &[Internal]) -> BTreeMap<(String, &'static str, String), String> {
        entries
            .iter()
            .map(|e| ((e.path.clone(), e.kind, e.cfg.clone()), e.hash.clone()))
            .collect()
    }

    #[test]
    fn a_field_and_a_method_of_one_name_are_both_listed() {
        let fixture = Fixture::new(
            "struct Round { listening: bool }\nimpl Round { fn listening(&self) -> bool { self.listening } }\n",
        );
        let entries = by_key(&widen_with(&fixture.0, &[]).unwrap().entries);
        let path = "horizon_client::game::Round::listening".to_owned();
        assert!(entries.contains_key(&(path.clone(), "field", String::new())));
        assert!(entries.contains_key(&(path, "method", String::new())));
    }

    #[test]
    fn a_method_fingerprint_follows_its_impl_bounds_but_not_trait_docs() {
        let hashes = |game: &str| by_key(&widen_with(&Fixture::new(game).0, &[]).unwrap().entries);
        let key = |path: &str, kind| (format!("horizon_client::game::{path}"), kind, String::new());
        let loose = hashes(
            "struct Slots<K>(K);\nimpl<K: PartialEq> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// One.\n    fn go(&self);\n}\n",
        );
        let tight = hashes(
            "struct Slots<K>(K);\nimpl<K: PartialEq + Clone> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// Two.\n    fn go(&self);\n}\n",
        );
        let new = key("Slots<K>::new", "method");
        assert_ne!(loose[&new], tight[&new]);
        let ctl = key("Ctl", "trait");
        assert_eq!(loose[&ctl], tight[&ctl]);
    }

    #[test]
    fn guarded_alternatives_are_listed_under_their_conditions() {
        let fixture = Fixture::new(
            "mod pad {\n    #[cfg(feature = \"controllers\")]\n    mod hardware;\n    #[cfg(not(feature = \"controllers\"))]\n    mod hardware { type PadId = usize; }\n    mod nested { mod leaf; }\n}\n",
        );
        fixture.put(
            "crates/horizon-client/src/game/pad/hardware.rs",
            "type PadId = gilrs::GamepadId;\n",
        );
        fixture.put(
            "crates/horizon-client/src/game/pad/nested/leaf.rs",
            "struct Leaf;\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let pad: Vec<_> = entries
            .iter()
            .filter(|e| e.path == "horizon_client::game::pad::hardware::PadId")
            .map(|e| (e.cfg.as_str(), e.signature.as_str()))
            .collect();
        assert_eq!(
            pad,
            [
                (
                    "feature = \"controllers\"",
                    "type PadId = gilrs :: GamepadId ;"
                ),
                ("not (feature = \"controllers\")", "type PadId = usize ;"),
            ]
        );
        assert!(
            entries
                .iter()
                .any(|e| e.path == "horizon_client::game::pad::nested::leaf::Leaf")
        );
        assert!(
            fs::read_to_string(
                fixture
                    .0
                    .join("crates/horizon-client/src/game/pad/hardware.rs")
            )
            .unwrap()
            .starts_with("pub type PadId")
        );
    }
}
