use crate::source::owner;
use mod_source::modules::{conditions, test_only};
use quote::ToTokens;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use syn::{Fields, Item, Visibility, ext::IdentExt, visit::Visit};

#[derive(Clone, Default)]
pub(super) struct TypeUses {
    pub(super) paths: BTreeSet<String>,
    pub(super) parameters: BTreeSet<String>,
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
    pub(super) fn item(item: &Item) -> Self {
        let mut uses = Self::default();
        uses.visit_item(item);
        uses
    }
}

/// The first segments of a signature's paths, and its macros as `name!`.
#[derive(Default)]
pub(super) struct Names(pub(super) BTreeSet<String>);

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

/// The attributes a layout's signature keeps: which fields exist, and whether another crate may
/// build it.
fn clean_attrs(attrs: &mut Vec<syn::Attribute>) {
    attrs.retain(|attr| {
        attr.path().is_ident("cfg")
            || attr.path().is_ident("cfg_attr")
            || attr.path().is_ident("non_exhaustive")
    });
}

pub(super) fn clean_fields(fields: &Fields) -> Fields {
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
pub(super) fn trait_signature(value: &syn::ItemTrait) -> syn::ItemTrait {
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

pub(super) fn configuration(outer: &[String], attrs: &[syn::Attribute]) -> String {
    let all: Vec<String> = outer.iter().cloned().chain(conditions(attrs)).collect();
    match &all[..] {
        [] => String::new(),
        [one] => one.clone(),
        many => format!("all({})", many.join(", ")),
    }
}

pub(super) fn type_path(module: &str, ident: &syn::Ident, generics: &syn::Generics) -> String {
    let (_, arguments, _) = generics.split_for_impl();
    let ty: syn::Type = syn::parse_quote!(#ident #arguments);
    format!("{module}::{}", owner(&ty))
}
