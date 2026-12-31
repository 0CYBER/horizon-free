use super::shapes::Shapes;
use super::signatures::{
    TypeUses, clean_fields, configuration, shape_signature, signature_hash, trait_signature,
    type_path,
};
use super::source_edit::{Source, runs};
use super::{Internal, Widened};
use crate::{game_modules::Parses, source::owner};
use mod_source::modules::{conditions, test_only};
use proc_macro2::Span;
use quote::{ToTokens, quote};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::{Fields, ImplItem, Item, Visibility, spanned::Spanned, visit::Visit};

pub(super) type EntryKey = (String, &'static str, String);

#[derive(Default)]
pub(super) struct Pass {
    /// Every file read, parsed once for the module walks, the edits and the name index.
    pub(super) parses: Rc<Parses>,
    pub(super) sources: Vec<Source>,
    /// Each loaded file's index in `sources`, by the path it was loaded with.
    pub(super) indices: HashMap<PathBuf, usize>,
    /// The library root of each lower crate visited, from its manifest.
    pub(super) libraries: HashMap<String, PathBuf>,
    /// By path, kind and condition: a field and a method of one name are two entries, and so are
    /// two guarded alternatives of one item.
    pub(super) entries: BTreeMap<EntryKey, Internal>,
    pub(super) uses: BTreeMap<EntryKey, (String, TypeUses)>,
    pub(super) staged_exports: BTreeSet<String>,
    /// The conditions of the module being visited.
    pub(super) cfg: Vec<String>,
    /// Widening only: the items and fields visited are made public and listed nowhere, for a
    /// lower-crate shape the wasm internals table walks (arismoko/horizon#589 W).
    pub(super) reaching: bool,
    pub(super) discovery: bool,
    pub(super) extensions: Vec<Extension>,
    /// The list alone is wanted: no edit is kept, and files are read side by side.
    pub(super) listing: bool,
    /// The name index, where an earlier step already read the game's crate into it.
    pub(super) shapes: Option<Shapes>,
}

/// The game's crate, by its library name.
pub(super) const GAME_CRATE: &str = "horizon_client";

/// One physical source contributing items to a logical module. Spans belong to this file.
pub(super) struct ModulePart {
    pub(super) file: usize,
    pub(super) tree: Rc<syn::File>,
    pub(super) cfg: Vec<String>,
}

/// A line of `internals.txt` that names a type in the file its methods were split into: `path` is
/// the line's, `parts` are that module's, and its parent `home` declares the type.
pub(super) struct Extension {
    pub(super) path: String,
    pub(super) home: String,
    pub(super) home_cfg: String,
    pub(super) ident: String,
    pub(super) parts: Vec<ModulePart>,
}

/// Crates whose types are the mod API's own: their fields stay private in every build.
pub(super) const API_CRATES: &[&str] = &["mod_api"];

impl Pass {
    pub(super) fn load(&mut self, path: &Path) -> Result<usize, String> {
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

    pub(super) fn entry(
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

    pub(super) fn record(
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
    pub(super) fn member(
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
    pub(super) fn items(&mut self, file: usize, module: &str, items: &[Item]) {
        for item in items {
            self.item(file, module, item, true);
        }
    }

    pub(super) fn item(&mut self, file: usize, module: &str, item: &Item, children: bool) {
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

    pub(super) fn library(&mut self, root: &Path, krate: &str) -> Result<PathBuf, String> {
        if let Some(lib) = self.libraries.get(krate) {
            return Ok(lib.clone());
        }
        let (_, lib) = crate::source::crate_root(root, krate)?;
        self.libraries.insert(krate.to_owned(), lib.clone());
        Ok(lib)
    }

    /// `visit` of `items`: all in this pass, or, for a list, one run of them on each core, whose
    /// entries this pass takes over in the items' order. Returns the paths of the [`Extension`]s
    /// those readers found: the syntax trees stay on their threads, so this pass reads them again.
    pub(super) fn each_run<T: Sync>(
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

    pub(super) fn finish(self) -> Result<Widened, String> {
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
