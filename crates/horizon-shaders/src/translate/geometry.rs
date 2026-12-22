//! A program with a geometry stage (`shadow.gsh`), which wgpu lacks: its vertex, geometry and
//! fragment stages become one vertex stage and the fragment stage. The game draws its triangles
//! without an index buffer, three vertices each, and one instance per triangle the geometry stage
//! can emit: vertex invocation `v` of instance `t` stands for corner `v % 3` of the stage's
//! triangle `t`. It reads its input triangle's three vertices itself (`GeometryInputs::index`,
//! `pull`), runs the pack's vertex stage on each, then the geometry stage, keeping the corner it
//! stands for; a corner the stage does not emit is degenerate.
//!
//! The geometry stage runs once per output corner; the image and buffer writes it makes as
//! statements run in one of them only (`hz_primary`).

use std::collections::BTreeSet;
use std::fmt::Write;

use super::array_constructors::matching;
use super::scan::{QUALIFIERS, STORAGE, significant};
use super::{Error, GbuffersInputs, Program, Target};
use crate::Preprocessed;
use crate::macros::lex;

/// How a geometry program's vertex invocations reach their triangle's vertices.
#[derive(Clone, Debug, Default)]
pub struct GeometryInputs {
    /// The game's vertex inputs, as `GbuffersInputs`; their `layout(location = n) in`
    /// declarations become plain globals the pull sets.
    pub inputs: GbuffersInputs,
    /// GLSL statements that set the vertex inputs from vertex `hz_vertex_index` (a `uint`).
    pub pull: String,
    /// The vertex of the `@`th corner of the draw (a `uint` expression, `hz_indices[@]`).
    pub index: String,
}

/// Translates `vertex`, `geometry` and `fragment` (a shadow program): the program, and how many
/// triangles the geometry stage can emit (the instances to draw).
pub fn translate_geometry(
    vertex: &Preprocessed,
    geometry: &Preprocessed,
    fragment: &Preprocessed,
    inputs: &GeometryInputs,
) -> Result<(Program, u32), Vec<Error>> {
    let (combined, triangles) = combine(vertex, geometry, inputs)?;
    let mut gbuffers = inputs.inputs.clone();
    gbuffers.declarations = gbuffers
        .declarations
        .lines()
        .map(|l| match l.find(") in ") {
            Some(at) if l.starts_with("layout(location") => &l[at + 5..],
            _ => l,
        })
        .fold(String::new(), |s, l| s + l + "\n");
    // The pack's vertex stage reads its inputs in our loop, not in `main`.
    gbuffers.body = String::new();
    // The vertex's place isn't the fragment's through a geometry stage.
    gbuffers.water_patches = false;
    gbuffers.attributes = Vec::new();
    // `combine()` already clipped wrong-part quads before running the pack's vertex/geometry
    // stages, and populated `hz_cutout` / `hz_init_part_ref()` inside its vertex pull loop.
    // Empty `solid` tells `translate()` to defer vertex global initializers into
    // `hz_init_part_ref()` so they run after the part check and `hz_cutout` setup.
    if let Some((solid, _)) = &mut gbuffers.part_clip {
        solid.clear();
    }
    if let Some(parts) = &mut gbuffers.parts {
        parts.solid.clear();
    }
    let program = super::translate(&combined, fragment, Target::Buffers, Some(&gbuffers), true)?;
    Ok((program, triangles))
}

/// A global statement's tokens and what it declares.
struct Statement {
    range: std::ops::Range<usize>,
    kind: Kind,
}

enum Kind {
    /// `in`, `out`, `attribute`, `varying`: storage, names and types (with array suffixes).
    Interface(&'static str, Vec<(String, String)>),
    /// `layout(...) in;` or `out;` without a variable.
    Layout(&'static str),
    Buffer(String),
    Uniform,
    /// Functions, variables, structs: the names it defines.
    Defines(Vec<String>),
}

fn statements(tokens: &[&str]) -> Vec<Statement> {
    let mut out = Vec::new();
    let (mut start, mut parens) = (0, 0usize);
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            "(" => parens += 1,
            ")" => parens = parens.saturating_sub(1),
            "{" if parens == 0 => {
                // A function body, a struct or a block: to its matching `}` (and `;`).
                let mut d = 0;
                let mut j = i;
                while j < tokens.len() {
                    match tokens[j] {
                        "{" => d += 1,
                        "}" => {
                            d -= 1;
                            if d == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let mut end = j + 1;
                let head: Vec<&str> = tokens[start..i]
                    .iter()
                    .copied()
                    .filter(|t| significant(t))
                    .collect();
                // `struct S { } ;`, `buffer B { } name;`: to the `;`.
                if !head.contains(&"(") || head.contains(&"buffer") {
                    while end < tokens.len() && tokens[end] != ";" {
                        end += 1;
                    }
                    end += 1;
                }
                out.push(classify(tokens, start..end.min(tokens.len())));
                start = end.min(tokens.len());
                i = start;
                continue;
            }
            ";" if parens == 0 => {
                out.push(classify(tokens, start..i + 1));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn classify(tokens: &[&str], range: std::ops::Range<usize>) -> Statement {
    let words: Vec<&str> = tokens[range.clone()]
        .iter()
        .copied()
        .filter(|t| significant(t))
        .collect();
    // A storage word before any `(` but a leading `layout(...)`'s: in a function's parameters
    // `in` and `out` are qualifiers.
    let skip = if words.first() == Some(&"layout") {
        words.iter().position(|w| *w == ")").map_or(0, |p| p + 1)
    } else {
        0
    };
    let head = match words[skip..].iter().position(|w| *w == "(") {
        Some(p) => &words[skip..skip + p],
        None => &words[skip..],
    };
    let storage = ["in", "out", "attribute", "varying"]
        .into_iter()
        .find(|s| head.contains(s));
    let kind = if let Some(p) = words.iter().position(|w| *w == "buffer") {
        Kind::Buffer(words.get(p + 1).map_or(String::new(), |s| s.to_string()))
    } else if words.contains(&"uniform") {
        Kind::Uniform
    } else if let Some(storage) = storage {
        // Skip `layout(...)`, then qualifiers, then the type and the declarators.
        let mut k = 0;
        if words.first() == Some(&"layout") {
            while k < words.len() && words[k] != ")" {
                k += 1;
            }
            k += 1;
        }
        // Every qualifier the translator knows (`sample`, `precise`...), in any order (GLSL
        // 4.60, 4.12): one it missed would be taken for the type, and the type for a name.
        while k < words.len() && (STORAGE.contains(&words[k]) || QUALIFIERS.contains(&words[k])) {
            k += 1;
        }
        match words.get(k) {
            None | Some(&";") => Kind::Layout(storage),
            Some(ty) => {
                let mut vars = Vec::new();
                let mut j = k + 1;
                while j < words.len() && words[j] != ";" {
                    let name = words[j].to_owned();
                    let mut array = String::new();
                    j += 1;
                    while j < words.len() && !matches!(words[j], "," | ";") {
                        array.push_str(words[j]);
                        j += 1;
                    }
                    j += 1;
                    vars.push((name, format!("{ty}{array}")));
                }
                Kind::Interface(storage, vars)
            }
        }
    } else {
        let mut names = Vec::new();
        let first = words.iter().position(|w| matches!(*w, "(" | "="));
        if let Some(p) = words.iter().position(|w| *w == "struct") {
            names.extend(words.get(p + 1).map(|s| s.to_string()));
        } else if let Some(p) = first.filter(|&p| words[p] == "(") {
            // A function.
            names.extend(p.checked_sub(1).map(|n| words[n].to_owned()));
        } else {
            // Variables: the last identifier before each declarator's `=` or end.
            let (mut depth, mut last, mut init) = (0, None, false);
            for w in &words {
                match *w {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    "=" if depth == 0 => {
                        names.extend(last.take());
                        init = true;
                    }
                    "," | ";" if depth == 0 => {
                        if !init {
                            names.extend(last.take());
                        }
                        (last, init) = (None, false);
                    }
                    w if depth == 0 && !init && super::scan::is_ident(w) => {
                        last = Some(w.to_owned())
                    }
                    _ => {}
                }
            }
        }
        names.dedup();
        Kind::Defines(names)
    };
    Statement { range, kind }
}

/// The combined vertex stage's source, and the triangles the geometry stage can emit.
fn combine(
    vertex: &Preprocessed,
    geometry: &Preprocessed,
    inputs: &GeometryInputs,
) -> Result<(Preprocessed, u32), Vec<Error>> {
    let error = |message: String| {
        vec![Error {
            file: geometry.files.first().cloned().unwrap_or_default(),
            line: 0,
            message,
        }]
    };
    // Combining extends each stage's origins line by line: a stage whose code and origins
    // already disagree would shift every later line's authored place. Refuse it where it
    // stands instead of padding or truncating the origins to fit.
    for (stage, name) in [(vertex, "vertex"), (geometry, "geometry")] {
        if let Some(message) = stage.line_error() {
            return Err(vec![Error {
                file: stage.files.first().cloned().unwrap_or_default(),
                line: stage.lines.first().map_or(1, |o| o.line),
                message: format!("the {name} stage {message}"),
            }]);
        }
    }
    // Interface blocks first become plain varyings (`interface_blocks`), the vertex stage's
    // `out` block and the geometry stage's `in` array alike: what follows reads declarations
    // of one type each. The geometry stage's input blocks read as `hz_in_<block>_<member>`,
    // apart from its output blocks, which may have the same names.
    let gs_code = super::interface_blocks::flatten_as(&geometry.code, "in_");
    let vs_code = super::interface_blocks::flatten(&vertex.code);
    let gs_tokens = lex(gs_code.as_deref().unwrap_or(&geometry.code));
    // Keep field declarations and references indexed against the same tokens we rename.
    let stage = super::Stage::scan_code(
        vertex,
        naga::ShaderStage::Vertex,
        vs_code.as_deref().unwrap_or(&vertex.code),
    );
    let attributes = inputs.inputs.vertex_attributes(&stage);
    let vs_tokens = &stage.tokens;
    let gs = statements(&gs_tokens);
    let vs = statements(vs_tokens);

    // The geometry stage's interface.
    let mut gs_ins: Vec<(String, String)> = Vec::new();
    let mut gs_outs: Vec<(String, String)> = Vec::new();
    let mut gs_buffers = BTreeSet::new();
    let mut max_vertices = None;
    let mut gs_text: Vec<String> = gs_tokens.iter().map(|t| t.to_string()).collect();
    for s in &gs {
        // An interface block flattening could not take apart (its instance is used whole, or
        // a member is itself a block) still has braces: leave it exactly as authored, so the
        // compiler's error for it points at the pack's lines, not at a declaration we made up
        // from its misread members at line 0.
        let block = contains_brace(&gs_tokens, s.range.clone());
        match &s.kind {
            Kind::Interface("in", vars) if !block => {
                // The input primitive is a triangle: `in vec3 v[]` has three elements.
                let vars: Vec<(String, String)> = vars
                    .iter()
                    .map(|(n, ty)| (n.clone(), ty.replace("[]", "[3]")))
                    .collect();
                gs_ins.extend(vars.iter().cloned());
                // One declaration per name (naga types `T a[3], b[3]`'s second wrong).
                let decls: String = vars
                    .iter()
                    .map(|(n, ty)| {
                        let (base, array) = split_type(ty);
                        format!("{base} {n}{array}; ")
                    })
                    .collect();
                blank(&mut gs_text, s.range.clone());
                gs_text[s.range.start] = decls + &gs_text[s.range.start];
            }
            Kind::Interface("out", vars) if !block => gs_outs.extend(vars.iter().cloned()),
            Kind::Layout(storage) => {
                if *storage == "out" {
                    let words: Vec<&str> = gs_tokens[s.range.clone()]
                        .iter()
                        .copied()
                        .filter(|t| significant(t))
                        .collect();
                    if let Some(p) = words.iter().position(|w| *w == "max_vertices") {
                        max_vertices = words.get(p + 2).and_then(|n| n.parse::<u32>().ok());
                    }
                }
                blank(&mut gs_text, s.range.clone());
            }
            Kind::Buffer(name) => _ = gs_buffers.insert(name.clone()),
            _ => {}
        }
    }
    let Some(max_vertices) = max_vertices else {
        return Err(error("the geometry stage has no `max_vertices`".into()));
    };
    for (i, t) in gs_tokens.iter().enumerate() {
        let prev = (0..i).rev().find(|&j| significant(gs_tokens[j]));
        let next = (i + 1..gs_tokens.len()).find(|&j| significant(gs_tokens[j]));
        let called = next.is_some_and(|j| gs_tokens[j] == "(");
        match *t {
            "EmitVertex" if called => gs_text[i] = "hz_emit".into(),
            "EndPrimitive" if called => gs_text[i] = "hz_end".into(),
            "gl_in" => gs_text[i] = "hz_gl_in".into(),
            "gl_Position" if prev.is_some_and(|j| gs_tokens[j] == ".") => gs_text[i] = "p".into(),
            "main" if called => gs_text[i] = "hz_gs_main".into(),
            _ => {}
        }
    }

    // The vertex stage: its globals renamed, its outputs plain globals, its buffer blocks the
    // geometry stage's.
    let mut defined: BTreeSet<String> = BTreeSet::new();
    let mut vs_outs: Vec<(String, String)> = Vec::new();
    let mut vs_attributes: Vec<(String, String)> = Vec::new();
    let mut vs_text: Vec<String> = vs_tokens.iter().map(|t| t.to_string()).collect();
    for s in &vs {
        // As in the geometry stage: an unflattened block with braces stays as authored.
        let block = contains_brace(vs_tokens, s.range.clone());
        match &s.kind {
            Kind::Defines(names) => defined.extend(names.iter().cloned()),
            Kind::Interface("out" | "varying", vars) if !block => {
                // Declared again, renamed, in our head.
                vs_outs.extend(vars.iter().cloned());
                blank(&mut vs_text, s.range.clone());
            }
            Kind::Interface("in" | "attribute", vars) if !block => {
                vs_attributes.extend(vars.iter().cloned());
                strip_storage(&mut vs_text, vs_tokens, s.range.clone());
            }
            Kind::Buffer(name) if gs_buffers.contains(name) => blank(&mut vs_text, s.range.clone()),
            Kind::Layout(_) => blank(&mut vs_text, s.range.clone()),
            _ => {}
        }
    }
    let renamed: BTreeSet<&str> = defined
        .iter()
        .map(String::as_str)
        .chain(vs_outs.iter().map(|(n, _)| n.as_str()))
        .collect();
    for (i, t) in vs_tokens.iter().enumerate() {
        if vs_text[i] != *t {
            continue;
        }
        let prev = (0..i).rev().find(|&j| significant(vs_tokens[j]));
        if prev.is_some_and(|j| vs_tokens[j] == ".") {
            continue;
        }
        if *t == "gl_Position" {
            vs_text[i] = "hz_vs_Position".into();
        } else if matches!(*t, "gl_VertexID" | "gl_VertexIndex") {
            // The vertex the pack's vertex stage runs for, not this invocation.
            vs_text[i] = "hz_vs_vertex".into();
        } else if matches!(*t, "gl_InstanceID" | "gl_InstanceIndex") {
            // The game draws terrain uninstanced; this invocation's instance is a triangle.
            vs_text[i] = "0".into();
        } else if renamed.contains(t)
            || (attributes.implicit.iter().any(|a| a.0 == *t) && stage.attribute_reference(i))
        {
            vs_text[i] = format!("hz_vs_{t}");
        }
    }

    once(&mut gs_text, &gs_tokens);
    once(&mut vs_text, vs_tokens);

    // Ours: before the geometry stage, its emission; after the vertex stage, `main`.
    let mut head = String::from(
        "void hz_emit(); void hz_end(); struct hz_PerVertex { vec4 p; }; hz_PerVertex hz_gl_in[3];\n\
         int hz_n; int hz_strip; int hz_tri; int hz_want_tri; int hz_want_corner; bool hz_found; bool hz_primary;\n\
         vec4 hz_ring_Position[3]; vec4 hz_res_Position; vec4 hz_vs_Position; int hz_vs_vertex;\n",
    );
    // The combined stage has no vertex attributes left for `translate` to inspect.
    for matrix in attributes.previous_matrices {
        writeln!(head, "uniform mat4 {matrix};").unwrap();
    }
    for (name, ty, _) in &attributes.implicit {
        writeln!(head, "{ty} hz_vs_{name};").unwrap();
    }
    for (name, ty) in &vs_outs {
        let (base, array) = split_type(ty);
        writeln!(head, "{base} hz_vs_{name}{array};").unwrap();
    }
    let mut emit = String::from(
        "void hz_emit() {\n    int hz_s = hz_n % 3;\n    hz_ring_Position[hz_s] = gl_Position;\n",
    );
    let mut take = String::from("        hz_res_Position = hz_ring_Position[hz_r];\n");
    let mut result = String::from("    gl_Position = hz_found ? hz_res_Position : vec4(0.0);\n");
    for (name, ty) in &gs_outs {
        let (base, array) = split_type(ty);
        if !array.is_empty() {
            return Err(error(format!(
                "`{name}`: array outputs of a geometry stage are not supported yet"
            )));
        }
        writeln!(head, "{base} hz_ring_{name}[3]; {base} hz_res_{name};").unwrap();
        writeln!(emit, "    hz_ring_{name}[hz_s] = {name};").unwrap();
        writeln!(take, "        hz_res_{name} = hz_ring_{name}[hz_r];").unwrap();
        writeln!(result, "    {name} = hz_res_{name};").unwrap();
    }
    write!(
        emit,
        "    hz_n++;\n    hz_strip++;\n    if (hz_strip >= 3) {{\n        if (hz_tri == hz_want_tri) {{\n            \
         int hz_k = hz_want_corner;\n            if (((hz_strip - 3) & 1) == 1 && hz_k < 2) {{ hz_k = 1 - hz_k; }}\n            \
         int hz_r = (hz_n - 3 + hz_k) % 3;\n{take}            hz_found = true;\n        }}\n        hz_tri++;\n    }}\n}}\n\
         void hz_end() {{ hz_strip = 0; }}\n"
    )
    .unwrap();
    let body = inputs
        .inputs
        .body
        .replace("gl_VertexIndex", "hz_vertex_index");
    let mut main = String::from(
        "void main() {\n    uint hz_v = uint(gl_VertexIndex);\n    uint hz_first = hz_v / 3u * 3u;\n    \
         hz_want_corner = int(hz_v % 3u);\n    hz_want_tri = int(gl_InstanceIndex);\n    \
         hz_primary = hz_want_tri == 0 && hz_want_corner == 0;\n    \
         for (int hz_i = 0; hz_i < 3; hz_i++) {\n",
    );
    writeln!(
        main,
        "        uint hz_vertex_index = {};",
        inputs.index.replace('@', "hz_first + uint(hz_i)")
    )
    .unwrap();
    main.push_str("        hz_vs_vertex = int(hz_vertex_index);\n");
    main.push_str(&inputs.pull);
    main.push_str(&body);
    let mut geo_init = false;
    if let Some((solid, want_solid)) = &inputs.inputs.part_clip {
        writeln!(
            main,
            "        if (hz_i == 0) {{ if (({solid}) != {want_solid}) {{ gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }} }}"
        )
        .unwrap();
        geo_init = true;
    }
    if let Some(parts) = &inputs.inputs.parts
        && inputs.inputs.alpha_test != parts.cutout_alpha_test
    {
        writeln!(
            main,
            "        if (hz_i == 0) {{ hz_cutout = ({}) ? 0u : 1u; }}",
            parts.solid
        )
        .unwrap();
        geo_init = true;
    }
    if geo_init {
        main.push_str("        if (hz_i == 0) { hz_init_part_ref(); }\n");
    }
    for (name, ty, value) in &attributes.implicit {
        writeln!(main, "        hz_vs_{name} = {ty}({value});").unwrap();
    }
    for (name, ty) in &vs_attributes {
        let value = inputs.inputs.attribute_value(name);
        writeln!(main, "        {name} = {ty}({value});").unwrap();
    }
    main.push_str("        hz_vs_main();\n");
    for (name, _) in &vs_outs {
        let block = name.strip_prefix("hz_").map(|m| format!("hz_in_{m}"));
        if let Some((input, _)) = gs_ins
            .iter()
            .find(|(n, _)| n == name || Some(n) == block.as_ref())
        {
            writeln!(main, "        {input}[hz_i] = hz_vs_{name};").unwrap();
        }
    }
    main.push_str("        hz_gl_in[hz_i].p = hz_vs_Position;\n    }\n    hz_gs_main();\n");
    main.push_str(&result);
    main.push_str("}\n");

    // The source, lines mapped: ours (no file), the geometry stage, ours, the vertex stage, ours.
    let mut out = Preprocessed {
        version: geometry.version.clone().or(vertex.version.clone()),
        files: geometry.files.clone(),
        ..Default::default()
    };
    let offset = out.files.len() as u16;
    out.files.extend(vertex.files.iter().cloned());
    let mut code = String::new();
    let ours = |code: &mut String, lines: &mut Vec<crate::Origin>, text: &str| {
        for l in text.lines() {
            code.push_str(l);
            code.push('\n');
            lines.push(crate::Origin::default());
        }
    };
    ours(&mut code, &mut out.lines, &head);
    code.push_str(&gs_text.concat());
    code.push('\n');
    out.lines.extend(geometry.lines.iter().copied());
    ours(&mut code, &mut out.lines, &emit);
    code.push_str(&vs_text.concat());
    code.push('\n');
    out.lines.extend(vertex.lines.iter().map(|o| crate::Origin {
        file: o.file + offset,
        line: o.line,
    }));
    ours(&mut code, &mut out.lines, &main);
    out.code = code.trim_end_matches('\n').to_owned();
    // The segments above are built to keep every line: ours adds one origin per line it
    // writes, and each stage segment keeps its lines. A disagreement is a bug in this
    // folding, not a cue to trim or pad the origins until they fit.
    if let Some(message) = out.line_error() {
        return Err(error(format!(
            "combining the stages failed internally: {message}"
        )));
    }
    // A strip of n vertices is n - 2 triangles: at most `max_vertices - 2`, whichever of the
    // stage's paths runs, and no more than its loops when each draws one strip of three
    // (`emission_loops`). An instance past the triangles the stage emits would draw nothing and
    // skip the image and atomic writes (`hz_primary` is in the first one); its other stores
    // repeat the first instance's. Yet it runs the whole stage.
    let strip = max_vertices.saturating_sub(2);
    let triangles = emission_loops(&gs_tokens)
        .map_or(strip, |loops| loops.min(strip))
        .max(1);
    Ok((out, triangles))
}

/// The most triangles the geometry stage can emit when its strips are three vertices each:
/// every `EmitVertex()` is in `main`, in a loop `for (int i = 0; i < 3; i++)` (its innermost
/// loop) that emits once an iteration, never sets `i`, is in no other loop and is followed by
/// `EndPrimitive();` or the end of `main`. Such a loop runs at most once and draws a strip of at
/// most three vertices, one triangle, whatever `max_vertices` allows. `None` for a stage of
/// another shape.
fn emission_loops(tokens: &[&str]) -> Option<u32> {
    let t: Vec<&str> = tokens.iter().copied().filter(|t| significant(t)).collect();
    let at = |i: usize| t.get(i).copied().unwrap_or("");
    // `void main()` or `void main(void)`: the brace of its body.
    let open = (1..t.len()).find_map(|i| {
        let shut = if at(i + 2) == "void" { i + 3 } else { i + 2 };
        (t[i] == "main"
            && t[i - 1] == "void"
            && at(i + 1) == "("
            && at(shut) == ")"
            && at(shut + 1) == "{")
            .then_some(shut + 1)
    })?;
    let close = matching(&t, open)?;
    let emits: Vec<usize> = (0..t.len()).filter(|&i| t[i] == "EmitVertex").collect();
    if emits
        .iter()
        .any(|&e| e <= open || e >= close || at(e + 1) != "(")
    {
        return None;
    }
    // The loops of `main`: their keyword, their body's first and last tokens, and the variable
    // of one counting 0, 1, 2.
    let mut loops: Vec<(usize, usize, usize, Option<&str>)> = Vec::new();
    let mut tails = Vec::new();
    for (i, &word) in t.iter().enumerate().take(close).skip(open + 1) {
        match word {
            "do" => {
                if at(i + 1) != "{" {
                    return None;
                }
                let last = matching(&t, i + 1)?;
                // The `while` after the body starts no loop of its own.
                tails.push(last + 1);
                loops.push((i, i + 1, last, None));
            }
            "for" | "while" if !tails.contains(&i) => {
                if at(i + 1) != "(" {
                    return None;
                }
                let shut = matching(&t, i + 1)?;
                let (first, last) = statement(&t, shut + 1)?;
                let var = if word == "for" {
                    counter(&t[i + 2..shut])
                } else {
                    None
                };
                loops.push((i, first, last, var));
            }
            _ => {}
        }
    }
    let mut counted = Vec::new();
    for &e in &emits {
        // The innermost loop around the call, which must hold it in its body.
        let k = (loops.iter()).rposition(|&(start, _, last, _)| start < e && e <= last)?;
        let (start, first, last, var) = loops[k];
        let v = var.filter(|_| first <= e)?;
        let once = emits
            .iter()
            .filter(|&&f| (first..=last).contains(&f))
            .count()
            == 1;
        let nested = (loops.iter()).any(|&(s, _, l, _)| s < start && start <= l);
        let ended = last + 1 == close
            || t.get(last + 1..last + 5) == Some(&["EndPrimitive", "(", ")", ";"][..]);
        if !once || nested || !ended || sets(&t[first..=last], v) {
            return None;
        }
        if !counted.contains(&start) {
            counted.push(start);
        }
    }
    Some(counted.len() as u32)
}

/// The first and last tokens of the statement at `t[at]`: a block, or a statement up to its `;`
/// with no block or control flow of its own.
fn statement(t: &[&str], at: usize) -> Option<(usize, usize)> {
    if *t.get(at)? == "{" {
        return Some((at, matching(t, at)?));
    }
    let mut depth = 0usize;
    for (j, &token) in t.iter().enumerate().skip(at) {
        match token {
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.checked_sub(1)?,
            "{" | "}" | "for" | "while" | "do" | "if" | "else" | "switch" => return None,
            ";" if depth == 0 => return Some((at, j)),
            _ => {}
        }
    }
    None
}

/// The variable of a loop header `int i = 0; i < 3; i++` (or `i <= 2`, `i != 3`, `++i`,
/// `i += 1`): three iterations, unless the body sets it.
fn counter<'a>(header: &[&'a str]) -> Option<&'a str> {
    let parts: Vec<&[&'a str]> = header.split(|t| *t == ";").collect();
    let [init, test, step] = parts[..] else {
        return None;
    };
    let ["int", v, "=", "0"] = *init else {
        return None;
    };
    let counts = matches!(*test, [w, "<", "3"] | [w, "<", "=", "2"] | [w, "!", "=", "3"] if w == v);
    let steps = matches!(*step, [w, "+", "+"] | ["+", "+", w] | [w, "+", "=", "1"] if w == v);
    (counts && steps && super::scan::is_ident(v)).then_some(v)
}

/// Whether `body` may set variable `v`: an assignment, `++` or `--`, a swizzle of it (`v.x = 0`
/// sets `v`), or `v` passed alone to a function, which may take it as an `out` parameter.
fn sets(body: &[&str], v: &str) -> bool {
    let at = |i: Option<usize>| i.and_then(|i| body.get(i)).copied().unwrap_or("");
    (0..body.len()).any(|j| {
        let [p2, p1] = [j.checked_sub(2), j.checked_sub(1)].map(at);
        let [n1, n2, n3] = [j + 1, j + 2, j + 3].map(|k| at(Some(k)));
        body[j] == v
            && p1 != "."
            && ((n1 == "=" && n2 != "=")
                || (matches!(n1, "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^") && n2 == "=")
                || (matches!(n1, "<" | ">") && n2 == n1 && n3 == "=")
                || (matches!(n1, "+" | "-") && n2 == n1)
                || (matches!(p1, "+" | "-") && p2 == p1)
                || n1 == "."
                || (matches!(p1, "(" | ",") && matches!(n1, ")" | ",")))
    })
}

/// Functions whose calls write memory other invocations see.
fn writes(name: &str) -> bool {
    name == "imageStore" || name.starts_with("imageAtomic") || name.starts_with("atomic")
}

/// Calls that write images or buffers run for one invocation of a triangle only: as statements,
/// `if (!hz_primary) {} else imageStore(...)`; in an expression the others read the value instead,
/// `(hz_primary ? imageAtomicOr(i, p, v) : imageLoad(i, p).x)`, `(hz_primary ? atomicAdd(m, v) : m)`.
fn once(text: &mut [String], tokens: &[&str]) {
    for (i, &t) in tokens.iter().enumerate() {
        let open = (i + 1..tokens.len()).find(|&j| significant(tokens[j]));
        let Some(open) = open.filter(|&j| tokens[j] == "(") else {
            continue;
        };
        if !writes(t) || text[i] != t {
            continue;
        }
        let prev = (0..i).rev().find(|&j| significant(tokens[j]));
        if prev.is_none_or(|j| matches!(tokens[j], ";" | "{" | "}" | ")" | "else")) {
            // A whole if/else, so that an `else` after the statement stays the pack's.
            text[i] = format!("if (!hz_primary) {{}} else {t}");
            continue;
        }
        // The call's arguments, at its top-level commas.
        let (mut depth, mut args, mut from, mut close) = (0, Vec::new(), open + 1, None);
        for (j, &u) in tokens.iter().enumerate().skip(open) {
            match u {
                "(" | "[" => depth += 1,
                ")" | "]" if depth == 1 && u == ")" => {
                    args.push(tokens[from..j].concat());
                    close = Some(j);
                    break;
                }
                ")" | "]" => depth -= 1,
                "," if depth == 1 => {
                    args.push(tokens[from..j].concat());
                    from = j + 1;
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        // The arguments stay where they were written, new lines and all; the copy made here
        // must not add lines of its own, or every later line's origin shifts.
        let read = if t.starts_with("imageAtomic") && args.len() >= 2 {
            format!("imageLoad({}, {}).x", args[0], args[1])
        } else if t.starts_with("atomic") && !args.is_empty() {
            format!("({})", args[0])
        } else {
            continue;
        }
        .replace('\n', " ");
        text[i] = format!("(hz_primary ? {t}");
        text[close] = format!(") : {read})");
    }
}

/// `vec3[2]` or `vec3` → (`vec3`, `[2]`).
fn split_type(ty: &str) -> (&str, &str) {
    match ty.find('[') {
        Some(at) => (&ty[..at], &ty[at..]),
        None => (ty, ""),
    }
}

/// Whether a statement's tokens contain a `{`: an interface block, not a plain varying.
fn contains_brace(tokens: &[&str], range: std::ops::Range<usize>) -> bool {
    tokens[range].contains(&"{")
}

/// Blanks a statement, keeping its new lines.
fn blank(text: &mut [String], range: std::ops::Range<usize>) {
    for t in &mut text[range] {
        *t = t.chars().filter(|&c| c == '\n').collect();
    }
}

/// Removes a declaration's `layout(...)`, storage and interpolation words: a plain global.
fn strip_storage(text: &mut [String], tokens: &[&str], range: std::ops::Range<usize>) {
    let mut in_layout = false;
    for i in range {
        match tokens[i] {
            "layout" => in_layout = true,
            ")" if in_layout => {
                in_layout = false;
                text[i] = " ".into();
                continue;
            }
            _ => {}
        }
        if in_layout
            || matches!(
                tokens[i],
                "in" | "out"
                    | "attribute"
                    | "varying"
                    | "flat"
                    | "smooth"
                    | "noperspective"
                    | "centroid"
                    | "invariant"
            )
        {
            // Every line break of the removed text stays, however many a layout spanned.
            let kept: String = tokens[i].chars().filter(|&c| c == '\n').collect();
            text[i] = if kept.is_empty() { " ".into() } else { kept };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::zip;
    use crate::{Macros, Pack, preprocess};

    fn inputs() -> GeometryInputs {
        GeometryInputs {
            inputs: GbuffersInputs {
                declarations: "layout(set = 3, binding = 1) readonly buffer HzVertices { uint hz_vertices[]; };\n\
                               layout(location = 0) in vec3 hz_v_pos;"
                    .into(),
                body: "    hz_Vertex = vec4(hz_v_pos, 1.0);\n    hz_Color = vec4(1.0);\n".into(),
                ..Default::default()
            },
            pull: "        hz_v_pos = uintBitsToFloat(uvec3(hz_vertices[hz_vertex_index * 3u], \
                   hz_vertices[hz_vertex_index * 3u + 1u], hz_vertices[hz_vertex_index * 3u + 2u]));\n"
                .into(),
            index: "uint(@)".into(),
        }
    }

    /// The preprocessed `vsh`, `gsh` and `fsh` of one pack.
    fn stages(vsh: &str, gsh: &str, fsh: &str) -> (Preprocessed, Preprocessed, Preprocessed) {
        let pack = Pack::from_zip_bytes(
            "P.zip",
            zip(&[
                ("shaders/shadow.vsh", vsh),
                ("shaders/shadow.gsh", gsh),
                ("shaders/shadow.fsh", fsh),
            ]),
        )
        .unwrap();
        let pp = |file: &str| preprocess(&pack, file, &Macros::standard());
        (pp("shadow.vsh"), pp("shadow.gsh"), pp("shadow.fsh"))
    }

    /// `vsh`, `gsh` and `fsh` (a pack's shadow program) folded and translated.
    fn fold(vsh: &str, gsh: &str, fsh: &str) -> Result<(Program, u32), Vec<Error>> {
        let (vertex, geometry, fragment) = stages(vsh, gsh, fsh);
        translate_geometry(&vertex, &geometry, &fragment, &inputs())
    }

    #[test]
    fn pulled_attributes_coexist_with_fields_of_the_same_name() {
        let mut inputs = inputs();
        inputs.inputs.attributes = vec![
            ("vaPosition", "vec3", "hz_Vertex.xyz"),
            ("at_velocity", "vec3", "gbufferPreviousModelView[3].xyz"),
        ];
        for fields in [
            "struct S { float vaPosition; float at_velocity; }; S s = S(1.0, 0.5);",
            "layout(std430, binding=0) readonly buffer B { float vaPosition; float at_velocity; } s;",
        ] {
            let (vertex, geometry, fragment) = stages(
                &format!(
                    "#version 430\n{fields}\nvoid main() {{\n\
                     gl_Position = vec4(vaPosition * s.vaPosition, s.at_velocity); }}\n"
                ),
                "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices=3) out;\n\
                 void main() { for (int i=0; i<3; ++i) { gl_Position = gl_in[i].gl_Position;\n\
                 EmitVertex(); } EndPrimitive(); }\n",
                "#version 430\nout vec4 c; void main() { c = vec4(1.0); }\n",
            );
            let (p, _) = translate_geometry(&vertex, &geometry, &fragment, &inputs).unwrap();
            assert!(
                !p.interface
                    .uniforms
                    .iter()
                    .any(|u| u.name == "gbufferPreviousModelView"),
                "{fields}"
            );
        }
    }

    #[test]
    fn pulled_vertices_read_game_attributes_in_the_vertex_scope() {
        let mut inputs = inputs();
        inputs.inputs.attributes = vec![
            ("vaPosition", "vec3", "hz_Vertex.xyz"),
            ("mc_midTexCoord", "vec2", "vec4(0.5)"),
            ("at_velocity", "vec3", "gbufferPreviousModelView[3].xyz"),
        ];
        let (vertex, geometry, fragment) = stages(
            "#version 330\nin vec4 mc_midTexCoord;\n\
             void main() { gl_Position = vec4(vaPosition + at_velocity, mc_midTexCoord.w); }\n",
            "#version 330\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices=3) out;\n\
             const float vaPosition = 1.0;\nvoid main() { for (int i=0; i<3; ++i) {\n\
             gl_Position = gl_in[i].gl_Position * vaPosition; EmitVertex(); } EndPrimitive(); }\n",
            "#version 330\nout vec4 c; void main() { c = vec4(1.0); }\n",
        );
        let (program, _) = translate_geometry(&vertex, &geometry, &fragment, &inputs).unwrap();
        assert!(
            program
                .interface
                .uniforms
                .iter()
                .any(|u| u.name == "gbufferPreviousModelView")
        );
    }

    /// A stage whose origins do not count its code lines is refused at the combining
    /// boundary, in either direction, instead of being padded or truncated to fit.
    #[test]
    fn mismatched_stage_origins_are_rejected_not_fitted() {
        let (vertex, geometry, fragment) = stages(
            "#version 430\nout vec3 vPos;\n\
             void main() { vPos = gl_Vertex.xyz; gl_Position = ftransform(); }\n",
            "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
             in vec3 vPos[];\nout vec4 gColor;\n\
             void main() { for (int i = 0; i < 3; i++) { gColor = vec4(vPos[i], 1.0); \\\n                 gl_Position = gl_in[i].gl_Position; EmitVertex(); } EndPrimitive(); }\n",
            "#version 430\nin vec4 gColor;\nvoid main() { gl_FragData[0] = gColor; }\n",
        );
        let mut short = geometry.clone();
        short.lines.pop();
        let errors = translate_geometry(&vertex, &short, &fragment, &inputs())
            .err()
            .expect("a missing geometry origin is refused");
        assert!(
            errors.iter().any(|e| e.file == "shadow.gsh"
                && e.line != 0
                && e.message.contains("geometry stage")
                && e.message.contains("lines")),
            "{errors:?}"
        );
        let mut long = vertex.clone();
        long.lines.push(crate::Origin::default());
        let errors = translate_geometry(&long, &geometry, &fragment, &inputs())
            .err()
            .expect("an extra vertex origin is refused");
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("vertex stage") && e.message.contains("lines")),
            "{errors:?}"
        );
    }

    /// Valid folding keeps code and origins in lockstep, including where a rewrite copies
    /// an argument that spans lines or strips a layout that spans a blank line, and each
    /// stage's lines still locate to their authored files and lines.
    #[test]
    fn combined_origins_match_code_lines() {
        let (vertex, geometry, _fragment) = stages(
            "#version 430\nlayout(location =\n\n    0) in vec3 vPos;\nout vec3 vCol;\n\
             void main() { vCol = vPos; gl_Position = ftransform(); }\n",
            "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
             in vec3 vCol[];\nout vec4 gColor;\nuniform int counter;\nvoid main() {\n\
             int n = atomicAdd(\n    counter, 1);\n\
             for (int i = 0; i < 3; i++) { gColor = vec4(vCol[i], float(n)); \\\n                 gl_Position = gl_in[i].gl_Position; EmitVertex(); } EndPrimitive(); }\n",
            "#version 430\nin vec4 gColor;\nvoid main() { gl_FragData[0] = gColor; }\n",
        );
        let (combined, _) = combine(&vertex, &geometry, &inputs()).unwrap();
        assert_eq!(combined.line_error(), None, "drifted combined stage");
        let located = |needle: &str| {
            let at = combined
                .code
                .lines()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("`{needle}` in:\n{}", combined.code));
            combined.locate(at)
        };
        assert_eq!(located("atomicAdd"), "shadow.gsh:8");
        assert_eq!(located("vec3 vPos;"), "shadow.vsh:4");
    }

    /// An interface block that flattening cannot take apart (here its instance is passed
    /// whole to a function) stays in the combined stage exactly as authored, at its
    /// authored lines, instead of being blanked and re-emitted as broken declarations.
    #[test]
    fn unflattened_interface_blocks_stay_as_authored() {
        let (vertex, geometry, fragment) = stages(
            "#version 430\nout VertexData {\n    vec4 color;\n} vOut;\n\
             void main() { vOut.color = gl_Color; gl_Position = ftransform(); }\n",
            "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
             in VertexData {\n    vec4 color;\n} vIn[];\nout vec4 gColor;\n\
             float take_color(VertexData v) { return v.color.x; }\n\
             void main() { for (int i = 0; i < 3; i++) { gColor = vec4(take_color(vIn[i])); \\\n                 gl_Position = gl_in[i].gl_Position; EmitVertex(); } EndPrimitive(); }\n",
            "#version 430\nin vec4 gColor;\nvoid main() { gl_FragData[0] = gColor; }\n",
        );
        let (combined, _) = combine(&vertex, &geometry, &inputs()).unwrap();
        assert!(
            combined.code.contains("in VertexData {"),
            "the block as authored:\n{}",
            combined.code
        );
        assert!(combined.code.contains("} vIn[];"), "{}", combined.code);
        let at = combined
            .code
            .lines()
            .position(|l| l.contains("in VertexData"))
            .expect("the block line");
        assert_eq!(combined.locate(at), "shadow.gsh:4");
        assert_eq!(combined.line_error(), None);
        // And downstream, the failure is diagnosed at the authored block, never at line 0.
        let errors = translate_geometry(&vertex, &geometry, &fragment, &inputs())
            .err()
            .expect("the untouched block is diagnosed downstream");
        // The block's type is named again in `take_color`'s parameter, at authored line 8:
        // that is where the compiler's complaint lands.
        assert!(
            errors.iter().any(|e| e.file == "shadow.gsh" && e.line == 8),
            "{errors:?}"
        );
        assert!(!errors.iter().any(|e| e.line == 0), "{errors:?}");
    }

    #[test]
    fn a_geometry_stage_folds_into_the_vertex_stage() {
        let vsh = "#version 430\nout vec3 vPos;\nout vec4 vColor;\nvoid main() {\n    \
                   vPos = gl_Vertex.xyz;\n    vColor = gl_Color * float(gl_InstanceID + 1);\n    \
                   gl_Position = ftransform();\n}\n";
        let gsh = "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 4) out;\n\
                   in vec3 vPos[];\nin vec4 vColor[];\nout vec4 gColor;\nvoid main() {\n    \
                   for (int i = 0; i < 3; i++) {\n        gColor = vColor[i];\n        \
                   gl_Position = gl_in[i].gl_Position;\n        EmitVertex();\n    }\n    \
                   gl_Position = vec4(vPos[0], 1.0);\n    EmitVertex();\n    EndPrimitive();\n}\n";
        let fsh = "#version 430\nin vec4 gColor;\nvoid main() {\n    gl_FragData[0] = gColor;\n}\n";
        let (program, triangles) = fold(vsh, gsh, fsh).unwrap_or_else(|e| panic!("{e:?}"));
        // A strip of four corners is two triangles.
        assert_eq!(triangles, 2);
        assert_eq!(program.vertex.entry_points.len(), 1);
        assert_eq!(program.fragment.entry_points.len(), 1);
    }

    /// Stages that pass their varyings in interface blocks (GLSL 4.60, 4.3.9), members with
    /// their own qualifiers: the vertex stage's `out` block, the geometry stage's `in` block
    /// array and `out` block, the fragment stage's `in` block. The geometry stage's two blocks
    /// share a name, as an input and an output block may (4.3.9).
    #[test]
    fn interface_blocks_pass_between_the_stages() {
        let vsh = "#version 430\nuniform float far;\n\
                   out VertexData {\n    vec4 color;\n    flat float id;\n    vec2 uv;\n} vOut;\n\
                   void main() {\n    vOut.color = gl_Color;\n    vOut.id = far;\n    \
                   vOut.uv = gl_Vertex.xy;\n    gl_Position = ftransform();\n}\n";
        let gsh = "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
                   in VertexData {\n    vec4 color;\n    flat float id;\n    vec2 uv;\n} vIn[];\n\
                   out VertexData {\n    vec4 color;\n    flat float id;\n} gOut;\n\
                   void main() {\n    for (int i = 0; i < 3; i++) {\n        \
                   gOut.color = vIn[i].color * vIn[i].uv.x;\n        gOut.id = vIn[0].id;\n        \
                   gl_Position = gl_in[i].gl_Position;\n        EmitVertex();\n    }\n    \
                   EndPrimitive();\n}\n";
        let fsh = "#version 430\nuniform float far;\n\
                   in VertexData {\n    vec4 color;\n    flat float id;\n} gIn;\n\
                   void main() {\n    gl_FragData[0] = gIn.color * gIn.id / far;\n}\n";
        let (program, triangles) = fold(vsh, gsh, fsh).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(triangles, 1);
        assert_eq!(program.fragment.entry_points.len(), 1);
    }

    /// An output qualified `sample` declares no variable named after its type (GLSL 4.60, 4.3).
    #[test]
    fn sample_outputs_rename_no_type() {
        let vsh = "#version 430\nuniform float far;\n\
                   out sample float vDepth;\nvoid main() {\n    vDepth = far;\n    \
                   gl_Position = ftransform();\n}\n";
        let gsh = "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 3) out;\n\
                   in float vDepth[];\nout float gDepth;\nvoid main() {\n    \
                   for (int i = 0; i < 3; i++) {\n        gDepth = vDepth[i];\n        \
                   gl_Position = gl_in[i].gl_Position;\n        EmitVertex();\n    }\n    \
                   EndPrimitive();\n}\n";
        let fsh = "#version 430\nuniform float far;\nin float gDepth;\n\
                   void main() {\n    gl_FragData[0] = vec4(gDepth / far);\n}\n";
        fold(vsh, gsh, fsh).unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// A stage that may emit six vertices, as two strips of three (one of them only sometimes),
    /// emits two triangles at most, not the four of one strip of six: two instances.
    #[test]
    fn strips_of_three_draw_an_instance_each() {
        let vsh = "#version 430\nout vec2 vUv;\nvoid main() {\n    vUv = gl_Vertex.xy;\n    \
                   gl_Position = ftransform();\n}\n";
        let gsh = "#version 430\nlayout(triangles) in;\nlayout(triangle_strip, max_vertices = 6) out;\n\
                   uniform float far;\nin vec2 vUv[];\nout vec2 gUv;\nvoid main() {\n    \
                   if (far > 16.0) {\n        for (int i = 0; i < 3; i++) {\n            \
                   gUv = vUv[i] * 2.0;\n            gl_Position = vec4(vUv[i], 0.0, 1.0);\n            \
                   EmitVertex();\n        }\n        EndPrimitive();\n    }\n    \
                   for (int i = 0; i < 3; ++i) {\n        gUv = vUv[i];\n        \
                   gl_Position = gl_in[i].gl_Position;\n        EmitVertex();\n    }\n    \
                   EndPrimitive();\n}\n";
        let fsh = "#version 430\nin vec2 gUv;\nvoid main() {\n    gl_FragData[0] = vec4(gUv, 0.0, 1.0);\n}\n";
        let (_, triangles) = fold(vsh, gsh, fsh).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(triangles, 2);
    }

    /// Strips that can run on past three vertices (n vertices are n - 2 triangles), or loops
    /// that can run more than once, keep the bound of `max_vertices`.
    #[test]
    fn only_strips_of_three_bound_the_triangles() {
        let bound = |main: &str| emission_loops(&lex(main));
        let strip = "for (int i = 0; i < 3; i++) { o = v[i]; gl_Position = gl_in[i].gl_Position; \
                     EmitVertex(); }";
        assert_eq!(
            bound(&format!("void main() {{ {strip} EndPrimitive(); }}")),
            Some(1)
        );
        assert_eq!(
            bound(&format!(
                "void main() {{ if (c) {{ {strip} EndPrimitive(); }} {strip} }}"
            )),
            Some(2)
        );
        assert_eq!(
            bound("void main(void) { for (int k = 0; k <= 2; ++k) EmitVertex(); }"),
            Some(1)
        );
        assert_eq!(bound("void main() { imageStore(a, p, v); }"), Some(0));
        for main in [
            // One strip of six vertices, and one of four.
            format!("void main() {{ {strip} {strip} EndPrimitive(); }}"),
            format!("void main() {{ {strip} gl_Position = p; EmitVertex(); EndPrimitive(); }}"),
            // A loop in a loop, a loop of four, two vertices an iteration.
            format!("void main() {{ for (int j = 0; j < 2; j++) {{ {strip} EndPrimitive(); }} }}"),
            "void main() { for (int i = 0; i < 4; i++) EmitVertex(); }".into(),
            "void main() { for (int i = 0; i < 3; i++) { EmitVertex(); EmitVertex(); } }".into(),
            // The counter set again, or passed to a function that may set it.
            "void main() { for (int i = 0; i < 3; i++) { EmitVertex(); if (c) i = 0; } }".into(),
            "void main() { for (int i = 0; i < 3; i++) { step(i); EmitVertex(); } }".into(),
            "void main() { for (int i = 0; i < 3; i++) { EmitVertex(); if (c) i--; } }".into(),
            "void main() { for (int i = 0; i < 3; i++) { EmitVertex(); if (c) i.x = -1; } }".into(),
            "void main() { for (int i = 0; i < 3; i++) { EmitVertex(); if (c && i == 2) i -= 3; } }"
                .into(),
            // A strip not ended before the next one, and one in a loop of another kind.
            format!("void main() {{ if (c) {{ {strip} }} {strip} EndPrimitive(); }}"),
            format!("void main() {{ do {{ {strip} EndPrimitive(); }} while (++n < 2); }}"),
            "void main() { int i = 0; while (i < 3) { EmitVertex(); i++; } }".into(),
            // Emitted by a function of the stage's own.
            "void emit() { EmitVertex(); }\nvoid main() { for (int i = 0; i < 3; i++) emit(); }"
                .into(),
        ] {
            assert_eq!(bound(&main), None, "{main}");
        }
    }

    #[test]
    fn writes_run_once_and_keep_their_else() {
        let code =
            "if (c) imageStore(a, p, v); else imageStore(b, p, v);\nint n = atomicAdd(m, 1);\n";
        let tokens = lex(code);
        let mut text: Vec<String> = tokens.iter().map(|t| t.to_string()).collect();
        once(&mut text, &tokens);
        assert_eq!(
            text.concat(),
            "if (c) if (!hz_primary) {} else imageStore(a, p, v); else if (!hz_primary) {} else \
             imageStore(b, p, v);\nint n = (hz_primary ? atomicAdd(m, 1) : (m));\n"
        );
    }
}
