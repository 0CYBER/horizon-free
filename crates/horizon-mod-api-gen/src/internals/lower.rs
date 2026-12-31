use super::pass::{API_CRATES, Extension, GAME_CRATE, ModulePart, Pass};
use super::shapes::{NameIndex, Shapes, bound};
use super::signatures::{Names, configuration};
use super::source_edit::{read_outline, read_source, runs};
use crate::source::owner;
use mod_source::modules::{ModuleFile, conditions, test_only};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    rc::Rc,
};
use syn::{ImplItem, Item, ext::IdentExt, visit::Visit};

impl ModulePart {
    fn items(&self) -> impl Iterator<Item = (&Self, &Item)> {
        self.tree.items.iter().map(move |item| (self, item))
    }
}

impl Pass {
    /// An explicit internals entry names an item. A replacement's body can use other items
    /// in the source module, so a marker passes the module path and widens it as a unit.
    pub(super) fn lower(
        &mut self,
        root: &Path,
        path: &str,
        whole_module: bool,
    ) -> Result<(), String> {
        self.cfg.clear();
        let parsed: syn::Path = syn::parse_str(path).map_err(|e| format!("invalid path: {e}"))?;
        let mut segments = parsed.segments.iter().peekable();
        let crate_name = segments.next().ok_or("empty path")?.ident.to_string();
        let lib = self.library(root, &crate_name)?;
        let file = self.load(&lib)?;
        let mut dir = self.sources[file]
            .path
            .parent()
            .expect("source parent")
            .to_owned();
        let mut parts = self.module_parts(file, Rc::clone(&self.sources[file].parsed))?;
        let mut module = crate_name;
        let (mut home_cfg, mut inline, mut guarded) = (String::new(), false, false);
        while let Some(segment) = segments.next() {
            let ident = &segment.ident;
            let items = || parts.iter().flat_map(ModulePart::items);
            let child = items().find_map(|(part, item)| match item {
                Item::Mod(value) if value.ident == *ident && !test_only(&value.attrs) => {
                    Some((part, item, value))
                }
                _ => None,
            });
            if let Some((part, item, child)) = child {
                let file = part.file;
                self.cfg.clone_from(&part.cfg);
                self.item(file, &module, item, false);
                module = format!("{module}::{ident}");
                if !whole_module && segments.peek().is_none() {
                    return Ok(());
                }
                home_cfg = configuration(&self.cfg, &[]);
                self.cfg.extend(conditions(&child.attrs));
                inline = child.content.is_some();
                if let Some((_, inner)) = &child.content {
                    let tree = syn::File {
                        shebang: None,
                        attrs: Vec::new(),
                        items: inner.clone(),
                    };
                    parts = self.module_parts(file, Rc::new(tree))?;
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
                    let file = self.load(&child_path)?;
                    let tree = Rc::clone(&self.sources[file].parsed);
                    guarded |= tree.attrs.iter().any(|attr| {
                        attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr")
                    });
                    parts = self.module_parts(file, tree)?;
                }
                continue;
            }
            if whole_module {
                return Err("module not found".into());
            }
            let Some(member) = segments.next() else {
                let selected = items().filter(|(_, item)| match item {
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
                let mut found = false;
                for (part, item) in selected {
                    self.cfg.clone_from(&part.cfg);
                    self.item(part.file, &module, item, false);
                    found = true;
                }
                if found {
                    return Ok(());
                }
                let extends = items().any(|(_, item)| {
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
                    home: home.to_owned(),
                    home_cfg,
                    ident: ident.to_string(),
                    parts,
                });
                return Ok(());
            };
            if segments.next().is_none() {
                let member_name = &member.ident;
                let mut found = false;
                for (part, item) in items() {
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
                                self.cfg.clone_from(&part.cfg);
                                self.cfg.extend(conditions(&block.attrs));
                                self.member(
                                    part.file,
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
                    for (part, item) in items() {
                        if matches!(item, Item::Struct(value) if value.ident == *ident)
                            || matches!(item, Item::Enum(value) if value.ident == *ident)
                            || matches!(item, Item::Union(value) if value.ident == *ident)
                        {
                            self.cfg.clone_from(&part.cfg);
                            self.item(part.file, &module, item, false);
                        }
                    }
                    return Ok(());
                }
            }
            return Err("item not found".into());
        }
        if whole_module {
            for part in parts {
                self.cfg = part.cfg;
                self.items(part.file, &module, &part.tree.items);
            }
            Ok(())
        } else {
            Err("path names a crate, not an item".into())
        }
    }

    /// Keep a literal include in its parent's scope, but edit each declaration in the
    /// source that owns its spans. Generated includes are handled by the source reader.
    fn module_parts(
        &mut self,
        file: usize,
        tree: Rc<syn::File>,
    ) -> Result<Vec<ModulePart>, String> {
        let mut parts = vec![ModulePart {
            file,
            tree,
            cfg: self.cfg.clone(),
        }];
        let mut next = 0;
        while next < parts.len() {
            let file = parts[next].file;
            let tree = Rc::clone(&parts[next].tree);
            for item in &tree.items {
                let Item::Macro(mac) = item else { continue };
                if !mac.mac.path.is_ident("include") || test_only(&mac.attrs) {
                    continue;
                }
                let Ok(at) = syn::parse2::<syn::LitStr>(mac.mac.tokens.clone()) else {
                    continue;
                };
                let dir = self.sources[file].path.parent().expect("source parent");
                let path = crate::replace::lexical(&dir.join(at.value()));
                let fragment = self.load(&path)?;
                let tree = Rc::clone(&self.sources[fragment].parsed);
                let mut cfg = parts[next].cfg.clone();
                cfg.extend(conditions(&mac.attrs));
                parts.push(ModulePart {
                    file: fragment,
                    tree,
                    cfg,
                });
            }
            next += 1;
        }
        Ok(parts)
    }

    /// The methods an [`Extension`] names, listed under the type's own path. Every name in their
    /// signatures has to come from `use super::*`: the same text then means the same in both
    /// modules. Anything else is refused, not resolved.
    pub(super) fn extend(&mut self, extension: &Extension) -> Result<(), String> {
        let Extension { home, ident, .. } = extension;
        let items = || extension.parts.iter().flat_map(ModulePart::items);
        let scope = bound(items().map(|(_, item)| item))?;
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
        for (part, item) in items() {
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
            self.cfg.clone_from(&part.cfg);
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
                self.member(part.file, home, &path, block, member, &scope.names);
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
    pub(super) fn widen_trait_declarations(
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
            let (_, owner, _) = mod_surface::target::target_path(&marker.target)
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

    pub(super) fn shapes(&mut self, root: &Path) -> Result<(), String> {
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
    pub(super) fn list_game(&mut self, root: &Path, game: &[ModuleFile]) -> Result<(), String> {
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
}
