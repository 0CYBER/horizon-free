//! `bool` members of a storage buffer. GLSL gives a `bool` in a `layout(std430)` buffer a size and
//! an alignment of 4; naga does not let one into a buffer at all ("not host-shareable"). Such a
//! member becomes a `uint` of the same size and every use of it is rewritten: a read is
//! `(flag != 0u)`, a plain assignment `flag = uint(...)`. The source keeps its lines.
//!
//! A `bool` inside a struct a buffer holds is rewritten the same way, in the struct's
//! definition and at every `.member` use; a precision qualifier on such a member
//! (`mediump bool flag;`) is dropped with the retype, as naga's block parser takes none.
//!
//! What the rewrite cannot make sure of is refused with the member's name and its line, rather
//! than left for naga's unnamed "Global variable [6] '' is invalid": a compound assignment
//! (`flag |= x`), an assignment used as a value, a local or parameter of the same name, a `bool`
//! vector, an instance array of such a buffer, a constructor of a struct holding a rewritten
//! `bool`, and a rewritten member whose name another struct or buffer also declares.

use std::collections::BTreeMap;

use super::Error;
use super::scan::{is_ident, significant};
use crate::Preprocessed;
use crate::macros::lex;

/// A `bool` member: where its type is, and its name.
struct Member<'a> {
    type_at: usize,
    name: &'a str,
    /// A precision qualifier before the type, dropped with the retype.
    precision: Option<usize>,
    /// Declared in a struct a buffer holds, so uses are `.name` on some owner chain.
    nested: bool,
}

/// A struct definition: its name, its span, and the members it declares.
struct StructDef<'a> {
    name: &'a str,
    open: usize,
    close: usize,
    /// `(type token, declarator names, precision token)` per member statement.
    statements: Vec<(usize, Vec<usize>, Option<usize>)>,
}

/// One buffer block with `bool` members.
struct Block<'a> {
    /// The `{` and the `}` of the block.
    open: usize,
    close: usize,
    /// The instance name after the `}`, if the block has one.
    instance: Option<&'a str>,
    members: Vec<Member<'a>>,
}

/// `pp` with its buffers' `bool` members rewritten, and what could not be.
pub(super) fn rewrite(pp: &Preprocessed) -> (Option<Preprocessed>, Vec<Error>) {
    if !pp.code.contains("buffer") || !(pp.code.contains("bool") || pp.code.contains("bvec")) {
        return (None, Vec::new());
    }
    let tokens = lex(&pp.code);
    let next = |i: usize| (i + 1..tokens.len()).find(|&j| significant(tokens[j]));
    let prev = |i: usize| (0..i).rev().find(|&j| significant(tokens[j]));
    let line_of = |at: usize| -> Error {
        let line: usize = tokens[..at.min(tokens.len())]
            .iter()
            .map(|t| t.matches('\n').count())
            .sum();
        let o = pp.lines.get(line).copied().unwrap_or_default();
        Error {
            file: pp.files.get(o.file as usize).cloned().unwrap_or_default(),
            line: o.line,
            message: String::new(),
        }
    };
    let mut errors = Vec::new();
    let mut fail = |at: usize, message: String| {
        let mut e = line_of(at);
        e.message = message;
        errors.push(e);
    };
    // The matching close of the bracket at `open`.
    let matching = |open: usize| -> Option<usize> {
        let (up, down) = match tokens[open] {
            "{" => ("{", "}"),
            "[" => ("[", "]"),
            _ => ("(", ")"),
        };
        let mut depth = 0;
        for (j, &t) in tokens.iter().enumerate().skip(open) {
            if t == up {
                depth += 1;
            } else if t == down {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
        }
        None
    };

    // The member statements of the block or struct between `open` and `close`:
    // `(type token, declarator name tokens, precision token)` each.
    let statements = |open: usize, close: usize| {
        let mut out = Vec::new();
        let mut start = open + 1;
        while start < close {
            let end = (start..close).find(|&j| tokens[j] == ";").unwrap_or(close);
            let words: Vec<usize> = (start..end).filter(|&j| significant(tokens[j])).collect();
            start = end + 1;
            let mut k = 0;
            let mut precision = None;
            // Qualifiers: `layout(...)`, `readonly`, a precision qualifier...
            while let Some(&w) = words.get(k) {
                if tokens[w] == "layout" {
                    k = words
                        .iter()
                        .position(|&x| Some(x) == matching(words[k + 1]))
                        .map_or(words.len(), |p| p + 1);
                } else if matches!(tokens[w], "highp" | "mediump" | "lowp") {
                    precision = Some(w);
                    k += 1;
                } else if matches!(
                    tokens[w],
                    "readonly" | "writeonly" | "coherent" | "volatile" | "restrict"
                ) {
                    k += 1;
                } else {
                    break;
                }
            }
            let Some(&ty) = words.get(k) else { continue };
            // Declarators: `name[N]`, separated by commas; `bool[N] name` puts the size first.
            let mut at = k + 1;
            if words.get(at).is_some_and(|&j| tokens[j] == "[")
                && let Some(p) = words.iter().position(|&x| Some(x) == matching(words[at]))
            {
                at = p + 1;
            }
            let mut names = Vec::new();
            let mut depth = 0;
            let mut expect_name = true;
            for &j in &words[at.min(words.len())..] {
                match tokens[j] {
                    "[" | "(" => depth += 1,
                    "]" | ")" => depth -= 1,
                    "," if depth == 0 => expect_name = true,
                    t if depth == 0 && expect_name && is_ident(t) => {
                        names.push(j);
                        expect_name = false;
                    }
                    _ => {}
                }
            }
            out.push((ty, names, precision));
        }
        out
    };

    // The struct definitions, for a `bool` a buffer holds through a struct.
    let mut structs: Vec<StructDef> = Vec::new();
    for (i, &t) in tokens.iter().enumerate() {
        if t != "struct" {
            continue;
        }
        let Some(name_at) = next(i).filter(|&j| is_ident(tokens[j])) else {
            continue;
        };
        let Some(open) = next(name_at).filter(|&j| tokens[j] == "{") else {
            continue;
        };
        let Some(close) = matching(open) else {
            continue;
        };
        structs.push(StructDef {
            name: tokens[name_at],
            open,
            close,
            statements: statements(open, close),
        });
    }
    // Structs holding a `bool` (or a `bool` vector), directly or through another struct.
    let mut tainted: Vec<bool> = vec![false; structs.len()];
    loop {
        let mut changed = false;
        for (i, def) in structs.iter().enumerate() {
            if tainted[i] {
                continue;
            }
            let holds = def.statements.iter().any(|&(ty, _, _)| {
                matches!(tokens[ty], "bool" | "bvec2" | "bvec3" | "bvec4")
                    || structs
                        .iter()
                        .zip(&tainted)
                        .any(|(other, &t)| t && other.name == tokens[ty])
            });
            if holds {
                tainted[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // The buffer blocks that have `bool` members, directly or through a struct.
    let mut blocks: Vec<Block> = Vec::new();
    // Structs a buffer holds, whose `bool` members are rewritten in their definition.
    let mut held: Vec<usize> = Vec::new();
    // Every buffer member name but a refused `bvec`'s: a `.name` use could mean one
    // of these instead of a nested `bool`.
    let mut buffer_declared: Vec<&str> = Vec::new();
    for (i, &t) in tokens.iter().enumerate() {
        if t != "buffer" {
            continue;
        }
        let Some(open) = (i + 1..tokens.len())
            .take_while(|&j| !matches!(tokens[j], ";" | "(" | "}" | "="))
            .find(|&j| tokens[j] == "{")
        else {
            continue;
        };
        let Some(close) = matching(open) else {
            continue;
        };
        let instance = next(close).filter(|&j| is_ident(tokens[j]));
        let mut members = Vec::new();
        for (ty, names, precision) in statements(open, close) {
            let vector = matches!(tokens[ty], "bvec2" | "bvec3" | "bvec4");
            if !vector {
                buffer_declared.extend(names.iter().map(|&j| tokens[j]));
            }
            if tokens[ty] == "bool" || vector {
                for &j in &names {
                    if vector {
                        fail(
                            j,
                            format!(
                                "buffer member `{}`: a `{}` is not supported in a storage buffer",
                                tokens[j], tokens[ty]
                            ),
                        );
                    } else {
                        members.push(Member {
                            type_at: ty,
                            name: tokens[j],
                            precision,
                            nested: false,
                        });
                    }
                }
            } else if let Some(def) = structs
                .iter()
                .zip(&tainted)
                .position(|(def, &t)| t && def.name == tokens[ty])
            {
                // Every struct this one holds, itself included, is held by the buffer.
                let mut queue = vec![def];
                while let Some(d) = queue.pop() {
                    if held.contains(&d) {
                        continue;
                    }
                    held.push(d);
                    for &(member_ty, _, _) in &structs[d].statements {
                        if let Some(inner) = structs
                            .iter()
                            .zip(&tainted)
                            .position(|(def, &t)| t && def.name == tokens[member_ty])
                        {
                            queue.push(inner);
                        }
                    }
                }
                members.push(Member {
                    type_at: ty,
                    name: "",
                    precision: None,
                    nested: true,
                });
            }
        }
        if members.is_empty() {
            continue;
        }
        if instance.is_some_and(|j| next(j).is_some_and(|n| tokens[n] == "[")) {
            for m in members.iter().filter(|m| !m.name.is_empty()) {
                fail(
                    m.type_at,
                    format!(
                        "buffer member `{}`: an instance array of a buffer with `bool` members is not supported",
                        m.name
                    ),
                );
            }
            continue;
        }
        blocks.push(Block {
            open,
            close,
            instance: instance.map(|j| tokens[j]),
            members,
        });
    }
    if blocks.is_empty() {
        return (None, errors);
    }

    // The `bool` members of the structs a buffer holds, rewritten in their definition.
    let mut nested: Vec<Member> = Vec::new();
    for &d in &held {
        for &(ty, ref names, precision) in &structs[d].statements {
            let vector = matches!(tokens[ty], "bvec2" | "bvec3" | "bvec4");
            if tokens[ty] != "bool" && !vector {
                continue;
            }
            for &j in names {
                if vector {
                    fail(
                        j,
                        format!(
                            "buffer member `{}`: a `{}` is not supported in a storage buffer",
                            tokens[j], tokens[ty]
                        ),
                    );
                } else if !nested
                    .iter()
                    .any(|m| m.type_at == ty && m.name == tokens[j])
                {
                    nested.push(Member {
                        type_at: ty,
                        name: tokens[j],
                        precision,
                        nested: true,
                    });
                }
            }
        }
        // A constructor would pass a `bool` where the rewritten member is a `uint`.
        for (i, &t) in tokens.iter().enumerate() {
            if t == structs[d].name
                && next(i).is_some_and(|j| tokens[j] == "(")
                && prev(i).is_none_or(|j| tokens[j] != "struct")
                && let Some(member) = nested.first()
            {
                fail(
                    i,
                    format!(
                        "buffer member `{}`: a constructor of struct `{}` holding it is not \
                         supported in a storage buffer",
                        member.name, structs[d].name
                    ),
                );
            }
        }
    }
    // A `.name` use cannot be told from another struct's member of the same name, or from
    // a buffer member of any type, by tokens alone. In a held struct a `bool` of the name
    // is rewritten the same way, so that alone does not collide.
    for member in &nested {
        let elsewhere = structs.iter().enumerate().any(|(d, def)| {
            def.statements.iter().any(|&(ty, ref names, _)| {
                let rewritten =
                    held.contains(&d) && matches!(tokens[ty], "bool" | "bvec2" | "bvec3" | "bvec4");
                !rewritten && names.iter().any(|&j| tokens[j] == member.name)
            })
        }) || buffer_declared.contains(&member.name);
        if elsewhere {
            fail(
                member.type_at,
                format!(
                    "buffer member `{}` is also declared by another struct or buffer; \
                     rename one of them",
                    member.name
                ),
            );
        }
    }

    // Texts put before and after tokens.
    let mut before: BTreeMap<usize, String> = BTreeMap::new();
    let mut after: BTreeMap<usize, String> = BTreeMap::new();
    let mut retyped: Vec<usize> = Vec::new();
    let mut dropped: Vec<usize> = Vec::new();
    for member in blocks
        .iter()
        .flat_map(|b| &b.members)
        .filter(|m| !m.nested)
        .chain(&nested)
    {
        retyped.push(member.type_at);
        dropped.extend(member.precision);
    }
    // The start of the owner chain before the `.` at `dot`: `a.b[i].c`, `f().c`.
    let chain_start = |dot: usize| -> Option<usize> {
        let matching_rev = |close: usize, open: &str, shut: &str| {
            let mut depth = 1;
            (0..close).rev().find(|&j| {
                if tokens[j] == shut {
                    depth += 1;
                } else if tokens[j] == open {
                    depth -= 1;
                    if depth == 0 {
                        return true;
                    }
                }
                false
            })
        };
        let mut cur = dot;
        loop {
            let p = prev(cur)?;
            match tokens[p] {
                "]" | ")" => {
                    let (open, shut) = if tokens[p] == "]" {
                        ("[", "]")
                    } else {
                        ("(", ")")
                    };
                    let start = matching_rev(p, open, shut)?;
                    match prev(start) {
                        Some(d) if tokens[d] == "." => cur = d,
                        // The indexed or called value's name, unless the group is a
                        // parenthesized value after a statement keyword (`return (x).flag`).
                        Some(o)
                            if is_ident(tokens[o])
                                && !matches!(
                                    tokens[o],
                                    "return"
                                        | "if"
                                        | "else"
                                        | "while"
                                        | "for"
                                        | "do"
                                        | "switch"
                                        | "case"
                                        | "discard"
                                        | "break"
                                        | "continue"
                                ) =>
                        {
                            match prev(o).filter(|&d| tokens[d] == ".") {
                                Some(d) => cur = d,
                                None => return Some(o),
                            }
                        }
                        // Another index or call group before this one:
                        // `inners[0][1].flag`, `f()[0].flag`.
                        Some(q) if matches!(tokens[q], "]" | ")") => cur = start,
                        // A parenthesized value: `(inner).flag`.
                        _ => return Some(start),
                    }
                }
                t if is_ident(t) => match prev(p).filter(|&d| tokens[d] == ".") {
                    Some(d) => cur = d,
                    None => return Some(p),
                },
                _ => return Some(p),
            }
        }
    };
    // The uses of each member: direct members with their block, nested ones on their own.
    let kind = |i: usize| tokens[i];
    let work: Vec<(&Member, Option<&Block>)> = blocks
        .iter()
        .flat_map(|b| {
            b.members
                .iter()
                .filter(|m| !m.nested)
                .map(move |m| (m, Some(b)))
        })
        // Every declaration is retyped, but a `.name` use is rewritten once per name:
        // two held structs may both declare a `bool` of it.
        .chain(
            nested
                .iter()
                .enumerate()
                .filter(|(i, m)| !nested[..*i].iter().any(|other| other.name == m.name))
                .map(|(_, m)| (m, None)),
        )
        .collect();
    for (member, block) in work {
        {
            for (i, &t) in tokens.iter().enumerate() {
                if t != member.name
                    || block.is_some_and(|b| i > b.open && i < b.close)
                    || structs.iter().any(|d| i > d.open && i < d.close)
                {
                    continue;
                }
                // `instance . name`, or the bare name for a block without an instance;
                // a nested member is `.name` on any owner chain.
                let (start, name_at) = match block {
                    None => {
                        let Some(dot) = prev(i).filter(|&d| kind(d) == ".") else {
                            continue;
                        };
                        match chain_start(dot) {
                            Some(start) => (start, i),
                            None => continue,
                        }
                    }
                    Some(block) => match block.instance {
                        Some(instance) => {
                            let dot = prev(i).filter(|&d| kind(d) == ".");
                            let owner = dot.and_then(prev).filter(|&o| kind(o) == instance);
                            match owner {
                                Some(o) => (o, i),
                                None => continue,
                            }
                        }
                        None => {
                            if prev(i).is_some_and(|d| kind(d) == ".") {
                                continue; // Another value's member of the same name.
                            }
                            // A declaration of the same name (a local, a parameter) hides it.
                            if prev(i).is_some_and(|d| {
                                is_ident(kind(d))
                                    && !matches!(
                                        kind(d),
                                        "return"
                                            | "else"
                                            | "case"
                                            | "do"
                                            | "discard"
                                            | "in"
                                            | "out"
                                    )
                            }) {
                                fail(
                                    i,
                                    format!(
                                        "buffer member `{}` is also declared as a local or parameter; \
                                     rename one of them",
                                        member.name
                                    ),
                                );
                                continue;
                            }
                            (i, i)
                        }
                    },
                };
                // The reference ends after its `[...]` groups.
                let mut last = name_at;
                let mut following = next(last);
                while let Some(open) = following.filter(|&j| kind(j) == "[") {
                    match matching(open) {
                        Some(close) => {
                            last = close;
                            following = next(close);
                        }
                        None => break,
                    }
                }
                let op = following.map(kind);
                let adjacent = |j: usize| tokens.get(j + 1).copied();
                match (following, op) {
                    // `ref = value;` as a statement.
                    (Some(eq), Some("=")) if adjacent(eq) != Some("=") => {
                        let statement = prev(start)
                            .is_none_or(|p| matches!(kind(p), ";" | "{" | "}" | ")" | "else"));
                        let mut depth = 0i32;
                        let end = (eq + 1..tokens.len()).find(|&j| {
                            match tokens[j] {
                                "(" | "[" | "{" => depth += 1,
                                ")" | "]" | "}" => depth -= 1,
                                _ => {}
                            }
                            depth < 0 || (depth == 0 && tokens[j] == ";")
                        });
                        match (statement, end) {
                            (true, Some(end)) => {
                                let first = next(eq).unwrap_or(eq + 1);
                                before.entry(first).or_default().push_str("uint(");
                                before.entry(end).or_default().insert(0, ')');
                            }
                            _ => fail(
                                i,
                                format!(
                                    "buffer member `{}` is assigned inside an expression; \
                                     assign it in a statement of its own",
                                    member.name
                                ),
                            ),
                        }
                    }
                    // `ref |= value;` and the like.
                    (Some(op_at), Some("|" | "&" | "^" | "+" | "-" | "*" | "/" | "%"))
                        if adjacent(op_at) == Some("=") =>
                    {
                        fail(
                            i,
                            format!(
                                "buffer member `{}`: `{}=` on a `bool` in a storage buffer is not \
                                 supported; write `{} = {} {} ...;`",
                                member.name,
                                kind(op_at),
                                member.name,
                                member.name,
                                match kind(op_at) {
                                    "|" => "||",
                                    "&" => "&&",
                                    other => other,
                                }
                            ),
                        );
                    }
                    // A read.
                    _ => {
                        before.entry(start).or_default().push('(');
                        after.entry(last).or_default().push_str(" != 0u)");
                    }
                }
            }
        }
    }
    if !errors.is_empty() {
        return (None, errors);
    }
    let mut code = String::with_capacity(pp.code.len() + 32);
    for (i, &t) in tokens.iter().enumerate() {
        if let Some(text) = before.get(&i) {
            code.push_str(text);
        }
        if dropped.contains(&i) {
            // A precision qualifier the retype leaves behind.
        } else if retyped.contains(&i) {
            code.push_str("uint");
        } else {
            code.push_str(t);
        }
        if let Some(text) = after.get(&i) {
            code.push_str(text);
        }
    }
    (Some(Preprocessed { code, ..pp.clone() }), errors)
}

#[cfg(test)]
mod tests {
    use super::rewrite;
    use crate::pack::tests::zip;
    use crate::{Macros, Pack, preprocess};

    /// The rewritten code of a fragment stage, `None` when nothing changes.
    fn code(source: &str) -> Option<String> {
        let pack =
            Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.fsh", source)])).unwrap();
        let stage = preprocess(&pack, "composite.fsh", &Macros::standard());
        let (rewritten, errors) = rewrite(&stage);
        assert!(errors.is_empty(), "{errors:?}");
        rewritten.map(|p| p.code)
    }

    /// The refusal messages for a fragment stage.
    fn errors(source: &str) -> Vec<String> {
        let pack =
            Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.fsh", source)])).unwrap();
        let stage = preprocess(&pack, "composite.fsh", &Macros::standard());
        rewrite(&stage).1.into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn reads_become_comparisons_and_plain_assignments_convert_back() {
        const SOURCE: &str = "#version 430\nlayout(std430, binding = 4) buffer State { mat4 matrix; bool flag; };\n\
             void main() {\n    if (flag) { }\n    flag = !flag && true;\n    bool seen = flag;\n}\n";
        let out = code(SOURCE).unwrap();
        assert!(out.contains("mat4 matrix; uint flag;"), "{out}");
        assert!(out.contains("if ((flag != 0u))"), "{out}");
        assert!(out.contains("flag = uint(!(flag != 0u) && true);"), "{out}");
        assert!(out.contains("bool seen = (flag != 0u);"), "{out}");
        // The rewrite adds no line and takes none: the pack's line numbers stay right.
        let pack =
            Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.fsh", SOURCE)])).unwrap();
        let before = preprocess(&pack, "composite.fsh", &Macros::standard());
        assert_eq!(out.lines().count(), before.code.lines().count());
    }

    #[test]
    fn instances_and_arrays_are_rewritten_where_they_are_read() {
        let out = code(
            "#version 430\nlayout(std430, binding = 4) buffer State { int n; bool flags[4]; bool on; } s;\n\
             void main() {\n    float a = s.on ? 1.0 : 0.0;\n    bool b = s.flags[2] && !s.flags[s.n];\n}\n",
        )
        .unwrap();
        assert!(out.contains("uint flags[4]; uint on;"), "{out}");
        assert!(out.contains("(s.on != 0u) ? 1.0"), "{out}");
        assert!(
            out.contains("(s.flags[2] != 0u) && !(s.flags[s.n] != 0u)"),
            "{out}"
        );
    }

    #[test]
    fn nothing_to_do_without_a_bool_member_and_a_same_named_field_is_left_alone() {
        // No bool in a buffer: nothing to do.
        assert!(
            code(
                "#version 430
layout(std430, binding = 4) buffer B { int n; };
bool flag;
void main() { }
"
            )
            .is_none()
        );
        // Another value's member of the same name is told from the buffer's: its declaration
        // sits in its struct and its uses follow a `.`, so only the buffer's is rewritten.
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[(
                "shaders/composite.fsh",
                "#version 430
struct Light { bool flag; };
layout(std430, binding = 4) buffer B { bool flag; };
                 void main() {
    Light light;
    bool a = light.flag;
}
",
            )]),
        )
        .unwrap();
        let (rewritten, errors) = rewrite(&preprocess(&pack, "composite.fsh", &Macros::standard()));
        assert!(errors.is_empty(), "{errors:?}");
        let out = rewritten.expect("the buffer member is rewritten").code;
        assert!(out.contains("struct Light { bool flag; };"), "{out}");
        assert!(out.contains("buffer B { uint flag; };"), "{out}");
        assert!(out.contains("bool a = light.flag;"), "{out}");
    }

    #[test]
    fn a_non_bool_buffer_member_of_the_same_name_as_a_nested_bool_is_refused() {
        // `state.flag` is the `uint`, `state.inner.flag` the rewritten `bool`: a `.flag`
        // use cannot be told apart by name alone, so this is refused, not rewritten.
        let messages = errors(
            "#version 430\nstruct Inner { bool flag; };\n\
             layout(std430, binding = 4) buffer State { Inner inner; uint flag; } state;\n\
             void main() { float a = float(state.flag); bool b = state.inner.flag; }\n",
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("`flag` is also declared")),
            "{messages:?}"
        );
    }

    #[test]
    fn two_held_structs_with_a_bool_of_the_same_name_rewrite_each_use_once() {
        let out = code(
            "#version 430\nstruct A { bool flag; };\nstruct B { bool flag; };\n\
             layout(std430, binding = 4) buffer State { A a; B b; } state;\n\
             void main() { bool x = state.a.flag; bool y = state.b.flag; }\n",
        )
        .unwrap();
        assert_eq!(out.matches("uint flag;").count(), 2, "{out}");
        assert!(out.contains("(state.a.flag != 0u)"), "{out}");
        assert!(out.contains("(state.b.flag != 0u)"), "{out}");
        assert!(!out.contains("!= 0u) != 0u"), "{out}");
    }

    #[test]
    fn a_multidimensional_struct_array_member_is_rewritten_whole() {
        let out = code(
            "#version 430\nstruct Inner { bool flag; };\n\
             layout(std430, binding = 4) buffer State { Inner inners[2][2]; };\n\
             void main() { bool b = inners[0][1].flag; }\n",
        )
        .unwrap();
        assert!(out.contains("(inners[0][1].flag != 0u)"), "{out}");
    }

    #[test]
    fn a_parenthesized_owner_after_return_is_not_a_call() {
        let out = code(
            "#version 430\nstruct Inner { bool flag; };\n\
             layout(std430, binding = 4) buffer State { Inner inner; };\n\
             bool f() { return (inner).flag; }\n",
        )
        .unwrap();
        assert!(out.contains("return ((inner).flag != 0u);"), "{out}");
    }
}
