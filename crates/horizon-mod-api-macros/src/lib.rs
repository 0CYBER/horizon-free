//! Derive hook subscriptions from a trait implementation.
mod extension;
mod payload;
mod wire;

/// Derive a typed payload's value codec from its fields.
///
/// `#[payload(crate = ::mod_vocab)]` selects the contract crate for
/// lower-layer crates. The default is `::mod_api`.
/// For mutually recursive types, `#[payload(bound = "T: ::mod_api::PayloadCodec")]`
/// replaces inferred predicates; use `#[payload(bound = "")]` when none are needed.
#[proc_macro_derive(PayloadCodec, attributes(payload))]
pub fn derive_payload_codec(input: TokenStream) -> TokenStream {
    payload::expand(syn::parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derive the shared native/wasm owned-value encoding.
///
/// `#[wire(crate = ::mod_vocab::wire)]` selects the contract module for
/// lower-layer crates. The default is `::mod_api::wire`.
///
/// `#[wire(name = "Published")]` keeps the layout a type had under an earlier Rust name.
#[proc_macro_derive(Wire, attributes(wire))]
pub fn derive_wire(input: TokenStream) -> TokenStream {
    wire::expand(syn::parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Mark a mod's own capability handler trait so its capability is answered across native and
/// wasm mods: see `mod_api::extension`.
///
/// `#[extension(crate = ::mod_vocab)]` selects the contract crate for lower-layer crates. The
/// default is `::mod_api`.
#[proc_macro_attribute]
pub fn extension(attribute: TokenStream, input: TokenStream) -> TokenStream {
    let item = syn::parse_macro_input!(input as syn::ItemTrait);
    extension::expand(attribute.into(), item)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{
    ImplItem, ImplItemFn, ItemImpl, Meta, Token, parse::Parser, parse_macro_input,
    punctuated::Punctuated,
};

/// Keep only attributes that can gate a method, including nested `cfg_attr`s.
fn cfg_meta(meta: &Meta) -> Option<Meta> {
    if meta.path().is_ident("cfg") {
        return Some(meta.clone());
    }
    let Meta::List(list) = meta else { return None };
    if !list.path.is_ident("cfg_attr") {
        return None;
    }
    let args = Punctuated::<Meta, Token![,]>::parse_terminated
        .parse2(list.tokens.clone())
        .ok()?;
    let mut args = args.iter();
    let condition = args.next()?;
    let gated: Vec<_> = args.filter_map(cfg_meta).collect();
    if gated.is_empty() {
        None
    } else {
        Some(syn::parse_quote!(cfg_attr(#condition, #(#gated),*)))
    }
}

fn cfg_attributes(attributes: &[syn::Attribute]) -> Vec<syn::Attribute> {
    attributes
        .iter()
        .filter_map(|attr| cfg_meta(&attr.meta))
        .map(|meta| syn::parse_quote!(#[#meta]))
        .collect()
}

/// Packet type ids a packet body listener selects.
struct PacketSelection {
    paths: Vec<syn::LitStr>,
    /// The option's span, for the error when it is put on another hook.
    span: proc_macro2::Span,
}

impl PacketSelection {
    /// The host reads this member's selection once at load. A leading version
    /// byte distinguishes an empty list from an omitted option, and each UTF-8
    /// packet type id ends with a NUL. See horizon-mod-wasm's client_packets.
    fn wasm_section(&self) -> proc_macro2::TokenStream {
        let mut bytes = vec![1u8];
        for path in &self.paths {
            let value = path.value();
            if value.contains('\0') {
                return syn::Error::new_spanned(path, "a packet type id cannot contain NUL")
                    .into_compile_error();
            }
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        let len = bytes.len();
        let ids = syn::LitByteStr::new(&bytes, self.span);
        quote! {
            #[used]
            #[unsafe(link_section = "horizon.client_packet_body")]
            static __HORIZON_CLIENT_PACKET_BODY: [u8; #len] = *#ids;
        }
    }
}

impl syn::parse::Parse for PacketSelection {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let paths = if input.peek(syn::LitStr) {
            vec![input.parse()?]
        } else if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            syn::punctuated::Punctuated::<syn::LitStr, syn::Token![,]>::parse_terminated(&content)?
                .into_iter()
                .collect()
        } else {
            return Err(input.error("expected a packet type id or a list of them"));
        };
        Ok(Self {
            paths,
            span: proc_macro2::Span::call_site(),
        })
    }
}

/// A method's `#[listener(priority = …, receive_cancelled, packets = …)]`, removed from the method.
struct ListenerOptions {
    priority: syn::Expr,
    /// The attribute's span, for the error when the hook has no cancel to receive.
    receive_cancelled: Option<proc_macro2::Span>,
    packets: Option<PacketSelection>,
}

/// Takes `method`'s `#[listener]`, if it has one.
fn take_listener(method: &mut ImplItemFn) -> syn::Result<Option<ListenerOptions>> {
    let Some(index) = method
        .attrs
        .iter()
        .position(|attr| attr.path().is_ident("listener"))
    else {
        return Ok(None);
    };
    let attr = method.attrs.remove(index);
    if let Some(again) = method
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("listener"))
    {
        return Err(syn::Error::new_spanned(
            again,
            "a hook method takes one #[listener]",
        ));
    }
    let mut options = ListenerOptions {
        priority: syn::parse_quote!(0),
        receive_cancelled: None,
        packets: None,
    };
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("priority") {
            options.priority = meta.value()?.parse()?;
            Ok(())
        } else if meta.path.is_ident("receive_cancelled") {
            options.receive_cancelled = Some(meta.path.get_ident().unwrap().span());
            Ok(())
        } else if meta.path.is_ident("packets") {
            let span = meta
                .path
                .get_ident()
                .map(|ident| ident.span())
                .unwrap_or_else(proc_macro2::Span::call_site);
            let mut selection: PacketSelection = meta.value()?.parse()?;
            selection.span = span;
            options.packets = Some(selection);
            Ok(())
        } else {
            Err(meta.error("expected `priority = <i32>`, `receive_cancelled` or `packets = [...]`"))
        }
    })?;
    Ok(Some(options))
}

/// A `screen` or `menu_screen` hook that answers `Option<ScreenWithSlots>`, the form an earlier SDK's `Screen` had
/// (the launcher writes that name into the mods made with it), answers today's `Screen` instead:
/// the body stays as it is, and what it gives is converted.
fn answer_screen_of_today(method: &mut ImplItemFn) {
    let syn::ReturnType::Type(_, answer) = &method.sig.output else {
        return;
    };
    let syn::Type::Path(option) = &**answer else {
        return;
    };
    let Some(syn::PathSegment {
        ident,
        arguments: syn::PathArguments::AngleBracketed(inner),
    }) = option.path.segments.last()
    else {
        return;
    };
    let old_form = |argument: &syn::GenericArgument| {
        matches!(argument, syn::GenericArgument::Type(syn::Type::Path(path))
            if path.path.segments.last().is_some_and(|last| last.ident == "ScreenWithSlots"))
    };
    if (method.sig.ident != "screen" && method.sig.ident != "menu_screen")
        || ident != "Option"
        || !inner.args.iter().all(old_form)
    {
        return;
    }
    let answer = answer.clone();
    let body = &method.block;
    method.block = syn::parse_quote!({
        let answer: #answer = (|| #body)();
        answer.map(::core::convert::Into::into)
    });
    method.sig.output = syn::parse_quote!(-> ::core::option::Option<mod_api::Screen>);
}

fn uninspectable(item: &ImplItem) -> bool {
    matches!(item, ImplItem::Macro(_) | ImplItem::Verbatim(_))
}

fn expand(mut implementation: ItemImpl, export: bool) -> proc_macro2::TokenStream {
    let Some((_, trait_path, _)) = &implementation.trait_ else {
        return syn::Error::new_spanned(
            &implementation,
            "expected an impl of Hooks or a Part trait",
        )
        .into_compile_error();
    };
    let name = &trait_path.segments.last().unwrap().ident;
    let part = match name.to_string().as_str() {
        "Hooks" => None,
        "BlockPart" => Some("block_subscribed"),
        "BlockEntityPart" => Some("block_entity_subscribed"),
        "ItemPart" => Some("item_subscribed"),
        "MenuPart" => Some("menu_subscribed"),
        "FluidPart" => Some("fluid_subscribed"),
        "EntityPart" => Some("entity_subscribed"),
        _ => {
            return syn::Error::new_spanned(name, "expected a hook or part trait")
                .into_compile_error();
        }
    };
    // A hook such an item makes would be in no list, so it would never be called. One that is
    // compiled out makes none: the error is under the item's own `cfg`s.
    let refused: Vec<_> = implementation
        .items
        .iter()
        .filter(|item| uninspectable(item))
        .map(|item| {
            let ty = &implementation.self_ty;
            let attribute = part.map_or("horizon_mod", |_| "horizon_part");
            let cfgs = match item {
                ImplItem::Macro(item) => cfg_attributes(&item.attrs),
                _ => Vec::new(),
            };
            let error = syn::Error::new_spanned(
                item,
                format!("uninspectable items in impl {trait_path} for {ty} are not supported by {attribute}; write hook methods explicitly", trait_path = quote!(#trait_path), ty = quote!(#ty)),
            )
            .into_compile_error();
            quote!(#(#cfgs)* #error)
        })
        .collect();
    if !refused.is_empty() {
        implementation.items.retain(|item| !uninspectable(item));
        let rest = expand(implementation, export);
        return quote!(#(#refused)* #rest);
    }
    for item in &mut implementation.items {
        if let ImplItem::Fn(method) = item {
            answer_screen_of_today(method);
        }
    }
    let mut methods = Vec::new();
    let mut cfgs = Vec::new();
    let mut listeners = Vec::new();
    // A block part's plain declarations are not hooks, so their names subscribe nothing.
    const BLOCK_PART_PLAIN: [&str; 1] = ["explosion_resistance_is_pure"];
    for item in &mut implementation.items {
        if let ImplItem::Fn(method) = item {
            if name == "BlockPart"
                && BLOCK_PART_PLAIN.contains(&method.sig.ident.to_string().as_str())
            {
                continue;
            }
            match take_listener(method) {
                Ok(Some(_)) if part.is_some() => {
                    return syn::Error::new_spanned(
                        &method.sig.ident,
                        "#[listener] orders a trait mod's hooks; a part's are called for its own thing",
                    )
                    .into_compile_error();
                }
                Ok(Some(options)) => {
                    if let Some(selection) = &options.packets
                        && method.sig.ident != "serverbound_packet_body"
                        && method.sig.ident != "client_packet_body"
                    {
                        return syn::Error::new(
                            selection.span,
                            "`packets` selects packet types for `client_packet_body` or `serverbound_packet_body` listeners only",
                        )
                        .into_compile_error();
                    }
                    listeners.push((
                        method.sig.ident.clone(),
                        cfg_attributes(&method.attrs),
                        options,
                    ))
                }
                Ok(None) => {}
                Err(error) => return error.into_compile_error(),
            }
            methods.push(method.sig.ident.clone());
            cfgs.push(cfg_attributes(&method.attrs));
        }
    }
    let id = format_ident!("HookId");
    let ids = format_ident!("hook_ids");
    let subscribed_name = format_ident!("{}", part.unwrap_or("subscribed"));
    // Entity parts (arismoko/horizon#1077) carry plain methods beside their scoped hooks
    // (arismoko/horizon#792): the goal, behavior and spawn-size registrars are not hooks, so
    // their names subscribe nothing.
    if name == "EntityPart" {
        const ENTITY_PART_PLAIN: [&str; 5] = [
            "register_goals",
            "register_behaviors",
            "spawn_cluster_size",
            "is_shearable",
            "on_sheared",
        ];
        let plain: Vec<bool> = methods
            .iter()
            .map(|method| ENTITY_PART_PLAIN.contains(&method.to_string().as_str()))
            .collect();
        let hooked: Vec<_> = methods
            .iter()
            .zip(&plain)
            .filter(|(_, plain)| !*plain)
            .map(|(method, _)| method)
            .collect();
        let hooked_cfgs: Vec<_> = cfgs
            .iter()
            .zip(&plain)
            .filter(|(_, plain)| !*plain)
            .map(|(cfgs, _)| cfgs)
            .collect();
        implementation.items.push(syn::parse_quote! {
            fn #subscribed_name(&self) -> &'static [Option<mod_api::#id>] {
                &[#(#(#hooked_cfgs)* mod_api::#ids::#hooked),*]
            }
        });
        // A part impl carries no `#[listener]` (refused above) and no guest
        // export (Hooks only), so the shared tail has nothing left to add.
        return quote!(#implementation);
    }
    let subscribed = {
        syn::parse_quote! {
            fn #subscribed_name(&self) -> &'static [Option<mod_api::#id>] {
                &[#(#(#cfgs)* mod_api::#ids::#methods),*]
            }
        }
    };
    implementation.items.push(subscribed);
    if !listeners.is_empty() {
        let entries = listeners.iter().map(|(method, cfgs, options)| {
            let priority = &options.priority;
            let receive_cancelled = options.receive_cancelled.is_some();
            quote! { #(#cfgs)* mod_api::Listener { hook: mod_api::#ids::#method, priority: #priority, receive_cancelled: #receive_cancelled } }
        });
        // Only a hook a mod may cancel has a constant here, so the option fails to compile on
        // any other.
        let checks = listeners.iter().filter_map(|(method, cfgs, options)| {
            let at_option = syn::Ident::new(&method.to_string(), options.receive_cancelled?);
            Some(quote! { #(#cfgs)* const _: () = mod_api::cancel_hooks::#at_option; })
        });
        implementation.items.push(syn::parse_quote! {
            fn listeners(&self) -> &'static [mod_api::Listener] {
                #(#checks)*
                &[#(#entries),*]
            }
        });
    }
    let packet_errors: Vec<_> = listeners
        .iter()
        .filter(|(method, _, _)| method == "serverbound_packet_body")
        .filter_map(|(_, cfgs, options)| {
            options.packets.as_ref().map(|_| {
                quote! {
                    #(#cfgs)*
                    #[cfg(target_arch = "wasm32")]
                    compile_error!("`#[listener(packets = ...)]` on `serverbound_packet_body` requires a native mod");
                }
            })
        })
        .collect();
    let mut packet_sections = Vec::new();
    for (method, cfgs, options) in &listeners {
        if let Some(selection) = &options.packets {
            let paths = &selection.paths;
            if method == "client_packet_body" {
                if export {
                    let section = selection.wasm_section();
                    packet_sections.push(quote! {
                        #(#cfgs)*
                        #[cfg(target_arch = "wasm32")]
                        #section
                    });
                }
                implementation.items.push(syn::parse_quote! {
                    #(#cfgs)*
                    #[doc(hidden)]
                    fn client_packet_body_packets(&self) -> Option<&[::std::string::String]> {
                        static IDS: ::std::sync::LazyLock<::std::vec::Vec<::std::string::String>> =
                            ::std::sync::LazyLock::new(|| ::std::vec![#(::std::string::String::from(#paths)),*]);
                        Some(&IDS)
                    }
                });
                continue;
            }
            implementation.items.push(syn::parse_quote! {
                #(#cfgs)*
                #[doc(hidden)]
                fn serverbound_packet_body_packets(&self) -> Option<&'static [&'static str]> {
                    Some(&[#(#paths),*])
                }
            });
        }
    }
    let export = if export && part.is_none() {
        let ty = &implementation.self_ty;
        quote! {
            pub fn hooks() -> Box<dyn mod_api::Hooks> { Box::new(<#ty as Default>::default()) }
            /// The mod's hooks for the guest runtime in `mod_api::wire::guest`, when built to wasm.
            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            fn __horizon_mod_hooks() -> Box<dyn mod_api::Hooks> {
                hooks()
            }
        }
    } else {
        quote!()
    };
    quote!(#(#packet_errors)* #(#packet_sections)* #implementation #export)
}

/// Generate host area defaults from each method's access declaration.
/// The same declarations drive game forwarders in the build-time API generator.
/// `#[deprecated]` goes to the handle method mods call, not to the backend's behind it.
/// `#[default_on_unavailable]` opts into a default value in place of a panic.
#[proc_macro_attribute]
pub fn host_area(_attribute: TokenStream, input: TokenStream) -> TokenStream {
    let mut area = parse_macro_input!(input as syn::ItemTrait);
    let name = area.ident.to_string();
    let union = [
        "ClientBackendMut",
        "BackendMut",
        "ClientBackend",
        "ServerHost",
        "ClientHost",
        "Backend",
        "Host",
    ]
    .into_iter()
    .find(|suffix| name.ends_with(suffix))
    .unwrap_or("Host");
    let union = if union == "ClientBackend" {
        "Backend"
    } else {
        union
    };
    for member in &mut area.items {
        let syn::TraitItem::Fn(method) = member else {
            continue;
        };
        let Some(index) = method
            .attrs
            .iter()
            .position(|attr| attr.path().is_ident("access"))
        else {
            return syn::Error::new_spanned(&method.sig, "host method needs #[access(Level)]")
                .to_compile_error()
                .into();
        };
        let attr = method.attrs.remove(index);
        let level = match attr.parse_args::<syn::Ident>() {
            Ok(level) => level,
            Err(error) => return error.to_compile_error().into(),
        };
        let default_on_unavailable = method
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("default_on_unavailable"));
        let published = match method
            .attrs
            .iter()
            .find(|attr| attr.path().is_ident("published"))
        {
            Some(attr) => match attr.parse_args::<syn::Ident>() {
                Ok(func) => Some(func),
                Err(error) => return error.to_compile_error().into(),
            },
            None => None,
        };
        method.attrs.retain(|attr| {
            !attr.path().is_ident("static_call")
                && !attr.path().is_ident("service")
                && !attr.path().is_ident("game_method")
                && !attr.path().is_ident("raw_text")
                && !attr.path().is_ident("display_counts")
                && !attr.path().is_ident("forward_api_inputs")
                && !attr.path().is_ident("forward_api_output")
                && !attr.path().is_ident("default_on_unavailable")
                && !attr.path().is_ident("published")
                && !attr.path().is_ident("deprecated")
        });
        if method.default.is_some() {
            continue;
        }
        // Generated defaults never read the caller's arguments.
        method
            .attrs
            .push(syn::parse_quote!(#[allow(unused_variables)]));
        let operation = method.sig.ident.to_string();
        let label = format!("{union}::{operation}");
        method.default = Some(if let Some(func) = published {
            syn::parse_quote!({
                crate::world::phase::check_access(#operation, crate::world::phase::LoadAccess::#level);
                crate::__private::#func()
            })
        } else if default_on_unavailable {
            syn::parse_quote!({ Default::default() })
        } else {
            syn::parse_quote!({
                crate::world::phase::unprovided(#label, #operation, crate::world::phase::LoadAccess::#level)
            })
        });
        method.semi_token = None;
    }
    quote!(#area).into()
}

/// Mark a trait mod and derive its hook subscriptions.
///
/// A hook method may carry `#[listener(priority = <i32>, receive_cancelled, packets = [...])]`,
/// all optional: mods run by descending priority (0 when omitted), then in dependency order, and
/// a mod that receives cancelled events is still called after an earlier mod cancels, with
/// `event.cancelled` to read and clear. `receive_cancelled` compiles only on a hook a mod may
/// cancel. For `client_packet_body` or a native mod's `serverbound_packet_body`, `packets`
/// selects the packet type ids the listener hears. Bare names such as `ping` use the
/// `minecraft` namespace. Omitting `packets` selects every packet. Unknown ids select nothing.
#[proc_macro_attribute]
pub fn horizon_mod(_attribute: TokenStream, input: TokenStream) -> TokenStream {
    expand(parse_macro_input!(input as ItemImpl), true).into()
}

/// Mark a part implementation and derive the scoped hooks it overrides.
///
/// Hook methods must be written explicitly, not generated inside the impl:
///
/// ```compile_fail
/// use horizon_mod_api_macros::horizon_part;
/// trait BlockPart { fn tick(&self) {} }
/// struct Block;
/// macro_rules! hook { () => { fn tick(&self) {} }; }
/// #[horizon_part]
/// impl BlockPart for Block { hook!(); }
/// ```
#[proc_macro_attribute]
pub fn horizon_part(_attribute: TokenStream, input: TokenStream) -> TokenStream {
    expand(parse_macro_input!(input as ItemImpl), false).into()
}

/// `#[horizon_loop(name = "…", side = "server" | "client")]` on a published loop's entry function
/// (`[[native.loop]]`): a marker the staging pass lists in the prebuilt game's `loops.json`,
/// generating no code. The entry's body is one call of its generic loop function with the empty
/// slot, `self.<loop>(&mut ())`; a mod build installs a copy of the entry that calls it with the
/// mods' slots instead.
#[proc_macro_attribute]
pub fn horizon_loop(attribute: TokenStream, input: TokenStream) -> TokenStream {
    let parser =
        syn::punctuated::Punctuated::<syn::MetaNameValue, syn::Token![,]>::parse_terminated;
    let pairs = parse_macro_input!(attribute with parser);
    let value = |key: &str| {
        pairs.iter().find_map(|pair| match &pair.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(text),
                ..
            }) if pair.path.is_ident(key) => Some(text.value()),
            _ => None,
        })
    };
    let named = value("name").is_some_and(|name| !name.is_empty());
    let sided = value("side").is_some_and(|side| side == "server" || side == "client");
    if !named || !sided || pairs.len() != 2 {
        return syn::Error::new_spanned(
            proc_macro2::TokenStream::from(input),
            "write #[horizon_loop(name = \"…\", side = \"server\" | \"client\")]",
        )
        .to_compile_error()
        .into();
    }
    input
}

/// Derive subscriptions for internal test fixtures that construct their own mods.
#[doc(hidden)]
#[proc_macro_attribute]
pub fn __subscriptions(_attribute: TokenStream, input: TokenStream) -> TokenStream {
    expand(parse_macro_input!(input as ItemImpl), false).into()
}

/// `if_installed!(host, other_mod, { other_mod::call(); })`: runs the block only where the optional
/// dependency `other_mod` is installed. A native mod is built with the Cargo feature `other_mod`
/// only when it is; a wasm mod is built with it and asks the game at the call, since an absent
/// library's functions trap. One guard for both builds.
#[proc_macro]
pub fn if_installed(input: TokenStream) -> TokenStream {
    let IfInstalled { host, id, block } = parse_macro_input!(input as IfInstalled);
    let name = id.to_string();
    quote! {
        {
            // A `let` takes the attribute where an expression statement can't.
            #[cfg(feature = #name)]
            let () = if ::mod_api::prelude::LevelsHost::is_loaded(&*#host, #name) #block;
            #[cfg(not(feature = #name))]
            let _ = &#host;
        }
    }
    .into()
}

struct IfInstalled {
    host: syn::Expr,
    id: syn::Ident,
    block: syn::Block,
}

impl syn::parse::Parse for IfInstalled {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let host = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let id = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        Ok(Self {
            host,
            id,
            block: input.parse()?,
        })
    }
}

/// Marks a function below the game crate as accepting native function replacements.
/// Game functions need no marker. This has no effect on a plain build: the stager
/// rewrites the function only in its staged copy. Use on free functions or impl methods,
/// without arguments.
#[proc_macro_attribute]
pub fn replaceable(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(
            proc_macro2::Span::call_site(),
            "replaceable takes no arguments",
        )
        .to_compile_error()
        .into();
    }
    if syn::parse::<syn::ItemFn>(item.clone()).is_err()
        && syn::parse::<syn::ImplItemFn>(item.clone()).is_err()
    {
        return syn::Error::new(
            proc_macro2::Span::call_site(),
            "replaceable requires a free function or impl method",
        )
        .to_compile_error()
        .into();
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(source: &str) -> syn::File {
        let implementation: ItemImpl = syn::parse_str(source).unwrap();
        syn::parse2(expand(implementation, false)).unwrap()
    }

    fn packet_methods(file: &syn::File) -> Vec<String> {
        file.items
            .iter()
            .flat_map(|item| match item {
                syn::Item::Impl(item) => item
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        ImplItem::Fn(method)
                            if method.sig.ident == "serverbound_packet_body_packets" =>
                        {
                            Some(quote!(#method).to_string().replace(' ', ""))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn verbatim_items_are_uninspectable() {
        let item = ImplItem::Verbatim(quote!(future syntax));
        assert!(uninspectable(&item));
    }

    #[test]
    fn a_hook_made_by_a_macro_is_refused() {
        for (source, attribute) in [
            ("impl mod_api::Hooks for M { hook!(); }", "horizon_mod"),
            (
                "impl mod_api::Hooks for M { fn tick(&self) {} hook! {} }",
                "horizon_mod",
            ),
            ("impl mod_api::BlockPart for M { hook!(); }", "horizon_part"),
        ] {
            let implementation: ItemImpl = syn::parse_str(source).unwrap();
            let expanded = expand(implementation, false).to_string();
            assert!(expanded.contains("compile_error"), "{source}");
            assert!(
                expanded.contains(&format!("supported by {attribute};")),
                "{expanded}"
            );
        }
    }

    #[test]
    fn a_macro_that_is_compiled_out_is_refused_only_where_it_is_not() {
        let source =
            r#"impl mod_api::Hooks for M { #[cfg(feature = "x")] hook!(); fn tick(&self) {} }"#;
        let expanded = expand(syn::parse_str(source).unwrap(), false).to_string();
        let gated = quote!(#[cfg(feature = "x")] ::core::compile_error!).to_string();
        assert!(expanded.starts_with(&gated), "{expanded}");
        assert!(expanded.contains("fn subscribed"), "{expanded}");
        assert!(!expanded.contains("hook !"), "{expanded}");
    }

    #[test]
    fn listener_packets_accepts_other_options_and_a_trailing_comma() {
        for attribute in [
            r#"#[listener(packets = ["minecraft:sign_update"], priority = 10)]"#,
            r#"#[listener(packets = "minecraft:sign_update",)]"#,
            r#"#[listener(priority = 10, packets = ["minecraft:sign_update"])]"#,
        ] {
            let file = expanded(&format!(
                "impl mod_api::Hooks for M {{ {attribute} fn serverbound_packet_body(&self) {{}} }}"
            ));
            let methods = packet_methods(&file);
            assert_eq!(methods.len(), 1, "{attribute}");
            assert!(
                methods[0].contains(r#"Some(&["minecraft:sign_update"])"#),
                "{attribute}: {}",
                methods[0]
            );
        }
    }

    #[test]
    fn packet_selection_accessor_keeps_listener_cfg_guards() {
        let file = expanded(
            r#"
            impl mod_api::Hooks for M {
                #[cfg(unix)]
                #[listener(packets = ["a"])]
                fn serverbound_packet_body(&self) {}
                #[cfg(windows)]
                #[listener(packets = ["b"])]
                fn serverbound_packet_body(&self) {}
                #[cfg(target_os = "macos")]
                fn serverbound_packet_body(&self) {}
            }
            "#,
        );
        let methods = packet_methods(&file);
        assert_eq!(methods.len(), 2);
        assert!(methods[0].contains("#[cfg(unix)]"), "{}", methods[0]);
        assert!(methods[0].contains(r#"Some(&["a"])"#), "{}", methods[0]);
        assert!(methods[1].contains("#[cfg(windows)]"), "{}", methods[1]);
        assert!(methods[1].contains(r#"Some(&["b"])"#), "{}", methods[1]);
    }

    #[test]
    fn wasm_packet_errors_keep_listener_cfg_guards() {
        let file = expanded(
            r#"
            impl mod_api::Hooks for M {
                #[cfg(not(target_arch = "wasm32"))]
                #[listener(packets = ["a"])]
                fn serverbound_packet_body(&self) {}
                #[listener(packets = ["b"])]
                fn serverbound_packet_body(&self) {}
            }
            "#,
        );
        let errors: Vec<String> = file
            .items
            .iter()
            .filter_map(|item| match item {
                syn::Item::Macro(item) if item.mac.path.is_ident("compile_error") => {
                    Some(quote!(#item).to_string().replace(' ', ""))
                }
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 2);
        assert!(
            errors[0].contains(r#"#[cfg(not(target_arch="wasm32"))]"#),
            "{}",
            errors[0]
        );
        assert!(
            errors[0].contains(r#"#[cfg(target_arch="wasm32")]"#),
            "{}",
            errors[0]
        );
        assert!(
            errors[1].contains(r#"#[cfg(target_arch="wasm32")]"#),
            "{}",
            errors[1]
        );
        assert!(!errors[1].contains("not("), "{}", errors[1]);
    }
}
