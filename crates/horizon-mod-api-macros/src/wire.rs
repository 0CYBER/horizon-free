//! The owned-value Wire derive. Call-table borrowing is deliberately not handled here.
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, Type, parse_quote, visit::Visit};

pub(crate) fn expand(mut input: DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let mut via: Option<Type> = None;
    let mut before: Option<u32> = None;
    let mut previous: Option<Type> = None;
    let mut contract: Option<syn::Path> = None;
    let mut internal_field_layouts = false;
    let mut published: Option<syn::LitStr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("wire") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("crate") {
                    if contract.is_some() {
                        return Err(meta.error("duplicate Wire contract path"));
                    }
                    contract = Some(meta.value()?.parse()?);
                    return Ok(());
                }
                if meta.path.is_ident("internal_field_layouts") && !internal_field_layouts {
                    internal_field_layouts = true;
                    return Ok(());
                }
                if meta.path.is_ident("name") && published.is_none() {
                    published = Some(meta.value()?.parse()?);
                    return Ok(());
                }
                if meta.path.is_ident("before") && before.is_none() {
                    before = Some(meta.value()?.parse::<syn::LitInt>()?.base10_parse()?);
                    return Ok(());
                }
                if meta.path.is_ident("previous") && previous.is_none() {
                    previous = Some(meta.value()?.parse()?);
                    return Ok(());
                }
                if !meta.path.is_ident("via") || via.is_some() {
                    return Err(meta.error("expected one `via = Type`"));
                }
                via = Some(meta.value()?.parse()?);
                Ok(())
            })?;
        }
    }
    let w = contract.unwrap_or_else(|| parse_quote!(::mod_api::wire));
    if before.is_some() != previous.is_some() {
        return Err(syn::Error::new_spanned(
            name,
            "use `before = N, previous = Type` together",
        ));
    }
    if via.is_some() && (internal_field_layouts || published.is_some() || previous.is_some()) {
        return Err(syn::Error::new_spanned(
            name,
            "internal_field_layouts, name and previous require a structural derive",
        ));
    }
    if via.is_none() {
        for param in input.generics.type_params_mut() {
            param.bounds.push(parse_quote!(#w::Wire));
        }
    }
    if let Some(via) = &via {
        let where_clause = input.generics.make_where_clause();
        where_clause.predicates.push(parse_quote!(#via: #w::Wire));
        where_clause
            .predicates
            .push(parse_quote!(#via: for<'__wire> ::core::convert::From<&'__wire Self>));
        where_clause
            .predicates
            .push(parse_quote!(Self: ::core::convert::TryFrom<#via>));
    }
    let (imp, ty, clause) = input.generics.split_for_impl();
    if let Some(via) = via {
        return Ok(quote! {
            #[automatically_derived]
            impl #imp #w::Wire for #name #ty #clause {
                const MIN: ::core::primitive::usize = <#via as #w::Wire>::MIN;
                const LAYOUT_SEED: ::core::primitive::u64 = #w::layout_name("via");
                fn layout(visiting: &mut ::std::vec::Vec<&'static ::core::primitive::str>) -> ::core::primitive::u64 {
                    <#via as #w::Wire>::layout(visiting)
                }
                fn put(&self, out: &mut #w::Writer) {
                    out.put(&<#via as ::core::convert::From<&Self>>::from(self));
                }
                fn put_owned(self, out: &mut #w::Writer) { self.put(out); }
                fn take(input: &mut #w::Reader<'_>) -> ::core::result::Result<Self, #w::WireError> {
                    <Self as ::core::convert::TryFrom<#via>>::try_from(input.take::<#via>()?)
                        .map_err(|_| #w::WireError::Invalid(::core::stringify!(#name)))
                }
            }
        });
    }
    let layout_name = published.map_or_else(|| name.to_string(), |published| published.value());
    let mut layout = quote!(#w::layout_name(#layout_name));
    let mut min = quote!(0usize);
    let mut puts = Vec::new();
    let mut owned = Vec::new();
    let mut takes = Vec::new();
    let shape;
    let nested;
    // Whether an enum's layout depends on the revision asked about.
    let mut versioned = false;
    // The newest revision a mark names.
    let mut newest = 0u32;
    let mut schema = Vec::new();
    match &input.data {
        Data::Struct(data) => {
            shape = match &data.fields {
                Fields::Named(_) => "record",
                Fields::Unnamed(_) => "tuple",
                Fields::Unit => "unit",
            };
            nested = !matches!(data.fields, Fields::Unit);
            let (pattern, fields) = fields(&data.fields);
            let build = construct(&data.fields, quote!(Self))?;
            for (index, (field, bind)) in data.fields.iter().zip(&fields).enumerate() {
                let label = field
                    .ident
                    .as_ref()
                    .map_or_else(|| index.to_string(), ToString::to_string);
                let ft = &field.ty;
                schema
                    .push(quote!((#label, <#ft as #w::Wire>::layout(&mut ::std::vec::Vec::new()))));
                check_owned(&field.ty)?;
                let ft = &field.ty;
                let since = Since::of_field(field)?;
                newest = newest.max(since.as_ref().map_or(0, |since| since.revision));
                if since.is_none() {
                    min = quote!(#min + <#ft as #w::Wire>::MIN);
                }
                layout = field_layout(layout, field, since.as_ref(), &w);
                puts.push(put_field(quote!(out.put(#bind);), since.as_ref()));
                owned.push(put_field(quote!(out.put_owned(#bind);), since.as_ref()));
            }
            takes.push(quote!(#build));
            puts = vec![quote!(let Self #pattern = self; #(#puts)*)];
            owned = vec![quote!(let Self #pattern = self; #(#owned)*)];
        }
        Data::Enum(data) => {
            shape = "enum";
            schema.push(quote!(("tag", <::core::primitive::u32 as #w::Wire>::layout(&mut ::std::vec::Vec::new()))));
            min = quote!(4usize);
            nested = data
                .variants
                .iter()
                .any(|v| !matches!(v.fields, Fields::Unit));
            // The cases added after the type was published, by their index.
            let mut added = Vec::new();
            for (index, variant) in data.variants.iter().enumerate() {
                if let Some(since) = Since::parse(&variant.attrs)? {
                    added.push((index as u32, since.revision));
                }
            }
            let newer = added.iter().map(|(index, since)| quote!((#index, #since)));
            let newer = quote!(&[#(#newer),*]);
            versioned = !added.is_empty();
            newest = added.iter().map(|(_, since)| *since).max().unwrap_or(0);
            for (index, variant) in data.variants.iter().enumerate() {
                let index = index as u32;
                let case = &variant.ident;
                let since = Since::parse(&variant.attrs)?;
                let before = layout;
                layout = match &since {
                    Some(_) => quote!(__wire_before),
                    None => before.clone(),
                };
                layout =
                    quote!(#w::layout_mix(#layout, #w::layout_name(::core::stringify!(#case))));
                let (pat, binds) = fields(&variant.fields);
                let pat = quote!(Self::#case #pat);
                // `fields` returns a constructor beginning with Self; enum cases supply that prefix.
                let build = construct(&variant.fields, quote!(Self::#case))?;
                // A case's number counts the cases before it that the other side has.
                let tag = if added.iter().any(|(earlier, _)| *earlier < index) {
                    quote!(&out.case(#index, #newer))
                } else {
                    quote!(&#index)
                };
                let (stands_in, stands_in_owned) = match &since {
                    Some(since) => {
                        let revision = since.revision;
                        let names: Vec<_> = (variant.fields.iter().enumerate())
                            .map(|(i, f)| f.ident.clone().unwrap_or_else(|| format_ident!("_{i}")))
                            .collect();
                        let write = |by_reference: bool| {
                            let refused = quote!(out.fail(#w::WireError::Newer(::core::concat!(::core::stringify!(#name), "::", ::core::stringify!(#case)))););
                            let write = match &since.absent {
                                Some(absent) if by_reference => quote! {
                                    #(let #names = #binds;)*
                                    let older: Self = #absent;
                                    older.put(out);
                                },
                                Some(absent) => quote! {
                                    #(let #names = &#binds;)*
                                    let older: Self = #absent;
                                    older.put(out);
                                },
                                None => refused,
                            };
                            quote!(if !out.knows(#revision) { #write return; })
                        };
                        (write(true), write(false))
                    }
                    None => Default::default(),
                };
                let mut ps = Vec::new();
                let mut os = Vec::new();
                if matches!(variant.fields, Fields::Unit) {
                    let label = format!("{index}:{case}");
                    schema.push(
                        quote!((#label, <() as #w::Wire>::layout(&mut ::std::vec::Vec::new()))),
                    );
                }
                for (field_index, (field, bind)) in variant.fields.iter().zip(binds).enumerate() {
                    let field_name = field
                        .ident
                        .as_ref()
                        .map_or_else(|| field_index.to_string(), ToString::to_string);
                    let label = format!("{index}:{case}.{field_name}");
                    let ft = &field.ty;
                    schema.push(
                        quote!((#label, <#ft as #w::Wire>::layout(&mut ::std::vec::Vec::new()))),
                    );
                    check_owned(&field.ty)?;
                    let since = Since::of_field(field)?;
                    versioned |= since.is_some();
                    newest = newest.max(since.as_ref().map_or(0, |since| since.revision));
                    layout = field_layout(layout, field, since.as_ref(), &w);
                    ps.push(put_field(quote!(out.put(#bind);), since.as_ref()));
                    os.push(put_field(quote!(out.put_owned(#bind);), since.as_ref()));
                }
                if let Some(since) = since {
                    let revision = since.revision;
                    layout = quote!({ let __wire_before = #before; if #w::layout_knows(#revision) { #layout } else { __wire_before } });
                }
                puts.push(quote!(#pat => { #stands_in out.put(#tag); #(#ps)* }));
                owned.push(quote!(#pat => { #stands_in_owned out.put(#tag); #(#os)* }));
                takes.push(quote!(#index => #build,));
            }
            let tag = if added.is_empty() {
                quote!(input.take::<::core::primitive::u32>()?)
            } else {
                quote!(input.case(#newer)?)
            };
            puts = vec![quote!(match self { #(#puts,)* _ => ::core::unreachable!() })];
            owned = vec![quote!(match self { #(#owned,)* _ => ::core::unreachable!() })];
            takes = vec![
                quote!(match #tag { #(#takes)* tag => return ::core::result::Result::Err(#w::WireError::Tag(tag)) }),
            ];
        }
        Data::Union(_) => return Err(syn::Error::new_spanned(name, "Wire cannot encode a union")),
    }
    layout = quote!(#w::layout_mix(#w::layout_name(#shape), #layout));
    // Unit enum variants have no child layouts or recursion to evaluate. Fold
    // their constant hash chain here rather than leaving its loops to LLVM.
    if matches!(&input.data, Data::Enum(_)) && !nested && !versioned {
        layout = quote!(const { #layout });
    }
    let take = if nested {
        quote!(input.nested(|input| ::core::result::Result::Ok(#(#takes)*)))
    } else {
        quote!(::core::result::Result::Ok(#(#takes)*))
    };
    let put = if nested {
        quote!(out.nested(|out| { #(#puts)* }))
    } else {
        quote!(#(#puts)*)
    };
    let put_owned = if nested {
        quote!(out.nested(|out| { #(#owned)* }))
    } else {
        quote!(#(#owned)*)
    };
    // An older form may have a different field type, not just fewer fields. Its own
    // derive supplies both the layout and the bytes. A value it cannot express gets
    // the same refusal as a case the older reader has no tag for.
    let (mut old_layout, mut old_put, mut old_take) = Default::default();
    if let Some((revision, was)) = before.zip(previous) {
        newest = newest.max(revision);
        min = quote!({
            let now = #min;
            let was = <#was as #w::Wire>::MIN;
            if now < was { now } else { was }
        });
        old_layout = quote! {
            if !#w::layout_knows(#revision) {
                return <#was as #w::Wire>::layout(visiting);
            }
        };
        old_put = quote! {
            if !out.knows(#revision) {
                match <#was as ::core::convert::TryFrom<&Self>>::try_from(self) {
                    ::core::result::Result::Ok(value) => out.put(&value),
                    ::core::result::Result::Err(_) => out.fail(#w::WireError::Newer(::core::stringify!(#name))),
                }
                return;
            }
        };
        old_take = quote! {
            if !input.knows(#revision) {
                return <Self as ::core::convert::TryFrom<#was>>::try_from(input.take::<#was>()?)
                    .map_err(|_| #w::WireError::Invalid(::core::stringify!(#name)));
            }
        };
    }
    let old_owned = before.map(|revision| {
        quote! {
            if !out.knows(#revision) { return <Self as #w::Wire>::put(&self, out); }
        }
    });
    // Explicit internal opt-in: do not emit a cfg(test) trait method in external
    // derives, whose mod_api dependency is compiled without cfg(test).
    let schema = internal_field_layouts.then(|| {
        quote! {
            #[cfg(test)]
            fn __field_layouts() -> ::core::option::Option<::std::vec::Vec<(&'static ::core::primitive::str, ::core::primitive::u64)>> { ::core::option::Option::Some(::std::vec![#(#schema),*]) }
        }
    });
    let known = (newest > 0).then(|| {
        quote!(const { ::core::assert!(#newest <= #w::REVISION, "a `since` past `wire::REVISION`: raise it") };)
    });
    Ok(quote! {
        #[allow(unreachable_patterns, unused_variables)]
        #[automatically_derived]
            impl #imp #w::Wire for #name #ty #clause {
            #schema
            const MIN: ::core::primitive::usize = #min;
            const LAYOUT_SEED: ::core::primitive::u64 = #w::layout_name(#layout_name);
            fn layout(visiting: &mut ::std::vec::Vec<&'static ::core::primitive::str>) -> ::core::primitive::u64 {
                #known
                #old_layout
                let identity = ::core::any::type_name::<Self>();
                if visiting.contains(&identity) { return #w::layout_name("recursive"); }
                visiting.push(identity);
                let hash = #layout;
                visiting.pop();
                hash
            }
            fn put(&self, out: &mut #w::Writer) { #old_put #put }
            fn put_owned(self, out: &mut #w::Writer) { #old_owned #put_owned }
            fn take(input: &mut #w::Reader<'_>) -> ::core::result::Result<Self, #w::WireError> { #old_take #take }
        }
    })
}

/// `#[wire(since = 3, absent = expr)]` on a field or case added after its type was published:
/// the wire form's revision (`mod_vocab::wire::REVISION`) that has it, and what a mod built before
/// means by leaving it out. A field needs `absent`. A case may have one, an expression of the
/// type over the case's fields by reference (a tuple's are `_0`, `_1`): what such a mod gets in
/// its place, instead of a refusal.
struct Since {
    revision: u32,
    absent: Option<syn::Expr>,
}

impl Since {
    fn parse(attrs: &[syn::Attribute]) -> syn::Result<Option<Self>> {
        let (mut revision, mut absent) = (None, None);
        for attr in attrs.iter().filter(|attr| attr.path().is_ident("wire")) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("since") && revision.is_none() {
                    revision = Some(meta.value()?.parse::<syn::LitInt>()?.base10_parse()?);
                } else if meta.path.is_ident("absent") && absent.is_none() {
                    absent = Some(meta.value()?.parse()?);
                } else {
                    return Err(meta.error("expected one `since = N` and one `absent = value`"));
                }
                Ok(())
            })?;
            if revision.is_none() {
                return Err(syn::Error::new_spanned(attr, "`since = N` is missing"));
            }
        }
        Ok(revision.map(|revision| Self { revision, absent }))
    }

    fn of_field(field: &syn::Field) -> syn::Result<Option<Self>> {
        let since = Self::parse(&field.attrs)?;
        if since.as_ref().is_some_and(|since| since.absent.is_none()) {
            return Err(syn::Error::new_spanned(
                field,
                "say what a mod that leaves the field out means: `absent = value`",
            ));
        }
        Ok(since)
    }
}

/// `put`, skipped for a side that doesn't have the field.
fn put_field(put: TokenStream, since: Option<&Since>) -> TokenStream {
    match since {
        Some(Since { revision, .. }) => quote!(if out.knows(#revision) { #put }),
        None => put,
    }
}

fn fields(fields: &Fields) -> (TokenStream, Vec<syn::Ident>) {
    let binds: Vec<_> = fields
        .iter()
        .enumerate()
        .map(|(i, _)| format_ident!("__wire_f_{i}"))
        .collect();
    let pattern = match fields {
        Fields::Named(fields) => {
            let names = fields.named.iter().map(|f| &f.ident);
            quote!({ #(#names: #binds),* })
        }
        Fields::Unnamed(_) => quote!((#(#binds),*)),
        Fields::Unit => quote!(),
    };
    (pattern, binds)
}

fn construct(fields: &Fields, prefix: TokenStream) -> syn::Result<TokenStream> {
    let takes = fields
        .iter()
        .map(|field| {
            Ok(match Since::of_field(field)? {
                Some(Since { revision, absent }) => {
                    quote!(if input.knows(#revision) { input.take()? } else { #absent })
                }
                None => quote!(input.take()?),
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;
    Ok(match fields {
        Fields::Named(fields) => {
            let names = fields.named.iter().map(|f| &f.ident);
            quote!(#prefix { #(#names: #takes),* })
        }
        Fields::Unnamed(_) => quote!(#prefix (#(#takes),*)),
        Fields::Unit => prefix,
    })
}

fn field_layout(
    previous: TokenStream,
    field: &syn::Field,
    since: Option<&Since>,
    w: &syn::Path,
) -> TokenStream {
    let ty = &field.ty;
    let name = field
        .ident
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let with = |previous: TokenStream| quote!(#w::layout_mix(#w::layout_mix(#previous, #w::layout_name(#name)), <#ty as #w::Wire>::layout(visiting)));
    match since {
        Some(Since { revision, .. }) => {
            let with = with(quote!(__wire_before));
            quote!({ let __wire_before = #previous; if #w::layout_knows(#revision) { #with } else { __wire_before } })
        }
        None => with(previous),
    }
}

fn check_owned(ty: &Type) -> syn::Result<()> {
    struct Borrowed(Option<syn::Error>);
    impl<'ast> Visit<'ast> for Borrowed {
        fn visit_type_path(&mut self, p: &'ast syn::TypePath) {
            if p.path.segments.last().is_some_and(|s| s.ident == "Cow") {
                if let syn::PathArguments::AngleBracketed(args) =
                    &p.path.segments.last().unwrap().arguments
                {
                    for arg in &args.args {
                        if let syn::GenericArgument::Type(t) = arg {
                            self.visit_type(t);
                        }
                    }
                }
                return;
            }
            syn::visit::visit_type_path(self, p);
        }
        fn visit_lifetime(&mut self, lifetime: &'ast syn::Lifetime) {
            if lifetime.ident != "static" {
                self.0 = Some(syn::Error::new_spanned(
                    lifetime,
                    "Wire is for owned values; a borrowed record crosses as a call argument",
                ));
            }
        }
        fn visit_type_reference(&mut self, r: &'ast syn::TypeReference) {
            let static_str = r.mutability.is_none()
                && r.lifetime.as_ref().is_some_and(|l| l.ident == "static")
                && matches!(&*r.elem, Type::Path(p) if p.path.is_ident("str"));
            if !static_str {
                self.0 = Some(syn::Error::new_spanned(
                    r,
                    "Wire is for owned values; a borrowed record crosses as a call argument",
                ));
            }
        }
    }
    let mut check = Borrowed(None);
    check.visit_type(ty);
    check.0.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_expand_to_rust_items() {
        for source in [
            "struct Named { a: u32, b: String }",
            "struct Tuple(u32, String);",
            "struct Unit;",
            "enum Plain { A = 7, B = 9 }",
            "enum Empty {}",
            "struct Shadow { out: u32, input: u8 }",
            "enum Payload { A(u32), B { text: String }, C }",
            "struct Generic<T, const N: usize> { value: [T; N] }",
            "struct Recursive { children: Vec<Recursive> }",
            "#[wire(via = String)] struct Checked(String);",
            "struct Static { text: &'static str }",
        ] {
            let expanded = expand(syn::parse_str(source).unwrap()).unwrap();
            syn::parse2::<syn::ItemImpl>(expanded).unwrap_or_else(|e| panic!("{source}: {e}"));
        }
    }

    #[test]
    fn contract_path_reaches_bounds_fields_and_via() {
        for source in [
            "#[wire(crate = ::mod_vocab::wire)] struct Generic<T> { value: T }",
            "#[wire(crate = ::mod_vocab::wire, via = String)] struct Checked(String);",
            "#[wire(crate = ::mod_vocab::wire)] enum Payload { A(String), B }",
        ] {
            let output = expand(syn::parse_str(source).unwrap()).unwrap();
            syn::parse2::<syn::ItemImpl>(output.clone()).unwrap();
            let output = output.to_string();
            assert!(output.contains("mod_vocab"));
            assert!(!output.contains("mod_api"));
        }
        assert!(
            expand(syn::parse_quote!(
                #[wire(crate = a, crate = b)]
                struct Duplicate;
            ))
            .is_err()
        );
    }

    #[test]
    fn field_schema_is_opt_in_for_internal_api_tests_only() {
        let ordinary = expand(syn::parse_quote!(
            struct Ordinary {
                value: u32,
            }
        ))
        .unwrap();
        let internal = expand(syn::parse_quote!(
            #[wire(internal_field_layouts)]
            enum Internal {
                Unit,
                Tuple(u32),
                Record { value: bool },
            }
        ))
        .unwrap();
        let ordinary: syn::ItemImpl = syn::parse2(ordinary).unwrap();
        let internal: syn::ItemImpl = syn::parse2(internal).unwrap();
        let schema = |item: &syn::ImplItem| matches!(item, syn::ImplItem::Fn(f) if f.sig.ident == "__field_layouts");
        assert!(!ordinary.items.iter().any(schema));
        let method = internal.items.iter().find(|item| schema(item)).unwrap();
        let syn::ImplItem::Fn(method) = method else {
            unreachable!()
        };
        assert!(method.attrs.iter().any(|attr| attr.path().is_ident("cfg")));
    }

    #[test]
    fn a_field_added_later_says_what_its_absence_means() {
        for source in [
            "struct Bare { #[wire(since = 1)] a: u32 }",
            "struct Unnumbered { #[wire(absent = 0)] a: u32 }",
            "enum Field { A { #[wire(since = 1)] a: u32 } }",
            "struct Twice { #[wire(since = 1, since = 2, absent = 0)] a: u32 }",
        ] {
            assert!(expand(syn::parse_str(source).unwrap()).is_err(), "{source}");
        }
        for source in [
            "struct Grown { a: u32, #[wire(since = 1, absent = 7)] b: u32 }",
            "enum Grown { #[wire(since = 1)] A, B, #[wire(since = 2, absent = Self::B)] C(u8) }",
        ] {
            let expanded = expand(syn::parse_str(source).unwrap()).unwrap();
            syn::parse2::<syn::ItemImpl>(expanded).unwrap();
        }
    }

    #[test]
    fn borrowed_fields_are_rejected_even_inside_containers() {
        for source in [
            "struct Borrow<'a> { value: &'a str }",
            "struct Borrow<'a> { value: Vec<&'a u8> }",
            "struct Borrow { value: &'static [u8] }",
            "struct Borrow { value: &'static mut str }",
            "struct Borrow<'a> { value: Option<Other<'a>> }",
        ] {
            let err = expand(syn::parse_str(source).unwrap()).unwrap_err();
            assert!(err.to_string().contains("Wire is for owned values"));
        }
    }

    #[test]
    fn union_and_unknown_options_are_rejected() {
        for source in [
            "union Union { a: u32, b: u8 }",
            "#[wire(unknown)] struct Unknown;",
            "#[wire(via = String, via = u8)] struct Duplicate;",
            "#[wire(via = String, internal_field_layouts)] struct NonStructural;",
            "#[wire(via = String, name = \"Published\")] struct NonStructural;",
            "#[wire(internal_field_layouts, internal_field_layouts)] struct DuplicateSchema;",
        ] {
            assert!(expand(syn::parse_str(source).unwrap()).is_err());
        }
    }
}
