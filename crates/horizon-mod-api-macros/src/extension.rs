//! `#[mod_api::extension]`: a mod's own capability handler trait, answered across native and wasm
//! mods (horizon-rust/horizon#27537). It writes the trait's `mod_api::Extension` form: its
//! identity, a proxy implementing it by encoded calls, and a server making those calls on a real
//! handler.
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{FnArg, ItemTrait, ReturnType, TraitItem, Type, parse_quote, spanned::Spanned};

/// How one argument crosses: the type it is decoded as, and how it is encoded and handed back.
enum Arg {
    /// A value, moved.
    Owned(Type),
    /// `&T`, `&str` or `&[T]`: decoded as `T`, `String` or `Vec<T>`.
    Borrowed { owned: Type, slice: Option<Type> },
    /// `Option<&T>` (`Option<&str>`, `Option<&[T]>`): decoded as `Option<T>`.
    OptionBorrowed {
        owned: Type,
        slice: Option<Type>,
        deref: bool,
    },
}

fn error(span: &impl Spanned, message: &str) -> syn::Error {
    syn::Error::new(span.span(), format!("#[mod_api::extension]: {message}"))
}

/// A borrowed type's owned form: `str` as `String`, `[T]` as `Vec<T>`, else itself.
fn owned_of(ty: &Type) -> (Type, Option<Type>) {
    match ty {
        Type::Path(path) if path.path.is_ident("str") => {
            (parse_quote!(::std::string::String), None)
        }
        Type::Slice(slice) => {
            let elem = &*slice.elem;
            (parse_quote!(::std::vec::Vec<#elem>), Some(elem.clone()))
        }
        ty => (ty.clone(), None),
    }
}

fn classify(ty: &Type) -> syn::Result<Arg> {
    match ty {
        Type::Reference(reference) if reference.mutability.is_some() => Err(error(
            ty,
            "a `&mut` argument can't cross between native and wasm mods: answer a value instead",
        )),
        Type::Reference(reference) => {
            let (owned, slice) = owned_of(&reference.elem);
            Ok(Arg::Borrowed { owned, slice })
        }
        Type::Path(path)
            if path.qself.is_none()
                && path.path.segments.len() == 1
                && path.path.segments[0].ident == "Option" =>
        {
            let syn::PathArguments::AngleBracketed(args) = &path.path.segments[0].arguments else {
                return Ok(Arg::Owned(ty.clone()));
            };
            match args.args.first() {
                Some(syn::GenericArgument::Type(Type::Reference(reference))) => {
                    if reference.mutability.is_some() {
                        return Err(error(ty, "a `&mut` argument can't cross"));
                    }
                    let (owned, slice) = owned_of(&reference.elem);
                    let is_str =
                        matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("str"));
                    let deref = slice.is_some() || is_str;
                    Ok(Arg::OptionBorrowed {
                        owned,
                        slice,
                        deref,
                    })
                }
                _ => Ok(Arg::Owned(ty.clone())),
            }
        }
        Type::ImplTrait(_) | Type::TraitObject(_) => Err(error(
            ty,
            "a trait object argument can't cross: every argument must be a Wire value",
        )),
        ty => Ok(Arg::Owned(ty.clone())),
    }
}

/// Whether `ty` is `&mut dyn ServerHost` (any path ending in `ServerHost`).
fn is_server_host(ty: &Type) -> bool {
    let Type::Reference(reference) = ty else {
        return false;
    };
    if reference.mutability.is_none() {
        return false;
    }
    let Type::TraitObject(object) = &*reference.elem else {
        return false;
    };
    object.bounds.iter().any(|bound| match bound {
        syn::TypeParamBound::Trait(bound) => bound
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "ServerHost"),
        _ => false,
    })
}

/// Whether the trait lists `name` among its supertraits.
fn has_supertrait(item: &ItemTrait, name: &str) -> bool {
    item.supertraits.iter().any(|bound| match bound {
        syn::TypeParamBound::Trait(bound) => bound
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == name),
        _ => false,
    })
}

pub(crate) fn expand(attribute: TokenStream, item: ItemTrait) -> syn::Result<TokenStream> {
    let krate: syn::Path = if attribute.is_empty() {
        parse_quote!(::mod_api)
    } else {
        let parser = |input: syn::parse::ParseStream<'_>| {
            input.parse::<syn::Token![crate]>()?;
            input.parse::<syn::Token![=]>()?;
            input.parse::<syn::Path>()
        };
        syn::parse::Parser::parse2(parser, attribute)
            .map_err(|e| error(&e.span(), "the only option is `crate = path`"))?
    };
    let name = &item.ident;
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(error(
            &item.generics,
            "a generic trait can't cross: each instance would be its own capability",
        ));
    }
    if !has_supertrait(&item, "Send") || !has_supertrait(&item, "Sync") {
        return Err(error(
            &item.ident,
            "the trait must be `Send + Sync`, as every capability handler is",
        ));
    }
    let name_text = name.to_string();
    let mut proxies = Vec::new();
    let mut serves = Vec::new();
    let mut identity = Vec::new();
    let mut index = 0u32;
    for member in &item.items {
        let method = match member {
            TraitItem::Fn(method) => method,
            TraitItem::Macro(_) | TraitItem::Verbatim(_) => continue,
            other => {
                return Err(error(
                    other,
                    "only methods cross: an associated type or constant can't",
                ));
            }
        };
        let sig = &method.sig;
        let method_name = &sig.ident;
        let method_text = method_name.to_string();
        let call_name = format!("{name}::{method_text}");
        if !sig.generics.params.is_empty() || sig.asyncness.is_some() || sig.unsafety.is_some() {
            return Err(error(
                sig,
                &format!("`{method_text}` can't cross: it must not be generic, async or unsafe"),
            ));
        }
        let mut inputs = sig.inputs.iter();
        match inputs.next() {
            Some(FnArg::Receiver(receiver))
                if receiver.reference.is_some() && receiver.mutability.is_none() => {}
            _ => {
                return Err(error(sig, &format!("`{method_text}` must take `&self`")));
            }
        }
        let host = match inputs.next() {
            Some(FnArg::Typed(host)) if is_server_host(&host.ty) => host,
            _ => {
                return Err(error(
                    sig,
                    &format!(
                        "`{method_text}`'s first argument must be `host: &mut dyn ServerHost`, \
                         the host the call runs with on either side"
                    ),
                ));
            }
        };
        let host_ty = &host.ty;
        let mut params = Vec::new();
        let mut encode = Vec::new();
        let mut decode = Vec::new();
        let mut pass = Vec::new();
        let mut layouts = Vec::new();
        for (position, input) in inputs.enumerate() {
            let FnArg::Typed(input) = input else {
                unreachable!("a receiver comes first");
            };
            let arg = format_ident!("__arg{position}");
            let ty = &input.ty;
            params.push(quote!(#arg: #ty));
            let take = quote! {
                match __reader.take() {
                    ::std::result::Result::Ok(__value) => __value,
                    ::std::result::Result::Err(__error) => {
                        return #krate::extension_invalid_arguments(#call_name, __error);
                    }
                }
            };
            match classify(ty)? {
                Arg::Owned(owned) => {
                    encode.push(quote!(__args.put_owned(#arg);));
                    decode.push(quote!(let #arg: #owned = #take;));
                    pass.push(quote!(#arg));
                    layouts.push(owned);
                }
                Arg::Borrowed { owned, slice } => {
                    encode.push(match slice {
                        Some(elem) => {
                            quote!(<#elem as #krate::wire::Wire>::put_list(#arg, &mut __args);)
                        }
                        None => quote!(__args.put(#arg);),
                    });
                    decode.push(quote!(let #arg: #owned = #take;));
                    pass.push(quote!(&#arg));
                    layouts.push(owned);
                }
                Arg::OptionBorrowed {
                    owned,
                    slice,
                    deref,
                } => {
                    let value = match slice {
                        Some(elem) => {
                            quote!(<#elem as #krate::wire::Wire>::put_list(__value, &mut __args))
                        }
                        None => quote!(__args.put(__value)),
                    };
                    encode.push(quote!(match #arg {
                        ::std::option::Option::Some(__value) => {
                            __args.put(&#krate::wire::OPTION_SOME);
                            #value;
                        }
                        ::std::option::Option::None => __args.put(&#krate::wire::OPTION_NONE),
                    }));
                    decode.push(quote!(let #arg: ::std::option::Option<#owned> = #take;));
                    pass.push(if deref {
                        quote!(#arg.as_deref())
                    } else {
                        quote!(#arg.as_ref())
                    });
                    layouts.push(parse_quote!(::std::option::Option<#owned>));
                }
            }
        }
        let answer: Type = match &sig.output {
            ReturnType::Default => parse_quote!(()),
            ReturnType::Type(_, ty) => (**ty).clone(),
        };
        if matches!(answer, Type::Reference(_) | Type::ImplTrait(_)) {
            return Err(error(
                &sig.output,
                &format!("`{method_text}` must answer an owned Wire value"),
            ));
        }
        let output = &sig.output;
        proxies.push(quote! {
            fn #method_name(&self, __host: #host_ty, #(#params),*) #output {
                let mut __args = #krate::wire::Writer::new();
                #(#encode)*
                let __answer = #krate::ExtensionHandler::call(&*self.0, __host, #index, __args.bytes());
                match __answer {
                    ::std::option::Option::None => #krate::extension_unanswered(__host, #call_name),
                    ::std::option::Option::Some(__bytes) => {
                        #krate::wire::Reader::decode::<#answer>(&__bytes)
                            .unwrap_or_else(|__error| #krate::extension_malformed_reply(__host, #call_name, __error))
                    }
                }
            }
        });
        let is_unit = matches!(&answer, Type::Tuple(tuple) if tuple.elems.is_empty());
        let reply = if is_unit {
            quote! {
                __handler.#method_name(__host, #(#pass),*);
                let mut __reply = #krate::wire::Writer::new();
                __reply.put(&());
                ::std::option::Option::Some(__reply.into_bytes())
            }
        } else {
            quote! {
                let __answer: #answer = __handler.#method_name(__host, #(#pass),*);
                let mut __reply = #krate::wire::Writer::new();
                __reply.put_owned(__answer);
                ::std::option::Option::Some(__reply.into_bytes())
            }
        };
        serves.push(quote! {
            #index => {
                let mut __reader = #krate::wire::Reader::new(__args);
                #(#decode)*
                if !__reader.rest().is_empty() {
                    return #krate::extension_invalid_arguments(#call_name, #krate::wire::WireError::Trailing);
                }
                #reply
            }
        });
        identity.push(quote! {
            __id = #krate::wire::layout_mix(__id, #krate::wire::layout_name(#method_text));
            #(__id = #krate::wire::layout_mix(__id, <#layouts as #krate::wire::Wire>::layout(&mut ::std::vec::Vec::new()));)*
            __id = #krate::wire::layout_mix(__id, <#answer as #krate::wire::Wire>::layout(&mut ::std::vec::Vec::new()));
        });
        index += 1;
    }
    let proxy = format_ident!("__{}ExtensionProxy", name);
    Ok(quote! {
        #item
        #[doc(hidden)]
        struct #proxy(::std::boxed::Box<dyn #krate::ExtensionHandler>);
        impl #name for #proxy {
            #(#proxies)*
        }
        impl #krate::Extension for dyn #name {
            const NAME: &'static str = #name_text;
            fn identity() -> u64 {
                static IDENTITY: ::std::sync::OnceLock<u64> = ::std::sync::OnceLock::new();
                *IDENTITY.get_or_init(|| {
                    // Include the reply format so a proxy never binds to an untagged provider.
                    let mut __id = #krate::wire::layout_mix(
                        #krate::wire::layout_name("extension/v1"),
                        #krate::wire::layout_name(#name_text),
                    );
                    #(#identity)*
                    __id
                })
            }
            fn proxy(handler: ::std::boxed::Box<dyn #krate::ExtensionHandler>) -> ::std::boxed::Box<Self> {
                ::std::boxed::Box::new(#proxy(handler))
            }
            fn serve(__handler: &Self, __host: &mut dyn #krate::ServerHost, __method: u32, __args: &[u8]) -> ::std::option::Option<::std::vec::Vec<u8>> {
                match __method {
                    #(#serves)*
                    _ => ::std::option::Option::None,
                }
            }
        }
    })
}
