//! The hand-written `Wire` codecs of the API, whose bytes no declared layout describes: what each
//! writes is its source text, doc comments aside.
//!
//! A codec belongs to its type. A call's hash covers the text of every codec it can reach, so a
//! codec that changes refuses only the mods using one of those calls, and one added for a new
//! type refuses none. The core hash covers what every call shares: the primitives and helpers of
//! `wire`, the macros, the NBT limits, and the codecs the control payloads reach.
//!
//! Which codecs a type reaches is told by the names its definition and its codecs' text hold, the
//! last segment alone. Two types of one name count as one, so a call may cover a codec too many
//! and never one too few.
use super::names::fnv;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use syn::Item;

/// One codec's source: an `impl Wire`, a macro that writes one, or a helper or `serde` shape one
/// delegates to.
struct Part {
    /// The types (or the helper module) it is the codec of; none when any codec may use it.
    names: Vec<String>,
    text: String,
    /// The names it holds.
    idents: BTreeSet<String>,
}

impl Part {
    /// Published SDKs omitted this exact codec and the names in its body from call
    /// hashes (#27638). A change to it must count like any other hand-written codec.
    fn published_slot(&self) -> bool {
        self.names == ["ScreenSlotOrPosition"] && fnv(&self.text) == 0xb9aa_3b9f_95cc_b245
    }

    fn new(names: Vec<String>, item: &Item) -> Self {
        let tokens = strip_docs(quote::ToTokens::to_token_stream(item));
        let mut found = BTreeSet::new();
        idents(tokens.clone(), &mut found);
        let mut text = tokens.to_string();
        // #30752 changed how the reader reserves memory, not which bytes
        // encode a Tag. Only this exact reader has the published layout.
        // Any further edit to it counts in the core and call hashes as usual.
        if names == ["tag_tree"] && fnv(&text) == 0xcd02_f498_aa53_dc4a {
            let budget =
                quote::quote! { let mut list_slots = input.rest().len() / size_of::<u32>(); };
            let reserve = quote::quote! {
                list_slots = list_slots.checked_sub(len).ok_or(WireError::Length)?;
                let mut list = Vec::new();
                list.try_reserve_exact(len).map_err(|_| WireError::Length)?;
                frames.push(Frame::List(len, list));
            };
            let published =
                quote::quote! { frames.push(Frame::List(len, Vec::with_capacity(len))); };
            text = text
                .replace(&format!("{budget} "), "")
                .replace(&reserve.to_string(), &published.to_string());
        }
        Self {
            names,
            text,
            idents: found,
        }
    }
}

/// The hand-written codecs of a source tree.
pub(super) struct Codecs {
    parts: Vec<Part>,
    /// The files read for them.
    pub(super) sources: Vec<std::path::PathBuf>,
    /// The names each type's definition holds, by the type's own.
    types: HashMap<String, BTreeSet<String>>,
}

impl Codecs {
    /// The codecs of the tree at `root`, for the types `index` holds.
    pub(super) fn read(root: &Path, index: &crate::index::Index<'_>) -> Result<Self, String> {
        let items = index.modules.iter().flat_map(|module| &module.items);
        Ok(codecs(root)?.with_types(items))
    }

    fn add_types<'a>(&mut self, items: impl IntoIterator<Item = &'a Item>) {
        for item in items {
            if let Item::Use(import) = item {
                self.renamed(&import.tree);
            } else if let Some(name) = defined(item) {
                let tokens = strip_docs(quote::ToTokens::to_token_stream(item));
                idents(tokens, self.types.entry(name).or_default());
            }
        }
    }

    fn with_types<'a>(mut self, items: impl IntoIterator<Item = &'a Item>) -> Self {
        self.add_types(items);
        // Only the names of a type or a codec lead anywhere.
        let known: BTreeSet<String> = (self.types.keys())
            .chain(self.parts.iter().flat_map(|part| &part.names))
            .cloned()
            .collect();
        for names in self.types.values_mut() {
            names.retain(|name| known.contains(name));
        }
        for part in &mut self.parts {
            part.idents.retain(|name| known.contains(name));
        }
        self
    }

    /// A type imported under another name leads to the type.
    fn renamed(&mut self, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => self.renamed(&path.tree),
            syn::UseTree::Group(group) => group.items.iter().for_each(|tree| self.renamed(tree)),
            syn::UseTree::Rename(rename) if rename.rename != "_" => {
                (self.types.entry(rename.rename.to_string()).or_default())
                    .insert(rename.ident.to_string());
            }
            _ => {}
        }
    }

    /// The hash of what every call shares, and of the codecs the types named in `control` reach:
    /// the control payloads and the prepared hooks' entries.
    pub(super) fn shared(&self, control: &str) -> u64 {
        fnv(&format!(
            "{}{:#x}",
            self.text(self.parts_shared()),
            self.reached(control)
        ))
    }

    fn parts_shared(&self) -> impl Iterator<Item = usize> {
        let named: BTreeSet<&String> = (self.parts.iter().filter(|part| !part.names.is_empty()))
            .flat_map(|part| &part.idents)
            .chain(self.types.values().flatten())
            .collect();
        // A helper module no codec names is used from the shared code, if at all.
        let shared = move |name: &String| {
            name.starts_with(|first: char| first.is_ascii_lowercase()) && !named.contains(name)
        };
        (self.parts.iter().enumerate())
            .filter(move |(_, part)| part.names.iter().all(&shared))
            .map(|(index, _)| index)
    }

    fn text(&self, parts: impl IntoIterator<Item = usize>) -> String {
        (parts.into_iter())
            .map(|index| format!("{}\0", self.parts[index].text))
            .collect()
    }

    #[cfg(test)]
    fn whole(&self) -> u64 {
        fnv(&self.text(0..self.parts.len()))
    }

    /// The hash of the codecs reached from the types named in `text`, 0 for none.
    pub(super) fn reached(&self, text: &str) -> u64 {
        let mut reached = self.parts_reached(text);
        reached.retain(|&index| !self.parts[index].published_slot());
        if reached.is_empty() {
            return 0;
        }
        fnv(&self.text(reached))
    }

    fn parts_reached(&self, text: &str) -> BTreeSet<usize> {
        let mut open: Vec<&str> = names(text).collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut reached = BTreeSet::new();
        while let Some(name) = open.pop() {
            if !seen.insert(name) {
                continue;
            }
            open.extend((self.types.get(name).into_iter().flatten()).map(String::as_str));
            for (index, part) in self.parts.iter().enumerate() {
                if part.names.iter().any(|other| other == name) && reached.insert(index) {
                    if part.published_slot() {
                        continue;
                    }
                    open.extend(part.idents.iter().map(String::as_str));
                }
            }
        }
        reached
    }
}

/// Every name `tokens` hold, those in a literal included: `serde` names types in strings
/// (`try_from = "MeshDefinitionData"`).
fn idents(tokens: proc_macro2::TokenStream, out: &mut BTreeSet<String>) {
    for tree in tokens {
        match tree {
            proc_macro2::TokenTree::Ident(ident) => {
                out.insert(ident.to_string());
            }
            proc_macro2::TokenTree::Group(group) => idents(group.stream(), out),
            proc_macro2::TokenTree::Literal(text) => {
                out.extend(names(&text.to_string()).map(str::to_owned));
            }
            proc_macro2::TokenTree::Punct(_) => {}
        }
    }
}

fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
}

/// The type `item` defines.
fn defined(item: &Item) -> Option<String> {
    Some(match item {
        Item::Struct(item) => item.ident.to_string(),
        Item::Enum(item) => item.ident.to_string(),
        Item::Type(item) => item.ident.to_string(),
        _ => return None,
    })
}

fn implements_wire(block: &syn::ItemImpl) -> bool {
    (block.trait_.as_ref())
        .and_then(|(_, path, _)| path.segments.last())
        .is_some_and(|last| last.ident == "Wire")
}

/// The type an `impl Wire` is for; none for a container or a primitive, which any call may use.
fn coded(block: &syn::ItemImpl) -> Vec<String> {
    match &*block.self_ty {
        syn::Type::Path(path) if block.generics.params.is_empty() => {
            (path.path.segments.last().map(|last| last.ident.to_string()))
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    }
}

fn strip_docs(tokens: proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    use proc_macro2::TokenTree;
    let mut out = Vec::new();
    let mut trees = tokens.into_iter().peekable();
    while let Some(tree) = trees.next() {
        if let TokenTree::Punct(punct) = &tree
            && punct.as_char() == '#'
            && let Some(TokenTree::Group(group)) = trees.peek()
            && group.delimiter() == proc_macro2::Delimiter::Bracket
            && group
                .stream()
                .into_iter()
                .next()
                .is_some_and(|first| first.to_string() == "doc")
        {
            trees.next();
            continue;
        }
        out.push(match tree {
            TokenTree::Group(group) => {
                let mut inner =
                    proc_macro2::Group::new(group.delimiter(), strip_docs(group.stream()));
                inner.set_span(group.span());
                TokenTree::Group(inner)
            }
            tree => tree,
        });
    }
    out.into_iter().collect()
}
// Only exclude an unconditional test gate. In particular cfg(not(test)) and
// cfg(any(test, feature = "...")) may be present in a production build.
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Path>()
                .is_ok_and(|path| path.is_ident("test"))
    })
}

/// Keep a conditional attribute whenever it could be applied. The generator runs
/// on the host and doesn't know the guest's complete set of target features.
fn has_attr(attrs: &[syn::Attribute], matches: fn(&syn::Meta) -> bool) -> bool {
    fn includes(meta: &syn::Meta, matches: fn(&syn::Meta) -> bool) -> bool {
        if let syn::Meta::List(list) = meta
            && list.path.is_ident("cfg_attr")
        {
            use syn::{Meta, Token, punctuated::Punctuated};
            return list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .map_or(true, |args| {
                    args.iter().skip(1).any(|arg| includes(arg, matches))
                });
        }
        matches(meta)
    }
    attrs.iter().any(|a| includes(&a.meta, matches))
}
fn attrs(item: &Item) -> &[syn::Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}
/// The macros of the codec module whose lists name types only: what each entry crosses as is the
/// macro's text, which is shared, and the entry's type, which the calls taking it name.
const LISTS: &[&str] = &["handler", "arc_handler", "slot_keys"];

/// Every item of a codec module (`horizon-mod-vocab/src/wire`): each `impl Wire` under its type,
/// the helpers they delegate to (`tag_tree`, `json_tree`) under the `file` they are in, and under
/// no name the macros and all of `mod.rs`, which every call shares.
fn module(list: &[Item], file: &str, parts: &mut Vec<Part>) {
    for item in list.iter().filter(|item| !test_only(attrs(item))) {
        let names = match item {
            Item::Mod(nested) => {
                if let Some((_, content)) = &nested.content {
                    module(content, file, parts);
                }
                continue;
            }
            // What a name is imported as changes no bytes.
            Item::Use(_) => continue,
            Item::Macro(mac)
                if (mac.mac.path.segments.last())
                    .is_some_and(|name| LISTS.iter().any(|list| name.ident == list)) =>
            {
                continue;
            }
            Item::Macro(_) => Vec::new(),
            _ if file == "mod" => Vec::new(),
            Item::Impl(block) if implements_wire(block) => coded(block),
            _ => vec![file.to_owned()],
        };
        parts.push(match item {
            Item::Const(value) if file == "mod" && value.ident == "REVISION" => {
                Part::new(names, &Item::Const(any_revision(value.clone())))
            }
            _ => Part::new(names, item),
        });
    }
}

/// The wire form's revision with the number it had when the core hash last changed. The game finds
/// each mod's own revision, so a new one refuses no mod.
fn any_revision(mut revision: syn::ItemConst) -> syn::ItemConst {
    *revision.expr = syn::parse_quote!(4);
    revision
}

/// Match the same attribute syntax as the Wire derive. Comments, examples and
/// string literals cannot turn unrelated serde records into transport inputs.
fn via_string(item: &Item) -> bool {
    if test_only(attrs(item)) {
        return false;
    }
    match item {
        Item::Mod(module) => {
            return module
                .content
                .as_ref()
                .is_some_and(|(_, nested)| nested.iter().any(via_string));
        }
        Item::Struct(_) | Item::Enum(_) => {}
        _ => return false,
    }
    has_attr(attrs(item), |meta| {
        let syn::Meta::List(list) = meta else {
            return false;
        };
        if !list.path.is_ident("wire") {
            return false;
        }
        let mut found = false;
        let parsed = list.parse_nested_meta(|meta| {
            if meta.path.is_ident("via") {
                let ty: syn::Type = meta.value()?.parse()?;
                if let syn::Type::Path(p) = ty {
                    found = p.path.segments.last().is_some_and(|s| s.ident == "String");
                }
            } else if meta.path.is_ident("crate") {
                meta.value()?.parse::<syn::Path>()?;
            }
            Ok(())
        });
        parsed.is_err() || found
    })
}
/// The `serde` shape of every item in a file holding a `#[wire(via = String)]` type: its
/// wire bytes are JSON written by `serde` (`MeshDefinition`), which no layout describes.
fn json(list: &[Item], parts: &mut Vec<Part>) {
    for item in list.iter().filter(|item| !test_only(attrs(item))) {
        if let Item::Mod(module) = item
            && let Some((_, nested)) = &module.content
        {
            json(nested, parts);
        }
        let serde = has_attr(attrs(item), |attr| {
            attr.path().is_ident("derive")
                && ["Serialize", "Deserialize"].iter().any(|derive| {
                    quote::ToTokens::to_token_stream(attr)
                        .to_string()
                        .contains(derive)
                })
                || attr.path().is_ident("serde")
        });
        if serde {
            parts.push(Part::new(defined(item).into_iter().collect(), item));
        }
    }
}
/// The `impl Wire` blocks of a file outside the codec module, and the macros that write one under
/// the names their uses in the file hold.
fn items(list: &[Item], parts: &mut Vec<Part>) {
    for item in list.iter().filter(|item| !test_only(attrs(item))) {
        match item {
            Item::Impl(block) if implements_wire(block) => {
                parts.push(Part::new(coded(block), item));
            }
            Item::Macro(mac)
                if mac.mac.path.is_ident("macro_rules")
                    && mac.mac.tokens.to_string().contains("Wire for") =>
            {
                let uses = list.iter().filter_map(|item| match item {
                    Item::Macro(used) if mac.ident.as_ref() == used.mac.path.get_ident() => {
                        Some(used.mac.tokens.clone())
                    }
                    _ => None,
                });
                let mut names = std::collections::BTreeSet::new();
                uses.for_each(|tokens| idents(tokens, &mut names));
                names.retain(|name| name.len() > 1 && name.starts_with(char::is_uppercase));
                parts.push(Part::new(names.into_iter().collect(), item));
            }
            Item::Mod(module) => {
                if let Some((_, content)) = &module.content {
                    items(content, parts);
                }
            }
            _ => {}
        }
    }
}
fn walk(dir: &Path, files: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            walk(&path, files)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// Reads every hand-written codec of the API below `root`.
fn codecs(root: &Path) -> Result<Codecs, String> {
    let dirs = [
        root.join("crates/horizon-mod-vocab/src"),
        root.join("crates/horizon-mod-api/src"),
    ];
    let mut files = Vec::new();
    for dir in &dirs {
        walk(dir, &mut files)?;
    }
    // Every `.rs` file the scan reads, individually: a directory entry would
    // fingerprint the whole `src` trees recursively, docs and fixtures
    // included. A new codec file arrives with an edit to its tracked `mod`
    // parent.
    let mut codecs = Codecs {
        parts: Vec::new(),
        sources: files.clone(),
        types: HashMap::new(),
    };
    let mut keyed: Vec<(String, std::path::PathBuf)> = files
        .into_iter()
        .map(|path| {
            let key = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            (key, path)
        })
        .filter(|(key, _)| !key.contains("tests") && !key.contains("golden"))
        .collect();
    keyed.sort();
    for (key, path) in &keyed {
        // Line ends as Git stores them: a literal spanning lines must hash the same in a
        // Windows checkout as in the SDK's.
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("{key}: {e}"))?
            .replace("\r\n", "\n");
        let codec_module = key.starts_with("crates/horizon-mod-vocab/src/wire/");
        // Cheap prefilter only. Rust attributes may contain whitespace and comments.
        let via_json = text.contains("wire") && text.contains("via") && text.contains("String");
        let published = key == "crates/horizon-mod-vocab/src/published_forms.rs";
        if !codec_module && !published && !via_json && !text.contains("Wire for") {
            continue;
        }
        let file = syn::parse_file(&text).map_err(|e| format!("{key}: {e}"))?;
        // Signatures name the public types. Their published wire forms can reach other
        // codecs through fields the public types no longer have.
        if published {
            codecs.add_types(&file.items);
        }
        if codec_module {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            module(&file.items, &stem, &mut codecs.parts);
        } else {
            items(&file.items, &mut codecs.parts);
        }
        if via_json && file.items.iter().any(via_string) {
            json(&file.items, &mut codecs.parts);
        }
    }
    // The network NBT that `AttachmentBatch` embeds as bytes: its tag ids and the limits both
    // sides read and write it with. The rest of the codec is vanilla's format.
    let nbt = root.join(NBT);
    let text = std::fs::read_to_string(&nbt)
        .map_err(|e| format!("{NBT}: {e}"))?
        .replace("\r\n", "\n");
    let file = syn::parse_file(&text).map_err(|e| format!("{NBT}: {e}"))?;
    let mut found = 0;
    for item in &file.items {
        let Item::Impl(block) = item else { continue };
        let target = quote::ToTokens::to_token_stream(&block.self_ty).to_string();
        let texts: Vec<String> = match &block.trait_ {
            Some((_, path, _)) if target == "Limits" && path.is_ident("Default") => {
                vec![quote::ToTokens::to_token_stream(block).to_string()]
            }
            None if target == "Tag" => block
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(method) if method.sig.ident == "id" => {
                        Some(strip_docs(quote::ToTokens::to_token_stream(method)).to_string())
                    }
                    _ => None,
                })
                .collect(),
            _ => continue,
        };
        for text in texts {
            found += 1;
            codecs.parts.push(Part {
                names: Vec::new(),
                text,
                idents: Default::default(),
            });
        }
    }
    if found != 2 {
        return Err(format!("{NBT}: no `Tag::id` or `Limits::default` to hash"));
    }
    codecs.sources.push(nbt);
    Ok(codecs)
}

/// Where the network NBT codec lives (`codecs`).
const NBT: &str = "crates/horizon-core/src/nbt.rs";

#[cfg(test)]
mod tests {
    use super::*;
    /// The hashes cover what a codec module encodes beyond its `impl Wire` blocks
    /// (`tag_tree`'s NBT discriminants), the same in a CRLF checkout as in an LF one.
    #[test]
    fn the_core_hash_covers_codec_helpers_whatever_the_line_ends() {
        let root = std::env::temp_dir().join(format!("horizon-codecs-{}", std::process::id()));
        let wire = root.join("crates/horizon-mod-vocab/src/wire");
        std::fs::create_dir_all(&wire).unwrap();
        std::fs::create_dir_all(root.join("crates/horizon-mod-api/src")).unwrap();
        std::fs::create_dir_all(root.join("crates/horizon-core/src")).unwrap();
        std::fs::write(root.join(super::NBT), NBT).unwrap();
        let hash = |tag_tree: &str| {
            std::fs::write(wire.join("tag_tree.rs"), tag_tree).unwrap();
            super::codecs(&root).unwrap().whole()
        };
        let helper = "pub fn tag(kind: u8) -> u8 {\n    match kind { 1 => 10, _ => 0 }\n}\nconst NOTE: &str = \"one\ntwo\";\n";
        let before = hash(helper);
        assert_ne!(before, hash(&helper.replace("10", "11")));
        assert_eq!(before, hash(&helper.replace('\n', "\r\n")));
        // The embedded network NBT's tag ids and limits.
        let nbt = |text: &str| {
            std::fs::write(root.join(super::NBT), text).unwrap();
            hash(helper)
        };
        assert_eq!(before, nbt(&NBT.replace("fn get", "fn find")));
        assert_ne!(before, nbt(&NBT.replace("=> 3", "=> 13")));
        assert_ne!(before, nbt(&NBT.replace("512", "511")));
        std::fs::write(root.join(super::NBT), NBT).unwrap();
        // The JSON shape of a type crossing as a string: its serde items, not the file's code.
        let models = root.join("crates/horizon-mod-vocab/src/models.rs");
        let json = |text: &str| {
            std::fs::write(&models, text).unwrap();
            hash(helper)
        };
        let shape = "#[derive(serde::Serialize, mod_api::Wire)]\n#[wire(via = String)]\npub struct Mesh { parts: Vec<Part> }\n#[derive(serde::Deserialize)]\nstruct Part { size: f32 }\nfn helper() {}\n";
        let with_shape = json(shape);
        assert_eq!(with_shape, json(&shape.replace("fn helper", "fn other")));
        assert_ne!(with_shape, json(&shape.replace("size", "width")));
        // The reported sources are the files the scan reads, not the `src`
        // directory roots, whose recursive fingerprint would subsume them.
        let sources = super::codecs(&root).unwrap().sources;
        assert!(sources.contains(&wire.join("tag_tree.rs")), "{sources:?}");
        assert!(sources.iter().all(|path| path.is_file()), "{sources:?}");
        std::fs::remove_dir_all(&root).ok();
    }

    const NBT: &str = "impl Tag {\n    pub fn id(&self) -> u8 { match self { Self::End => 0, Self::Int(_) => 3 } }\n    pub fn get(&self) {}\n}\nimpl Default for Limits {\n    fn default() -> Self { Self { max_depth: 512 } }\n}\n";

    /// `codecs` reads a file outside the codec module only when its text says `Wire for`, so an
    /// `impl Wire` whose header splits that over two lines would cross unhashed (#18400). Every
    /// hand-written codec of the tree it reads must be in a file it reads.
    #[test]
    fn every_hand_written_codec_is_in_a_file_the_core_hash_reads() {
        use syn::Item;
        fn test_only(attrs: &[syn::Attribute]) -> bool {
            attrs.iter().any(|a| {
                a.path().is_ident("cfg")
                    && a.parse_args::<syn::Ident>().is_ok_and(|id| id == "test")
            })
        }
        /// Whether `items` hold what `codecs`' `items` hashes: a `Wire` impl or a macro writing one.
        fn codec(items: &[Item]) -> bool {
            items.iter().any(|item| match item {
                Item::Impl(block) => {
                    !test_only(&block.attrs)
                        && block.trait_.as_ref().is_some_and(|(_, path, _)| {
                            path.segments.last().is_some_and(|s| s.ident == "Wire")
                        })
                }
                Item::Macro(mac) => {
                    mac.mac.path.is_ident("macro_rules")
                        && mac.mac.tokens.to_string().contains("Wire for")
                }
                Item::Mod(module) if !test_only(&module.attrs) => module
                    .content
                    .as_ref()
                    .is_some_and(|(_, content)| codec(content)),
                _ => false,
            })
        }
        fn walk(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, files);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        // `codecs`' directories; below, the files it skips and the codec module it reads whole.
        for dir in ["crates/horizon-mod-vocab/src", "crates/horizon-mod-api/src"] {
            walk(&root.join(dir), &mut files);
        }
        let (mut read, mut unread) = (0, Vec::new());
        for path in files {
            let key = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if key.contains("tests")
                || key.contains("golden")
                || key.starts_with("crates/horizon-mod-vocab/src/wire/")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            if !codec(&syn::parse_file(&text).unwrap().items) {
                continue;
            }
            // Read by the production filter: the file's codecs move the hash `codecs` gives.
            if core_hash_of(&key, &text) != core_hash_of(&key, "") {
                read += 1;
            } else {
                unread.push(key);
            }
        }
        assert!(
            unread.is_empty(),
            "codecs the core hash doesn't read: {unread:?}"
        );
        assert!(
            read > 0,
            "no hand-written codec found outside the codec module"
        );
    }

    #[test]
    fn only_a_real_json_wire_attribute_pulls_in_serde_shapes() {
        let hash = |source: &str| core_hash_of("crates/horizon-mod-vocab/src/mesh.rs", source);
        let mesh = "#[derive(serde::Serialize, Wire)] struct Mesh { width: u32 }";
        let annotated = mesh.replace("struct Mesh", "#[wire(via = String)] struct Mesh");
        assert_eq!(
            hash(mesh),
            hash(&format!("/// Example: #[wire(via = String)]\n{mesh}"))
        );
        let compact = annotated.replace("via = String", "via=String");
        assert_eq!(hash(&annotated), hash(&compact));
        assert_ne!(hash(&compact), hash(&compact.replace("width", "height")));
        let nested = format!("mod inner {{ {compact} }}");
        assert_ne!(hash(&nested), hash(&nested.replace("width", "height")));
        assert_eq!(
            hash(mesh),
            hash(&format!("{mesh} #[cfg(test)] mod example {{ {compact} }}"))
        );
    }

    #[test]
    fn production_and_conditional_json_types_keep_their_shape_checks() {
        let hash = |source: &str| core_hash_of("crates/horizon-mod-vocab/src/mesh.rs", source);
        for attrs in [
            "#[cfg(not(test))] #[wire(via = String)]",
            "#[cfg_attr(all(), wire(via = String))]",
            "#[cfg_attr(unix, cfg_attr(feature = \"mesh\", wire(via = String)))]",
        ] {
            let source = format!(
                "#[derive(serde::Serialize, Wire)] {attrs} struct Mesh {{ part: Part }}
                #[cfg_attr(all(), derive(serde::Serialize))] struct Part {{ width: u32 }}"
            );
            assert_ne!(
                hash(&source),
                hash(&source.replace("width", "height")),
                "{attrs}"
            );
        }
    }

    /// The hash of every codec of a tree holding only `text` at `key` (and the real network NBT codec).
    fn core_hash_of(key: &str, text: &str) -> u64 {
        codecs_of(key, text).whole()
    }

    fn codecs_of(key: &str, text: &str) -> Codecs {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RUN: AtomicUsize = AtomicUsize::new(0);
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let root = std::env::temp_dir().join(format!(
            "horizon-core-hash-{}-{}",
            std::process::id(),
            RUN.fetch_add(1, Ordering::Relaxed)
        ));
        let file = root.join(key);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(root.join("crates/horizon-mod-vocab/src")).unwrap();
        std::fs::create_dir_all(root.join("crates/horizon-mod-api/src")).unwrap();
        std::fs::create_dir_all(root.join(super::NBT).parent().unwrap()).unwrap();
        std::fs::copy(repo.join(super::NBT), root.join(super::NBT)).unwrap();
        std::fs::write(&file, text).unwrap();
        let codecs = super::codecs(&root).unwrap();
        std::fs::remove_dir_all(&root).ok();
        codecs
    }

    #[test]
    fn published_screen_calls_keep_their_hash_until_the_slot_codec_changes() {
        let published = include_str!("../../../horizon-mod-vocab/src/published_forms.rs");
        // The codec names WireError, which would pull in Tag even for a position-only slot.
        let public = syn::parse_file(
            "pub struct Screen { slots: Vec<[f32; 2]> } pub enum WireError { Tag(Tag) }",
        )
        .unwrap();
        let scan = |text| {
            codecs_of(
                "crates/horizon-mod-vocab/src/published_forms.rs",
                &format!("{text}\nimpl Wire for Tag {{}}"),
            )
            .with_types(&public.items)
        };
        let before = scan(published);
        let changed = scan(&published.replace("out.knows(3)", "out.knows(4)"));
        assert_eq!(before.reached("Screen"), 0);
        assert_ne!(changed.reached("Screen"), 0);
        assert_ne!(changed.reached("Screen"), changed.reached("Tag"));
        assert_eq!(
            changed.reached("ModContainer"),
            before.reached("ModContainer")
        );
        assert_eq!(changed.shared(""), before.shared(""));
    }

    /// A codec written with a qualified path (`impl crate::wire::Wire for …`) is in the core
    /// hash: an edit to its body alone, the bytes it writes, moves it (#18400).
    #[test]
    fn a_qualified_wire_impls_body_is_in_the_core_hash() {
        let key = "crates/horizon-mod-vocab/src/entity/attachment_query.rs";
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = std::fs::read_to_string(repo.join(key)).unwrap();
        assert!(text.contains("impl crate::wire::Wire for AttachmentWriteToken {"));
        let body = "out.put(&generation);";
        assert_eq!(text.matches(body).count(), 1);
        assert_ne!(
            core_hash_of(key, &text),
            core_hash_of(key, &text.replace(body, "out.put(&(generation + 1));"))
        );
    }

    /// A tree of one codec file: `Pos` and `Row` cross by hand, `Row` through a helper, and
    /// `Outer` holds a `Row`.
    const TYPES: &str = "use crate::wire::Writer;
macro_rules! handler { ($t:ty) => { impl Wire for Box<$t> {} } }
handler!(dyn Hooks);
impl Wire for crate::Pos { fn put(&self) { self.x } }
impl crate::wire::Wire for crate::Row { fn put(&self) { tag_tree::put(self) } }
";
    const DEFINITIONS: &str =
        "pub struct Pos { x: i32 } pub struct Row; pub struct Outer { rows: Vec<Row> }
pub struct Plain { x: u8 } use crate::Row as Line; pub struct Lines { line: Line }";

    fn tree(types: &str, helper: &str, primitives: &str) -> super::Codecs {
        let root = tempfile::tempdir().unwrap();
        let wire = root.path().join("crates/horizon-mod-vocab/src/wire");
        std::fs::create_dir_all(&wire).unwrap();
        std::fs::create_dir_all(root.path().join("crates/horizon-mod-api/src")).unwrap();
        std::fs::create_dir_all(root.path().join("crates/horizon-core/src")).unwrap();
        std::fs::write(root.path().join(super::NBT), NBT).unwrap();
        std::fs::write(wire.join("mod.rs"), primitives).unwrap();
        std::fs::write(wire.join("tag_tree.rs"), helper).unwrap();
        std::fs::write(wire.join("wire_types.rs"), types).unwrap();
        super::codecs(root.path())
            .unwrap()
            .with_types(&syn::parse_file(DEFINITIONS).unwrap().items)
    }

    /// #26803: a codec for a new type, or a changed one, leaves the core and the calls that don't
    /// reach it as they were.
    #[test]
    fn a_codec_counts_for_the_calls_that_reach_its_type() {
        let (helper, primitives) = ("pub fn put() { 1 }", "impl Wire for u8 { fn put() { 1 } }");
        let before = tree(TYPES, helper, primitives);
        let hashes = |codecs: &super::Codecs| {
            ["Pos", "Row", "&[mod_api::Outer]", "Lines", "Plain"].map(|ty| codecs.reached(ty))
        };
        let old = hashes(&before);
        assert_eq!(old[4], 0, "a derived type reaches no codec");
        assert!(
            old[1] != 0 && old[1] == old[2] && old[1] == old[3],
            "{old:x?}"
        );

        let added = format!("{TYPES}impl Wire for crate::New {{}} handler!(dyn Newer);");
        let added = tree(&added, helper, primitives);
        assert_eq!(hashes(&added), old);
        assert_eq!(added.shared(""), before.shared(""));

        let changed = tree(&TYPES.replace("self.x", "self.y"), helper, primitives);
        assert_eq!(changed.shared(""), before.shared(""));
        assert_ne!(
            changed.shared("Pos"),
            before.shared("Pos"),
            "a control payload's codec"
        );
        let now = hashes(&changed);
        assert_ne!(now[0], old[0]);
        assert_eq!(now[1..], old[1..]);

        let changed = tree(TYPES, "pub fn put() { 2 }", primitives);
        assert_eq!(changed.shared(""), before.shared(""));
        let now = hashes(&changed);
        assert!(now[0] == old[0] && now[1] != old[1] && now[2] != old[2] && now[3] != old[3]);

        for shared in [
            tree(TYPES, helper, "impl Wire for u8 { fn put() { 2 } }"),
            tree(&TYPES.replace("Box<$t>", "Arc<$t>"), helper, primitives),
            // Without a codec naming it, a helper is anyone's.
            tree("", helper, primitives),
        ] {
            assert_ne!(shared.shared(""), before.shared(""));
        }
        let unnamed = |helper| tree("", helper, primitives).shared("");
        assert_ne!(unnamed(helper), unnamed("pub fn put() { 2 }"));
    }

    /// The mods of the SDKs in `COMPATIBLE_CORES` load by their core alone, whose hash said what
    /// each codec wrote, so what they were compiled with must be what this build has.
    #[test]
    fn the_codecs_of_compatible_sdks_stay_as_they_were() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let codecs = codecs(&root).unwrap();
        let mut now = std::collections::BTreeMap::<String, String>::new();
        for part in &codecs.parts {
            let name = match part.names.is_empty() {
                true => "shared".to_owned(),
                false => part.names.join("+"),
            };
            now.entry(name).or_default().push_str(&part.text);
        }
        let now: Vec<_> = (now.iter())
            .map(|(name, text)| format!("{name} {:016x}", fnv(text)))
            .collect();
        if std::env::var_os("HORIZON_LIST_CODECS").is_some() {
            println!("{}", now.join("\n"));
        }
        let kept = include_str!("../../../horizon-mod-surface/compatible-codecs.txt");
        // A pinned codec that is gone or renamed is as changed as one that writes other bytes.
        let changed: Vec<_> = (kept.lines())
            .filter(|pinned| !now.iter().any(|line| line == pinned))
            .collect();
        assert!(
            mod_surface::boundary::COMPATIBLE_CORES.is_empty() || changed.is_empty(),
            "a published wasm mod still carries these codecs, which changed, are gone or have another \
             name. Keep their bytes and write the new lines (HORIZON_LIST_CODECS=1 prints them) to \
             crates/horizon-mod-surface/compatible-codecs.txt, or drop the entries of \
             COMPATIBLE_CORES: {changed:#?}"
        );
    }

    /// No codec of the API is one that neither the core hash nor a call's covers.
    #[test]
    #[ignore = "daily"]
    fn every_codec_is_covered() {
        fn uncovered() -> Vec<String> {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let generated = crate::sources(&root, crate::FillMode::Require).unwrap();
            let included = [
                ("mod_api_generated.rs", generated.hooks.as_str()),
                ("mod_api_generated_host.rs", generated.host.as_str()),
                ("mod_api_host_areas.rs", generated.areas.as_str()),
            ];
            let providers = crate::capability_providers::generate(&root, &included).unwrap();
            let included = [
                &included[..],
                &[("capability_providers_generated.rs", &providers.0)],
            ]
            .concat();
            let surface = super::super::surface(&root, &included).unwrap();
            let codecs = Codecs::read(&root, &surface.types.index).unwrap();
            let mut covered: BTreeSet<usize> = codecs.parts_shared().collect();
            covered.extend(codecs.parts_reached(&super::super::CONTROL_OWNED.join(" ")));
            for method in &surface.methods {
                let carried = super::super::names::carried(&surface.types, method);
                covered.extend(codecs.parts_reached(&carried));
            }
            (codecs.parts.iter().enumerate())
                .filter(|(index, _)| !covered.contains(index))
                .map(|(_, part)| part.names.join(" "))
                .collect()
        }
        let uncovered = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(uncovered)
            .unwrap()
            .join()
            .unwrap();
        // Shapes beside `MeshDefinition`'s that never cross (`// no wire:`).
        assert_eq!(uncovered, ["CubeListBuilder", "PartId"]);
    }
}
