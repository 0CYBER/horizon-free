//! A source with its function bodies emptied: what a reader of declarations parses.

/// `source` with the body of every declared `fn` as `{}`. A trait keeps its default bodies, which its
/// uses are read from. A type, a value or a macro call is kept whole, with any `fn` inside it. Lines
/// move: spans into the result aren't spans into the file. An error in a body goes unseen; the
/// compiler reports it. None if a bracket, a comment or a literal of `source` isn't closed: what
/// follows it can't be told, so the caller parses the file itself, which names the error.
pub(crate) fn outline(source: &str) -> Option<String> {
    if !is_closed(source) {
        return None;
    }
    let mut out = String::with_capacity(source.len() / 2);
    let (mut at, mut copied) = (shebang_end(source), 0);
    while at < source.len() {
        let end = token_end(source, at);
        let body = match &source[at..end] {
            "(" | "[" | "{" => {
                at = group_end(source, at);
                continue;
            }
            "fn" | "trait" | "mod" if !names_an_item(source, end) => None,
            "fn" | "trait" | "mod" | "impl" => body(source, end),
            "extern" => foreign_items(source, end),
            _ => None,
        };
        let Some(open) = body else {
            at = end;
            continue;
        };
        at = match &source[at..end] {
            // Attributes in the body are the function's own.
            "fn" if !has_inner_attributes(source, open + 1) => {
                out.push_str(&source[copied..open]);
                out.push_str("{}");
                copied = group_end(source, open);
                copied
            }
            "fn" | "trait" => group_end(source, open),
            // What this body holds is declared too.
            _ => open + 1,
        };
    }
    out.push_str(&source[copied..]);
    Some(out)
}

/// Whether every bracket, comment and literal of `source` is closed, each bracket by its own kind.
fn is_closed(source: &str) -> bool {
    let (mut at, mut open) = (shebang_end(source), Vec::new());
    while at < source.len() {
        match source.as_bytes()[at] {
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            close @ (b')' | b']' | b'}') if open.pop() != Some(close) => return false,
            _ => {}
        }
        let Some(end) = token(source, at) else {
            return false;
        };
        at = end;
    }
    open.is_empty()
}

/// Whether a module walk needs `source` parsed: an item of the file is an `include!` or a module
/// other than a `#[cfg(test)]` one, or the file has inner attributes.
pub(crate) fn shapes_a_walk(source: &str) -> bool {
    let (mut at, mut test_only) = (0, false);
    while at < source.len() {
        let end = token_end(source, at);
        // Names and white space past ASCII are left to the parser.
        if !(is_literal(source, at) || source[at..end].is_ascii()) {
            return true;
        }
        match &source[at..end] {
            "mod" if !test_only => return true,
            "include" => return true,
            "#" => {
                let next = significant(source, end);
                if source[next..].starts_with('!') {
                    return true;
                }
                at = group_end(source, next);
                test_only |= &source[next..at] == "[cfg(test)]";
                continue;
            }
            // The item ends here, or its attributes are forgotten early and the file is parsed.
            ";" | "{" => test_only = false,
            _ => {}
        }
        at = match &source[at..end] {
            "(" | "[" | "{" => group_end(source, at),
            _ => end,
        };
    }
    false
}

/// Whether a comment or a string starts at `at`.
fn is_literal(source: &str, at: usize) -> bool {
    source[at..].starts_with(['/', '"', '\''])
}

/// The end of a `#!/bin/sh` line, whose quotes aren't Rust's.
fn shebang_end(source: &str) -> usize {
    let start = source.find(|c| c != '\u{feff}').unwrap_or(source.len());
    match source[start..].strip_prefix("#!") {
        Some(rest) if !rest[significant(rest, 0)..].starts_with('[') => {
            source.find('\n').unwrap_or(source.len())
        }
        _ => start,
    }
}

/// Whether the function body whose text starts at `at` opens with a `#![..]` or a `//!`.
fn has_inner_attributes(source: &str, mut at: usize) -> bool {
    loop {
        at += source[at..].len() - source[at..].trim_start_matches(is_blank).len();
        let rest = &source[at..];
        if rest.starts_with("//!") || rest.starts_with("/*!") {
            return true;
        }
        if !(rest.starts_with("//") || rest.starts_with("/*")) {
            return rest
                .strip_prefix('#')
                .is_some_and(|rest| rest[significant(rest, 0)..].starts_with('!'));
        }
        at = token_end(source, at);
    }
}

/// Whether a name follows, as in `fn name` but not in the type `fn(u8)`.
fn names_an_item(source: &str, at: usize) -> bool {
    source[significant(source, at)..].starts_with(is_word_char)
}

/// Where the body opens of the item whose header goes on at `at`; none if it ends without one.
fn body(source: &str, mut at: usize) -> Option<usize> {
    // `Grid<{ N }>`: braces inside angle brackets are an argument, not the body.
    let mut angles = 0_usize;
    while at < source.len() {
        match source.as_bytes()[at] {
            b'{' if angles == 0 => return Some(at),
            b'(' | b'[' | b'{' => {
                at = group_end(source, at);
                continue;
            }
            b';' | b')' | b']' | b'}' => return None,
            b'-' if source[at..].starts_with("->") => at += 1,
            b'<' => angles += 1,
            b'>' => angles = angles.checked_sub(1)?,
            _ => {}
        }
        at = token_end(source, at);
    }
    None
}

/// Where an `extern` block opens, whose ABI may follow at `at`; none for an `extern "C" fn`.
fn foreign_items(source: &str, at: usize) -> Option<usize> {
    let mut open = significant(source, at);
    if source[open..].starts_with(['"', 'r']) {
        open = significant(source, token_end(source, open));
    }
    source[open..].starts_with('{').then_some(open)
}

/// The end of the group that opens at `at`.
fn group_end(source: &str, mut at: usize) -> usize {
    let mut depth = 0_usize;
    while at < source.len() {
        match source.as_bytes()[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        at = token_end(source, at);
        if depth == 0 {
            break;
        }
    }
    at
}

/// The next place that is neither white space nor a comment.
fn significant(source: &str, mut at: usize) -> usize {
    loop {
        let rest = &source[at..];
        let blank = rest.len() - rest.trim_start_matches(is_blank).len();
        at += blank;
        let rest = &rest[blank..];
        if !(rest.starts_with("//") || rest.starts_with("/*")) {
            return at;
        }
        at = token_end(source, at);
    }
}

/// Whether `c` may go on a name. Past ASCII that is all but white space and a byte order mark: a
/// name may hold marks that aren't alphanumeric.
fn is_word_char(c: char) -> bool {
    if c.is_ascii() {
        c == '_' || c.is_ascii_alphanumeric()
    } else {
        !is_blank(c) && c != '\u{feff}'
    }
}

/// Rust's white space, which holds two marks `char::is_whitespace` leaves out.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200e}' | '\u{200f}')
}

/// [`token`] of a source that [`is_closed`].
fn token_end(source: &str, at: usize) -> usize {
    token(source, at).unwrap_or(source.len())
}

/// The end of what starts at `at`: a comment, a literal with its suffix, a lifetime, a word (`r#fn`
/// is one), or one character. None for a comment or a literal that isn't closed.
fn token(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    let first = rest.chars().next()?;
    let literal = match first {
        '/' if rest.starts_with("//") => {
            return Some(rest.find('\n').map_or(source.len(), |end| at + end));
        }
        '/' if rest.starts_with("/*") => return comment_end(source, at),
        '"' => string_end(source, at + 1),
        '\'' => quote_end(source, at),
        _ if is_word_char(first) => {
            let word = word_end(source, at);
            match (&source[at..word], source[word..].chars().next()) {
                ("r" | "br" | "cr", Some('"' | '#')) => raw_end(source, word),
                ("b" | "c", Some('"')) => string_end(source, word + 1),
                ("b", Some('\'')) => quote_end(source, word),
                _ => return Some(word),
            }
        }
        _ => return Some(at + first.len_utf8()),
    };
    // `""r` is a string with the suffix `r`, so the quote after it opens a plain string.
    literal.map(|end| word_end(source, end))
}

/// The end of the name or suffix at `at`; `at` if there is none.
fn word_end(source: &str, at: usize) -> usize {
    source.len() - source[at..].trim_start_matches(is_word_char).len()
}

/// The end of the block comment at `at`; they nest.
fn comment_end(source: &str, at: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let (mut depth, mut end) = (0_usize, at);
    while end + 1 < bytes.len() {
        match &bytes[end..end + 2] {
            b"/*" => {
                depth += 1;
                end += 2;
            }
            b"*/" => {
                depth -= 1;
                end += 2;
                if depth == 0 {
                    return Some(end);
                }
            }
            _ => end += 1,
        }
    }
    None
}

/// The end of the string whose text starts at `at`.
fn string_end(source: &str, mut at: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

/// The end of a raw string whose `#`s or quote start at `at`, or of the raw name (`r#fn`) there.
fn raw_end(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    let text = &rest[hashes..];
    if !text.starts_with('"') {
        return Some(word_end(source, at + hashes));
    }
    let close = format!("\"{}", "#".repeat(hashes));
    text[1..]
        .find(&close)
        .map(|end| at + hashes + 1 + end + close.len())
}

/// The end of the character at `at`, or of a lifetime's quote: [`token`] takes the name with it.
fn quote_end(source: &str, at: usize) -> Option<usize> {
    let mut chars = source[at + 1..].char_indices();
    match (chars.next(), chars.next()) {
        // The escaped character may itself be a quote.
        (Some((_, '\\')), Some((_, escaped))) => {
            let from = at + 2 + escaped.len_utf8();
            source[from..].find('\'').map(|end| from + end + 1)
        }
        (Some(_), Some((end, '\''))) => Some(at + 1 + end + 1),
        (Some((_, first)), _) if is_word_char(first) => Some(at + 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::ToTokens;

    #[test]
    fn bodies_are_emptied_and_declarations_kept() {
        for (source, expected) in [
            (
                "fn f() { a(); { b } } struct S { f: fn(u8) }",
                "fn f() {} struct S { f: fn(u8) }",
            ),
            (
                "impl S { const fn g(&self) -> [u8; { 2 }] { [0; 2] } }",
                "impl S { const fn g(&self) -> [u8; { 2 }] {} }",
            ),
            ("fn f() -> G<{ N }> { x }", "fn f() -> G<{ N }> {}"),
            (
                "fn f<F: Fn() -> A>(f: F) -> G<{ N > 1 }, [u8; (N < 2) as usize]> { x }",
                "fn f<F: Fn() -> A>(f: F) -> G<{ N > 1 }, [u8; (N < 2) as usize]> {}",
            ),
            (
                "fn f() -> G<A, { N }, { M }> where A: B, { x }",
                "fn f() -> G<A, { N }, { M }> where A: B, {}",
            ),
            (
                "trait T { fn a(); fn b() { c() } } fn d() { e }",
                "trait T { fn a(); fn b() { c() } } fn d() {}",
            ),
            (
                "extern \"C\" { fn a(); } fn b() { c }",
                "extern \"C\" { fn a(); } fn b() {}",
            ),
            ("fn r#fn() { '}' } struct A;", "fn r#fn() {} struct A;"),
            (
                r##"fn f() { "}\"" ; r#"}"}"# ; b'}' ; '\'' ; '\\' ; '\u{7d}' } struct A;"##,
                "fn f() {} struct A;",
            ),
            (
                "fn f<'a>(x: &'a u8) { /* } /* } */ */ x // }\n } struct A;",
                "fn f<'a>(x: &'a u8) {} struct A;",
            ),
            (
                "// fn no() {\nstruct A; /* fn no() { */ enum B { C }",
                "// fn no() {\nstruct A; /* fn no() { */ enum B { C }",
            ),
            (
                "macro_rules! m { ($n:ident) => { fn $n() { x } } }",
                "macro_rules! m { ($n:ident) => { fn $n() { x } } }",
            ),
            (
                "type C = [u8; { const fn n() -> usize { 4 } n() }]; fn f() { x }",
                "type C = [u8; { const fn n() -> usize { 4 } n() }]; fn f() {}",
            ),
            (
                "const C: u8 = { fn n() -> u8 { 4 } n() }; m!(fn a() { b });",
                "const C: u8 = { fn n() -> u8 { 4 } n() }; m!(fn a() { b });",
            ),
            (
                "mod a { impl<T> B for C<{ N }> { fn d() { e } } } extern \"C\" fn f() { g }",
                "mod a { impl<T> B for C<{ N }> { fn d() {} } } extern \"C\" fn f() {}",
            ),
            ("fn q\u{301}fn() { x }", "fn q\u{301}fn() {}"),
            ("fn\u{200e}f() { x }", "fn\u{200e}f() {}"),
            ("\u{feff}fn f() { x }", "\u{feff}fn f() {}"),
            (
                "fn f() { // c\n # ![cfg(unix)] x } fn g() { //! Doc.\n x }",
                "fn f() { // c\n # ![cfg(unix)] x } fn g() { //! Doc.\n x }",
            ),
            (
                r#"s!(""r"\"{"); s!('a'r"\"{"); s!('r"\"{"); fn f() { x }"#,
                r#"s!(""r"\"{"); s!('a'r"\"{"); s!('r"\"{"); fn f() {}"#,
            ),
            ("#!/bin/it's \"\nfn f() { x }", "#!/bin/it's \"\nfn f() {}"),
            (
                "fn é() { 'é'; \"é\" } const T: u8 = { 1 };",
                "fn é() {} const T: u8 = { 1 };",
            ),
        ] {
            assert_eq!(outline(source).as_deref(), Some(expected));
        }
    }

    #[test]
    fn a_source_that_ends_early_has_no_outline() {
        for open in [
            "fn f() {",
            "fn f() { (] } mod a;",
            "struct A; } mod a;",
            "const A: &str = \"; mod a;",
            "const A: &str = \"\\",
            "const A: &str = r#\"\"; mod a;",
            "const A: char = '\\; mod a;",
            "/* /* */ mod a;",
            "fn f() { /* } mod a;",
        ] {
            assert_eq!(outline(open), None, "{open}");
            assert!(syn::parse_file(open).is_err(), "{open}");
        }
    }

    #[test]
    fn a_walk_finds_the_module_after_a_suffix_and_names_the_file_that_ends_early() {
        let path = std::path::Path::new("sound.rs");
        let read = |source| crate::game_modules::parse_layout(path, source);
        let file = read(r#"sink!(""r"\"{"); pub mod lost;"#).unwrap();
        assert!(matches!(&file.items[1], syn::Item::Mod(item) if item.ident == "lost"));
        for early in [
            "fn f() { mod child;",
            "/* /* */ mod child;",
            "s!(\"); mod child;",
        ] {
            let error = read(early).err().unwrap();
            assert!(error.starts_with("sound.rs: "), "{error}");
        }
    }

    #[test]
    fn a_walk_parses_only_files_that_may_declare_modules() {
        for plain in [
            "fn f() {}",
            "struct Model; fn modify(modulus: u8) {} // the mod API's own",
            "const A: &str = \"mod a;\"; /* mod b; */ m! { mod c; }",
            "#[cfg(test)]\nmod tests { fn t() {} }",
            "#[cfg(test)]\n#[path = \"t.rs\"]\nmod tests;",
            "const T: &str = include_str!(\"a.txt\");",
            "/// Où ?\nconst T: &str = \"é\"; fn f() { 'é'; }",
        ] {
            assert!(!shapes_a_walk(plain), "{plain}");
        }
        for declaring in [
            "mod a;",
            "pub(in crate::x) mod a { mod b; }",
            "mod r#type;",
            "mod /* c */ a;",
            "mod a // c\n;",
            "mod\u{200e}a;",
            "\u{feff}mod a;",
            "#[path = \"child.rs\"] mod q\u{301};",
            "#[cfg(test)] mod t; mod a;",
            "#[cfg(test)]\nmod t { fn f() {} }\nmod a;",
            "#[cfg(test)]\nuse x;\nmod a;",
            "#[doc = \"\n#[cfg(test)]\n#[x]\"]\nmod a;",
            "#[cfg(unix)]\nmod a;",
            "include!(\"a.rs\");",
            "include /* c */ !(\"a.rs\");",
            "#![cfg(test)]\nfn f() {}",
            "# ![cfg(test)]\nfn f() {}",
            "# /* c */ ![cfg(test)]\nfn f() {}",
            "#\u{200e}![cfg(test)]\nfn f() {}",
            "\u{200f}#\u{200f}!\u{200e}[cfg(test)]\nfn f() {}",
            "#[cfg(test)]\n#[path = \"é.rs\"]\nmod é;",
        ] {
            assert!(shapes_a_walk(declaring), "{declaring}");
        }
    }

    /// Empties what [`outline`] should: the bodies of declared functions without attributes in them.
    fn empty_declared(items: &mut [syn::Item]) {
        let empty = |attrs: &[syn::Attribute], body: &mut syn::Block| {
            if !attrs
                .iter()
                .any(|attr| matches!(attr.style, syn::AttrStyle::Inner(_)))
            {
                body.stmts.clear();
            }
        };
        for item in items {
            match item {
                syn::Item::Fn(item) => empty(&item.attrs, &mut item.block),
                syn::Item::Impl(item) => {
                    for item in &mut item.items {
                        if let syn::ImplItem::Fn(item) = item {
                            empty(&item.attrs, &mut item.block);
                        }
                    }
                }
                syn::Item::Mod(item) => {
                    if let Some((_, items)) = &mut item.content {
                        empty_declared(items);
                    }
                }
                _ => {}
            }
        }
    }

    /// What a module walk reads of a file: its inner attributes but docs, its `include!`s and its
    /// modules, without the file's own `#[cfg(test)]` ones, which a walk leaves out.
    fn walked(file: &syn::File) -> String {
        const TEST_ONLY: &str = "# [cfg (test)]";
        fn read(items: &[syn::Item], out: &mut proc_macro2::TokenStream) {
            for item in items {
                match item {
                    syn::Item::Macro(item) if item.mac.path.is_ident("include") => {
                        item.to_tokens(out);
                    }
                    syn::Item::Mod(item) => {
                        let (attrs, name) = (&item.attrs, &item.ident);
                        let mut inner = proc_macro2::TokenStream::new();
                        if let Some((_, items)) = &item.content {
                            read(items, &mut inner);
                        }
                        let inline = item.content.is_some();
                        out.extend(quote::quote!(#(#attrs)* mod #name #inline { #inner }));
                    }
                    _ => {}
                }
            }
        }
        let test_only = |attr: &syn::Attribute| attr.to_token_stream().to_string() == TEST_ONLY;
        let items: Vec<_> = (file.items.iter())
            .filter(
                |item| !matches!(item, syn::Item::Mod(item) if item.attrs.iter().any(test_only)),
            )
            .cloned()
            .collect();
        let mut out = proc_macro2::TokenStream::new();
        (file.attrs.iter())
            .filter(|attr| !attr.path().is_ident("doc"))
            .for_each(|attr| attr.to_tokens(&mut out));
        read(&items, &mut out);
        out.to_string()
    }

    /// The file at `path` declares the same in outline as in full, and a walk finds the same modules
    /// in it. False for a file that isn't a source of its own, such as a template.
    fn reads_the_same(path: &std::path::Path) -> bool {
        let source = std::fs::read_to_string(path).unwrap();
        let Ok(mut full) = crate::game_modules::parse(path, &source) else {
            return false;
        };
        let layout = crate::game_modules::parse_layout(path, &source).unwrap();
        assert_eq!(walked(&full), walked(&layout), "{}", path.display());
        empty_declared(&mut full.items);
        let outlined = crate::game_modules::parse_outline(path, &source).unwrap();
        assert!(
            full.to_token_stream().to_string() == outlined.to_token_stream().to_string(),
            "{}",
            path.display()
        );
        true
    }

    #[test]
    fn this_crates_sources_read_the_same_in_outline() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "rs") {
                assert!(reads_the_same(&path), "{}", path.display());
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn the_repositorys_sources_read_the_same_in_outline() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let listed = std::process::Command::new("git")
            .args(["ls-files", "-z", "*.rs"])
            .current_dir(&root)
            .output()
            .unwrap();
        let paths: Vec<_> = (String::from_utf8(listed.stdout)
            .unwrap()
            .split_terminator('\0'))
        .map(|path| root.join(path))
        .collect();
        let read = crate::source::side_by_side(&paths, |path| Ok(reads_the_same(path))).unwrap();
        let skipped = read.iter().filter(|read| !**read).count();
        assert!(read.len() > 5_000, "{} files", read.len());
        assert!(skipped * 100 < read.len(), "{skipped} files don't parse");
    }
}
