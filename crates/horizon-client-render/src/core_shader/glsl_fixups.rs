//! GLSL that vanilla's GL compiler takes and naga's front end doesn't (#9386), rewritten into
//! what both take:
//! - a function with `sampler2D` parameters is copied once per set of samplers its callers pass
//!   (all of them a shader's global samplers), the copy reading those samplers by name;
//! - an unsized array (`const float[] w = float[](...)`, `float w[] = ...`) takes the size its
//!   initializer gives;
//! - an array declared with a `const int`'s size takes the constant's expression.

/// The longest shader rewritten (matching `MAX_EXPANDED` = 1 MiB).
const MAX_LEN: usize = 1024 * 1024;

/// The bytes the rewrite may scan for calls (the whole text per call it rewrites): thousands of
/// calls leave the text as it was rather than freeze a load.
const SCAN_BUDGET: usize = 64 << 20;

/// `text` with the rewrites, where they apply; anything they can't follow is left as it was.
#[cfg(test)]
pub(super) fn fixups(text: &str) -> String {
    fixups_mapped(text).0
}

#[cfg(test)]
fn specialize_sampler_params(text: &str) -> String {
    specialize_sampler_params_mapped(text).0
}

#[cfg(test)]
fn size_unsized_arrays(text: &str) -> String {
    let mut origins = (1..=text.matches('\n').count() + 1).collect();
    size_unsized_arrays_mapped(text, &mut origins)
}

#[cfg(test)]
fn size_by_int_constants(text: &str) -> String {
    let mut origins = (1..=text.matches('\n').count() + 1).collect();
    size_by_int_constants_mapped(text, &mut origins)
}

/// [`fixups`] together with, for each 0-based line of the output, the 1-based line number in
/// `text` that produced it.
pub(super) fn fixups_mapped(text: &str) -> (String, Vec<usize>) {
    let identity = || (1..=text.matches('\n').count() + 1).collect();
    if text.len() > MAX_LEN {
        return (text.to_owned(), identity());
    }
    let (text, mut line_origins) = specialize_sampler_params_mapped(text);
    let text = size_unsized_arrays_mapped(&text, &mut line_origins);
    let text = size_by_int_constants_mapped(&text, &mut line_origins);
    (text, line_origins)
}

/// Replaces `text[start..end]` with `with` and updates `line_origins` so
/// `line_origins.len() == text.matches('\n').count() + 1`.
fn apply_edit(
    text: &mut String,
    line_origins: &mut Vec<usize>,
    start: usize,
    end: usize,
    with: &str,
    new_origins: Option<&[usize]>,
) {
    let start_line = text[..start].matches('\n').count();
    let end_line = text[..end].matches('\n').count();
    let new_nl = with.matches('\n').count();
    match new_origins {
        Some(origins) if origins.len() == new_nl => {
            line_origins.splice(start_line + 1..=end_line, origins.iter().copied());
        }
        _ => {
            let fill = line_origins[start_line];
            line_origins.splice(start_line + 1..=end_line, std::iter::repeat_n(fill, new_nl));
        }
    }
    text.replace_range(start..end, with);
}

/// The most `const int`s a shader's arrays are sized by.
const MAX_INT_CONSTANTS: usize = 256;

/// `type name[n]` becomes `type name[(expression)]` where `const int n = expression;` is in scope;
/// accesses (`name[n]`) are left as they are. Two constants of one name and different values in
/// one scope, which only exclusive `#if` branches allow, leave the text as it was; the same one
/// twice is a guarded include pasted twice.
fn size_by_int_constants_mapped(text: &str, line_origins: &mut Vec<usize>) -> String {
    struct Constant<'a> {
        name: &'a str,
        expression: &'a str,
        from: usize,
        to: usize,
    }
    let bytes = text.as_bytes();
    let mut constants: Vec<Constant> = Vec::new();
    let mut scopes: Vec<Vec<usize>> = vec![Vec::new()];
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => scopes.push(Vec::new()),
            b'}' => {
                for c in scopes.pop().unwrap_or_default() {
                    constants[c].to = i;
                }
                if scopes.is_empty() {
                    return text.to_owned();
                }
            }
            b'c' if text[i..].starts_with("const int ")
                && (i == 0 || !is_ident(char::from(bytes[i - 1]))) =>
            {
                let start = i + "const int ".len();
                let Some(end) = text[start..].find([';', '{', '}']).map(|e| start + e) else {
                    break;
                };
                if bytes[end] == b';'
                    && let Some((name, expression)) = text[start..end].split_once('=')
                {
                    let (name, expression) = (name.trim(), expression.trim());
                    if is_name(name) && !expression.is_empty() {
                        let scope = scopes.last_mut().expect("the global scope stays");
                        let same = scope.iter().find(|&&c| constants[c].name == name);
                        match same {
                            Some(&c) if constants[c].expression == expression => {}
                            Some(_) => return text.to_owned(),
                            None if constants.len() == MAX_INT_CONSTANTS => {
                                return text.to_owned();
                            }
                            None => {
                                scope.push(constants.len());
                                constants.push(Constant {
                                    name,
                                    expression,
                                    from: end,
                                    to: text.len(),
                                });
                            }
                        }
                    }
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    if constants.is_empty() {
        return text.to_owned();
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find('[') {
        let open = at + found;
        at = open + 1;
        let Some(close) = text[open..].find(']').map(|c| open + c) else {
            break;
        };
        let size = text[open + 1..close].trim();
        let Some(constant) = constants
            .iter()
            .filter(|c| c.name == size && c.from < open && open < c.to)
            .max_by_key(|c| c.from)
        else {
            continue;
        };
        if !declares_an_array(text, open) {
            continue;
        }
        edits.push((open + 1, close, format!("({})", constant.expression)));
    }
    let mut out = text.to_owned();
    for (start, end, with) in edits.into_iter().rev() {
        apply_edit(&mut out, line_origins, start, end, &with, None);
    }
    out
}

/// Whether the `[` at `open` follows `type name`, so it sizes a declaration.
fn declares_an_array(text: &str, open: usize) -> bool {
    ident_before(text, open)
        .and_then(|(start, _)| ident_before(text, start))
        .is_some_and(|(_, ty)| !matches!(ty, "return" | "else" | "case"))
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// A name a sampler can have (`sampler2D ;` gives none, `t[2]` isn't one).
fn is_name(s: &str) -> bool {
    s.chars().all(is_ident) && s.starts_with(|c: char| !c.is_ascii_digit()) && s != "sampler2D"
}

/// The identifier that ends right before byte `end` (whitespace skipped), and where it starts.
fn ident_before(text: &str, end: usize) -> Option<(usize, &str)> {
    let trimmed = text[..end].trim_end();
    let start = trimmed
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()?
        .0;
    let ident = &trimmed[start..];
    (!ident.is_empty() && !ident.starts_with(|c: char| c.is_ascii_digit()))
        .then_some((start, ident))
}

/// For each byte of `text`, the byte of the bracket closing the one opening there (counting
/// that kind of bracket only), or `None`: one pass, so a scan asking for many stays linear.
fn closings(text: &str) -> Vec<Option<usize>> {
    let mut out = vec![None; text.len()];
    let mut open: [Vec<usize>; 3] = Default::default();
    for (i, b) in text.bytes().enumerate() {
        let (kind, opens) = match b {
            b'(' => (0, true),
            b')' => (0, false),
            b'[' => (1, true),
            b']' => (1, false),
            b'{' => (2, true),
            b'}' => (2, false),
            _ => continue,
        };
        if opens {
            open[kind].push(i);
        } else if let Some(at) = open[kind].pop() {
            out[at] = Some(i);
        }
    }
    out
}

/// The comma-separated parts of `list` at its own nesting level.
fn split_top(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in list.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if !list[start..].trim().is_empty() || !parts.is_empty() {
        parts.push(&list[start..]);
    }
    parts
}

/// A function at the file's top level whose parameters include a `sampler2D`.
struct SamplerFn {
    name: String,
    /// The header from its return type to its `{` (or `;` for a prototype), and the body after.
    start: usize,
    end: usize,
    /// Byte offset of `{` for a definition, or `start` for a prototype.
    body_start: usize,
    params: Vec<String>,
    /// The indices of the `sampler2D` parameters and their names.
    samplers: Vec<(usize, String)>,
    /// `None` for a prototype.
    body: Option<String>,
    return_type: String,
}

fn sampler_functions(text: &str) -> Vec<SamplerFn> {
    let closing = closings(text);
    let mut out = Vec::new();
    let mut depth = 0i32;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'(' if depth == 0 => {
                if let (Some((name_at, name)), Some(close)) = (ident_before(text, i), closing[i])
                    && let Some((type_at, return_type)) = ident_before(text, name_at)
                {
                    let params: Vec<String> = split_top(&text[i + 1..close])
                        .into_iter()
                        .map(|p| p.trim().to_owned())
                        .collect();
                    let samplers: Vec<(usize, String)> = params
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.split_whitespace().any(|w| w == "sampler2D"))
                        .map(|(n, p)| (n, p.split_whitespace().last().unwrap_or("").to_owned()))
                        .collect();
                    // One without a name is left for naga to refuse.
                    if !samplers.iter().all(|(_, name)| is_name(name)) {
                        i = close + 1;
                        continue;
                    }
                    let after = text[close + 1..].trim_start();
                    let next = close + 1 + (text[close + 1..].len() - after.len());
                    if !samplers.is_empty() && (after.starts_with('{') || after.starts_with(';')) {
                        let (end, body_start, body) = if after.starts_with('{') {
                            let Some(body_end) = closing[next] else {
                                break;
                            };
                            (body_end + 1, next, Some(text[next..=body_end].to_owned()))
                        } else {
                            (next + 1, type_at, None)
                        };
                        out.push(SamplerFn {
                            name: name.to_owned(),
                            start: type_at,
                            end,
                            body_start,
                            params,
                            samplers,
                            body,
                            return_type: return_type.to_owned(),
                        });
                        i = end;
                        continue;
                    }
                }
                // Any other header: no other one sits in its parentheses.
                if let Some(close) = closing[i] {
                    i = close + 1;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The calls to `name` outside `skip` (its own header): each call's span and arguments. The
/// bytes read are added to `scanned`.
fn calls<'a>(
    scanned: &std::cell::Cell<usize>,
    text: &'a str,
    name: &str,
    skip: &[(usize, usize)],
) -> Vec<(usize, usize, Vec<&'a str>)> {
    scanned.set(scanned.get() + text.len());
    let closing = closings(text);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let before = text[..at].chars().next_back();
        let rest = &text[at + name.len()..];
        let open = at + name.len() + (rest.len() - rest.trim_start().len());
        if before.is_some_and(is_ident)
            || !text[open..].starts_with('(')
            || skip.iter().any(|(s, e)| (*s..*e).contains(&at))
        {
            continue;
        }
        let Some(close) = closing[open] else {
            continue;
        };
        let next_scanned = scanned.get().saturating_add(close - open);
        scanned.set(next_scanned);
        if next_scanned > SCAN_BUDGET {
            return Vec::new();
        }
        out.push((at, close + 1, split_top(&text[open + 1..close])));
    }
    out
}

/// Every `from` standing as an identifier on its own, but not a member after a `.` (a
/// parameter `s` leaves the swizzle `c.s` alone).
fn replace_ident(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    while let Some(found) = text[done..].find(from) {
        let at = done + found;
        // Read in the whole text: a match right after another (`ss`) is part of it.
        let before = text[..at].trim_end().chars().next_back();
        let joined = text[..at].chars().next_back().is_some_and(is_ident);
        let after = text[at + from.len()..].chars().next();
        out.push_str(&text[done..at]);
        if joined || before == Some('.') || after.is_some_and(is_ident) {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        done = at + from.len();
    }
    out.push_str(&text[done..]);
    out
}

/// A body with its sampler parameters reading `chosen`, all at once: a parameter named like
/// another's sampler (`mix2(sampler2D Sampler0, sampler2D Sampler1)` called with them swapped)
/// still reads its own.
fn read_samplers(body: &str, params: &[(usize, String)], chosen: &[String]) -> String {
    let mut body = body.to_owned();
    for (n, (_, param)) in params.iter().enumerate() {
        body = replace_ident(&body, param, &format!("hz_sampler_param_{n}"));
    }
    for (n, sampler) in chosen.iter().enumerate().take(params.len()) {
        body = replace_ident(&body, &format!("hz_sampler_param_{n}"), sampler);
    }
    body
}

/// The byte after `uniform sampler2D <name>;`, where the shader declares that sampler.
fn sampler_declaration_end(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = text[from..].find("sampler2D") {
        let at = from + found;
        from = at + "sampler2D".len();
        let before = text[..at].trim_end();
        if !before.ends_with("uniform")
            || before[..before.len() - 7]
                .chars()
                .next_back()
                .is_some_and(is_ident)
        {
            continue;
        }
        let rest = &text[from..];
        let ident = rest.trim_start();
        let len = ident.chars().take_while(|c| is_ident(*c)).count();
        if &ident[..len] != name {
            continue;
        }
        let after = ident[len..].trim_start();
        if after.starts_with(';') {
            return Some(text.len() - after.len() + 1);
        }
    }
    None
}

/// The samplers a call passes for `f`'s `sampler2D` parameters, in order.
fn chosen_samplers(f: &SamplerFn, args: &[&str]) -> Vec<String> {
    f.samplers
        .iter()
        .filter_map(|(n, _)| args.get(*n).map(|a| a.trim().to_owned()))
        .collect()
}

/// One pass per function with `sampler2D` parameters, until none is left or one can't be
/// followed (a caller passes something that is no sampler's name).
fn specialize_sampler_params_mapped(original: &str) -> (String, Vec<usize>) {
    let identity = || (1..=original.matches('\n').count() + 1).collect();
    let mut text = original.to_owned();
    let mut line_origins: Vec<usize> = identity();
    // Bytes scanned for calls so far, against [`SCAN_BUDGET`].
    let scanned = std::cell::Cell::new(0usize);
    let spent = || scanned.get() > SCAN_BUDGET;
    let mut skipped: std::collections::HashSet<String> = std::collections::HashSet::new();
    for _ in 0..16 {
        let functions = sampler_functions(&text);
        // From the outside in: no call inside another function still to be copied.
        let inside_another = |f: &SamplerFn, at: usize| {
            functions
                .iter()
                .any(|g| g.name != f.name && g.body.is_some() && (g.start..g.end).contains(&at))
        };
        let spans_of = |f: &SamplerFn| -> Vec<(usize, usize)> {
            functions
                .iter()
                .filter(|g| g.name == f.name)
                .map(|g| (g.start, g.end))
                .collect()
        };
        let Some(f) = functions.iter().find(|f| {
            f.body.is_some()
                && !skipped.contains(&f.name)
                && !spent()
                && calls(&scanned, &text, &f.name, &spans_of(f))
                    .iter()
                    .all(|(at, ..)| !inside_another(f, *at))
        }) else {
            if spent() {
                break;
            }
            // None left to copy.
            return (text, line_origins);
        };
        let spans = spans_of(f);
        let found = calls(&scanned, &text, &f.name, &spans);
        // Each call's samplers must be plain names (a global's, or a later pass's parameter).
        let mut variants: Vec<Vec<String>> = Vec::new();
        let mut call_starts: Vec<usize> = Vec::new();
        let mut followable = true;
        for (at, _, args) in &found {
            let chosen = chosen_samplers(f, args);
            if chosen.len() != f.samplers.len() || !chosen.iter().all(|a| is_name(a)) {
                followable = false;
                break;
            }
            call_starts.push(*at);
            if !variants.contains(&chosen) {
                variants.push(chosen);
            }
            if variants.len() > 64 {
                followable = false;
                break;
            }
        }
        // Overloads (`tap(sampler2D, vec2)` and `tap(sampler2D, vec3)`) each keep their own
        // body; a call picks its samplers by position, so they must sit at the same places.
        let same_places = functions.iter().filter(|g| g.name == f.name).all(|g| {
            g.samplers
                .iter()
                .map(|s| s.0)
                .eq(f.samplers.iter().map(|s| s.0))
        });
        if spent() {
            break;
        }
        if !followable || !same_places {
            skipped.insert(f.name.clone());
            continue;
        }
        // A body may call another overload of itself with its own sampler (vanilla's
        // `sampleNearest` calls the six-argument one): once its sampler parameters read a
        // sampler, those calls name that copy too, and their sets join the variants.
        let rewrite_own_calls = |body: &str| -> Option<(String, Vec<Vec<String>>)> {
            let mut body = body.to_owned();
            let mut found = Vec::new();
            let mut starts: Vec<usize> = calls(&scanned, &body, &f.name, &[])
                .iter()
                .map(|c| c.0)
                .collect();
            starts.sort_unstable_by(|a, b| b.cmp(a));
            for start in starts {
                if spent() {
                    return None;
                }
                let (end, chosen, with) = {
                    let (_, end, args) = calls(&scanned, &body, &f.name, &[])
                        .into_iter()
                        .find(|c| c.0 == start)?;
                    let chosen = chosen_samplers(f, &args);
                    let rest: Vec<&str> = args
                        .iter()
                        .enumerate()
                        .filter(|(n, _)| !f.samplers.iter().any(|(s, _)| s == n))
                        .map(|(_, a)| a.trim())
                        .collect();
                    let with = format!("{}_hz_{}({})", f.name, chosen.join("_"), rest.join(", "));
                    (end, chosen, with)
                };
                if chosen.len() != f.samplers.len() || !chosen.iter().all(|a| is_name(a)) {
                    return None;
                }
                found.push(chosen);
                body.replace_range(start..end, &with);
            }
            Some((body, found))
        };
        let specialize = |g: &SamplerFn, chosen: &[String]| {
            let body = read_samplers(g.body.as_deref().unwrap_or_default(), &g.samplers, chosen);
            rewrite_own_calls(&body)
        };
        let same: Vec<&SamplerFn> = functions.iter().filter(|g| g.name == f.name).collect();
        let mut next = 0;
        while followable && next < variants.len() {
            let chosen = variants[next].clone();
            for g in same.iter().filter(|g| g.body.is_some()) {
                match specialize(g, &chosen) {
                    Some((_, inner)) => {
                        for v in inner {
                            if !variants.contains(&v) {
                                variants.push(v);
                            }
                        }
                    }
                    None => followable = false,
                }
            }
            next += 1;
            followable &= variants.len() <= 64 && !spent();
        }
        if spent() {
            break;
        }
        if !followable {
            skipped.insert(f.name.clone());
            continue;
        }
        // One copy of an overload per set of samplers its callers pass, keeping its other
        // parameters; a prototype becomes the copies' prototypes.
        let signature = |g: &SamplerFn, chosen: &[String]| {
            let params: Vec<&str> = g
                .params
                .iter()
                .enumerate()
                .filter(|(n, _)| !g.samplers.iter().any(|(s, _)| s == n))
                .map(|(_, p)| p.as_str())
                .collect();
            format!(
                "{} {}_hz_{}({})",
                g.return_type,
                g.name,
                chosen.join("_"),
                params.join(", ")
            )
        };
        let after_first_origins = |g: &SamplerFn, sig: &str, body: Option<&str>| -> Vec<usize> {
            let g_start_line = text[..g.start].matches('\n').count();
            let g_first_origin = line_origins[g_start_line];
            let mut origins = vec![g_first_origin; sig.matches('\n').count()];
            if let Some(body) = body {
                let g_body_start_line = text[..g.body_start].matches('\n').count();
                let g_end_line = text[..g.end].matches('\n').count();
                let orig_body = &line_origins[g_body_start_line + 1..=g_end_line];
                let fallback = line_origins[g_end_line];
                for k in 0..body.matches('\n').count() {
                    origins.push(orig_body.get(k).copied().unwrap_or(fallback));
                }
            }
            origins
        };
        let copies_of = |g: &SamplerFn| -> (String, Vec<usize>) {
            let g_first_origin = line_origins[text[..g.start].matches('\n').count()];
            let g_end_origin = line_origins[text[..g.end].matches('\n').count()];
            let mut out = String::new();
            let mut origins = Vec::new();
            for (idx, chosen) in variants.iter().enumerate() {
                let sig = signature(g, chosen);
                let next_origin = if idx + 1 < variants.len() {
                    g_first_origin
                } else {
                    g_end_origin
                };
                match &g.body {
                    Some(_) => {
                        let body = specialize(g, chosen).map(|(b, _)| b).unwrap_or_default();
                        origins.extend(after_first_origins(g, &sig, Some(&body)));
                        origins.push(next_origin);
                        out.push_str(&format!("{sig} {body}\n"));
                    }
                    None => {
                        origins.extend(after_first_origins(g, &sig, None));
                        origins.push(next_origin);
                        out.push_str(&format!("{sig};\n"));
                    }
                }
            }
            (out, origins)
        };
        // Rebuild from the back: the calls, then the function's own spans (each prototype and
        // definition becomes its copies). A call nested in another's arguments starts after it,
        // so it is rewritten first, and the call around it is read again from the text as it is
        // then. A copy reads its samplers by name, so definitions above their samplers'
        // declaration (vanilla's `sample_lightmap.glsl` is included above `uniform sampler2D
        // Sampler2;`) move after it, together and in their order, as long as no call comes first.
        let first_call = call_starts.iter().copied().min().unwrap_or(usize::MAX);
        let declared = variants
            .iter()
            .flatten()
            .filter_map(|s| sampler_declaration_end(&text, s))
            .max();
        type EditSpan = (usize, String, Option<Vec<usize>>);
        let mut edits: Vec<(usize, Option<EditSpan>)> =
            call_starts.into_iter().map(|at| (at, None)).collect();
        let (mut moved, mut moved_origins, mut move_to) = (String::new(), Vec::new(), None);
        let mut emitted_moved: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut conflicting_moved = false;
        for g in &same {
            match (
                &g.body,
                declared.filter(|&end| end > g.start && end <= first_call),
            ) {
                (Some(_), Some(end)) => {
                    edits.push((g.start, Some((g.end, String::new(), Some(Vec::new())))));
                    let g_first_origin = line_origins[text[..g.start].matches('\n').count()];
                    for chosen in &variants {
                        let sig = signature(g, chosen);
                        let body = specialize(g, chosen).map(|(b, _)| b).unwrap_or_default();
                        match emitted_moved.get(&sig) {
                            None => {
                                emitted_moved.insert(sig.clone(), body.clone());
                                moved_origins.push(g_first_origin);
                                moved_origins.extend(after_first_origins(g, &sig, Some(&body)));
                                moved.push_str(&format!("{sig} {body}\n"));
                            }
                            Some(prev) if prev == &body => {}
                            Some(_) => {
                                // Different bodies for the same signature (e.g. `#ifdef`/`#else`):
                                // leave the shader untouched instead of dropping a branch.
                                conflicting_moved = true;
                                break;
                            }
                        }
                    }
                    if conflicting_moved {
                        break;
                    }
                    move_to = Some(end);
                }
                _ => {
                    let (with, origins) = copies_of(g);
                    edits.push((g.start, Some((g.end, with, Some(origins)))));
                }
            }
        }
        if conflicting_moved {
            break;
        }
        if let Some(end) = move_to {
            let end_origin = line_origins[text[..end].matches('\n').count()];
            moved_origins.push(end_origin);
            edits.push((end, Some((end, format!("\n{moved}"), Some(moved_origins)))));
        }
        // Pack text is untrusted: edits that overlap, or off the text, leave it as it was.
        let mut spans: Vec<(usize, usize)> = edits
            .iter()
            .filter_map(|(s, e)| e.as_ref().map(|(end, _, _)| (*s, *end)))
            .collect();
        spans.sort_unstable();
        if spans.windows(2).any(|w| w[1].0 < w[0].1) {
            break;
        }
        edits.sort_by_key(|(start, _)| std::cmp::Reverse(*start));
        let mut sound = true;
        for (start, edit) in edits {
            let (end, with, origins) = match edit {
                Some(span) => span,
                None => {
                    let found = calls(&scanned, &text, &f.name, &[])
                        .into_iter()
                        .find(|c| c.0 == start);
                    let Some((_, end, args)) = found else {
                        continue;
                    };
                    let rest: Vec<&str> = args
                        .iter()
                        .enumerate()
                        .filter(|(n, _)| !f.samplers.iter().any(|(s, _)| s == n))
                        .map(|(_, a)| a.trim())
                        .collect();
                    let copy = format!("{}_hz_{}", f.name, chosen_samplers(f, &args).join("_"));
                    (end, format!("{copy}({})", rest.join(", ")), None)
                }
            };
            if start > end || text.get(start..end).is_none() || spent() {
                sound = false;
                break;
            }
            apply_edit(
                &mut text,
                &mut line_origins,
                start,
                end,
                &with,
                origins.as_deref(),
            );
        }
        if !sound {
            break;
        }
    }
    // One that couldn't be followed: the shader as written, never half rewritten.
    (original.to_owned(), identity())
}

/// Each array declared without a size that an initializer sizes: `T[] name = T[](a, b)` and
/// `T name[] = T[](a, b)` (or `T[2](...)`) are written with the size.
fn size_unsized_arrays_mapped(text: &str, line_origins: &mut Vec<usize>) -> String {
    let mut text = text.to_owned();
    let mut closing = closings(&text);
    // Each array sized reads the text's brackets again: a few hundred are plenty.
    let mut left = 256;
    let mut from = 0;
    while let Some(found) = text[from..].find('=') {
        let eq = from + found;
        from = eq + 1;
        // `==`, `<=`, `>=`, `!=`, `+=` ... are no initializers.
        let prev = text[..eq].chars().next_back();
        let next = text[eq + 1..].chars().next();
        if matches!(
            prev,
            Some('=' | '<' | '>' | '!' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^')
        ) || next == Some('=')
        {
            continue;
        }
        // The constructor: `T [ n? ] (`.
        let rest = &text[eq + 1..];
        let ty_start = eq + 1 + (rest.len() - rest.trim_start().len());
        let ty_len = text[ty_start..]
            .chars()
            .take_while(|c| is_ident(*c))
            .count();
        if ty_len == 0 {
            continue;
        }
        let after_ty = &text[ty_start + ty_len..];
        let bracket = ty_start + ty_len + (after_ty.len() - after_ty.trim_start().len());
        if !text[bracket..].starts_with('[') {
            continue;
        }
        let Some(bracket_end) = closing[bracket] else {
            continue;
        };
        let after_bracket = &text[bracket_end + 1..];
        let paren = bracket_end + 1 + (after_bracket.len() - after_bracket.trim_start().len());
        if !text[paren..].starts_with('(') {
            continue;
        }
        let Some(paren_end) = closing[paren] else {
            continue;
        };
        // The declarator: `name []` or `T [] name`, between the statement's start and `=`.
        // (Looked for on the line, at most 256 bytes back, so a long line stays linear.)
        let mut back = eq.saturating_sub(256);
        while !text.is_char_boundary(back) {
            back += 1;
        }
        let statement_start = text[back..eq]
            .rfind([';', '{', '}', '\n'])
            .map_or(back, |i| back + i + 1);
        let declarator = &text[statement_start..eq];
        let Some(empty) = declarator.rfind('[') else {
            continue;
        };
        let inside = &declarator[empty + 1..];
        let Some(close) = inside.find(']') else {
            continue;
        };
        if !inside[..close].trim().is_empty() {
            continue;
        }
        let size = split_top(&text[paren + 1..paren_end]).len().to_string();
        // Sized in the constructor too, where it isn't.
        if text[bracket + 1..bracket_end].trim().is_empty() {
            apply_edit(
                &mut text,
                line_origins,
                bracket + 1,
                bracket_end,
                &size,
                None,
            );
        }
        let at = statement_start + empty + 1;
        apply_edit(&mut text, line_origins, at, at + close, &size, None);
        // The declarator is before `=`, so `=` moved by what its size changed.
        from = eq + 1 + size.len() - close;
        closing = closings(&text);
        left -= 1;
        if left == 0 {
            break;
        }
    }
    text
}

#[cfg(test)]
mod tests;
