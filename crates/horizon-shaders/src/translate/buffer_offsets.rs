//! Explicit `layout(offset = N)` qualifiers on buffer-block members (GLSL 4.60, 4.4.5).
//!
//! Naga's GLSL frontend rejects any `layout(...)` qualifier inside a block body. This pass
//! computes each member's byte offset under `std430` or `std140` (matching naga's
//! `front/glsl/offset.rs`), strips the member's `layout(...)` qualifier, and inserts `hz_pad_*`
//! padding members so every following member stays at the requested byte offset. Invalid,
//! misaligned, overlapping, or unresolvable offsets are rejected with the member's file and line.
//! No newline is added or removed, so later diagnostics still map back to the pack's source.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use super::scan::{is_ident, significant};
use super::{Error, IntConst, collect_int_consts, eval_int_const};
use crate::Preprocessed;
use crate::macros::lex;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockLayout {
    Std430,
    Std140,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MatrixOrder {
    ColumnMajor,
    RowMajor,
}

#[derive(Clone, Copy)]
struct MemberLayout {
    align: u32,
    size: u32,
    /// Alignment and size computed by vendored naga (`front/glsl/offset.rs`), which omits the
    /// `std140` minimum-16 rounding on `TypeInner::Struct`.
    naga_align: u32,
    naga_size: u32,
    /// True when a member inside a nested struct starts at a different offset under `std140`
    /// than under vendored naga.
    naga_inner_mismatch: bool,
    /// True when this type is or contains a matrix.
    has_matrix: bool,
}

/// A parsed struct definition's member token spans (each without its trailing `;`).
struct StructDef {
    members: Vec<(usize, usize)>,
}

/// `pp` with `layout(offset = N)` on buffer/uniform block members lowered to padding, plus any
/// errors found while validating or computing the offsets.
pub(super) fn rewrite(pp: &Preprocessed) -> (Option<Preprocessed>, Vec<Error>) {
    if !pp.code.contains("offset") || (!pp.code.contains("buffer") && !pp.code.contains("uniform"))
    {
        return (None, Vec::new());
    }
    let tokens = lex(&pp.code);
    let next = |i: usize| (i + 1..tokens.len()).find(|&j| significant(tokens[j]));
    let matching = |open: usize| -> Option<usize> {
        let (up, down) = match tokens[open] {
            "{" => ("{", "}"),
            "[" => ("[", "]"),
            _ => ("(", ")"),
        };
        let mut depth = 0usize;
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
    let line_of = |at: usize, message: String| -> Error {
        let line: usize = tokens[..at.min(tokens.len())]
            .iter()
            .map(|t| t.matches('\n').count())
            .sum();
        let o = pp.lines.get(line).copied().unwrap_or_default();
        Error {
            file: pp.files.get(o.file as usize).cloned().unwrap_or_default(),
            line: o.line,
            message,
        }
    };

    let mut errors = Vec::new();
    let mut before: BTreeMap<usize, String> = BTreeMap::new();
    let mut replace: BTreeMap<usize, String> = BTreeMap::new();
    let mut blanked: Vec<std::ops::RangeInclusive<usize>> = Vec::new();
    let mut changed = false;
    let mut pad_counter = 0usize;
    let used_names: BTreeSet<&str> = tokens.iter().copied().filter(|t| is_ident(t)).collect();

    // Global struct definitions seen so far, keyed by name.
    let mut structs: BTreeMap<&str, StructDef> = BTreeMap::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        let t = tokens[i];
        if t == "{" {
            depth += 1;
            i += 1;
            continue;
        }
        if t == "}" {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if depth != 0 {
            i += 1;
            continue;
        }
        // Track global `struct Name { ... }` definitions for computing block member layouts.
        if t == "struct"
            && let Some(name_at) = next(i)
            && is_ident(tokens[name_at])
            && let Some(open) = next(name_at).filter(|&j| tokens[j] == "{")
            && let Some(close) = matching(open)
        {
            let members = split_statements(&tokens, open + 1, close);
            structs.insert(tokens[name_at], StructDef { members });
            i = close + 1;
            continue;
        }
        if t != "buffer" && t != "uniform" {
            i += 1;
            continue;
        }
        let Some(open) = (i + 1..tokens.len())
            .take_while(|&j| !matches!(tokens[j], ";" | "(" | "}" | "="))
            .find(|&j| tokens[j] == "{")
        else {
            i += 1;
            continue;
        };
        let Some(close) = matching(open) else {
            i += 1;
            continue;
        };
        let members = split_statements(&tokens, open + 1, close);
        // Fast skip if no member in this block contains a `layout(...)` qualifier with `offset`.
        let has_offset = members.iter().any(|&(s, e)| {
            (s..e).any(|j| tokens[j] == "layout") && (s..e).any(|j| tokens[j] == "offset")
        });
        if !has_offset {
            i = close + 1;
            continue;
        }

        let block_start = (0..i)
            .rev()
            .find(|&j| matches!(tokens[j], ";" | "}"))
            .map_or(0, |j| j + 1);
        let layout = if tokens[block_start..i].contains(&"std140") {
            BlockLayout::Std140
        } else if tokens[block_start..i].contains(&"std430") || t == "buffer" {
            BlockLayout::Std430
        } else {
            BlockLayout::Std140
        };
        let block_matrix_order = header_matrix_order(&tokens, block_start, i, &next, &matching);
        let consts = collect_int_consts(&tokens[..block_start]);
        let mut struct_cache: BTreeMap<&str, Option<MemberLayout>> = BTreeMap::new();
        let mut cur: Option<u32> = Some(0);
        let mut naga_cur: Option<u32> = Some(0);

        for (stmt_start, stmt_end) in members {
            let words: Vec<usize> = (stmt_start..stmt_end)
                .filter(|&j| significant(tokens[j]))
                .collect();
            if words.is_empty() {
                continue;
            }
            let Some(parsed) = parse_member_decl(&tokens, &words, &matching, &consts) else {
                cur = None;
                naga_cur = None;
                continue;
            };
            let first_name = parsed.declarators.first().map_or("<member>", |d| d.name);
            let effective_matrix_order = parsed.matrix_order.unwrap_or(block_matrix_order);

            if let Some(ref qual) = parsed.layout_qual
                && qual.has_offset
            {
                let mut offset_err = false;
                let explicit_offset = match &qual.offset {
                    Some(expr) => match eval_int_const(expr, &consts, false) {
                        Some(v) => Some(v),
                        None => {
                            errors.push(line_of(
                                qual.offset_at,
                                format!(
                                    "buffer member `{first_name}`: `offset` is not a constant non-negative byte offset"
                                ),
                            ));
                            offset_err = true;
                            None
                        }
                    },
                    None => {
                        errors.push(line_of(
                            qual.offset_at,
                            format!(
                                "buffer member `{first_name}`: `offset` qualifier needs a value"
                            ),
                        ));
                        offset_err = true;
                        None
                    }
                };
                let explicit_align = match &qual.align {
                    None => Some(1u32),
                    Some(Some(expr)) => match eval_int_const(expr, &consts, false) {
                        Some(a) if a > 0 && a.is_power_of_two() => Some(a),
                        _ => {
                            errors.push(line_of(
                                qual.align_at.unwrap_or(qual.first_open),
                                format!(
                                    "buffer member `{first_name}`: `align` must be a positive power of two constant"
                                ),
                            ));
                            offset_err = true;
                            None
                        }
                    },
                    Some(None) => {
                        errors.push(line_of(
                            qual.align_at.unwrap_or(qual.first_open),
                            format!(
                                "buffer member `{first_name}`: `align` qualifier needs a value"
                            ),
                        ));
                        offset_err = true;
                        None
                    }
                };
                if offset_err {
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                let target = explicit_offset.expect("checked above");
                let extra_align = explicit_align.expect("checked above");

                let (Some(prev_end), Some(naga_prev_end)) = (cur, naga_cur) else {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: cannot apply `layout(offset = {target})` after a member with unknown size"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                };
                let mut visiting = Vec::new();
                let Some(base_layout) = type_layout(
                    &tokens,
                    &parsed.type_spec,
                    layout,
                    &structs,
                    &consts,
                    &matching,
                    &mut visiting,
                    &mut struct_cache,
                ) else {
                    errors.push(line_of(
                        parsed.type_at,
                        format!(
                            "buffer member `{first_name}`: cannot compute alignment for `layout(offset = {target})`"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                };
                if effective_matrix_order == MatrixOrder::RowMajor && base_layout.has_matrix {
                    errors.push(line_of(
                        parsed.matrix_order_at.unwrap_or(parsed.type_at),
                        format!(
                            "buffer member `{first_name}`: `row_major` matrix layout is not supported with `layout(offset)`"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                if layout == BlockLayout::Std140 && base_layout.naga_inner_mismatch {
                    errors.push(line_of(
                        parsed.type_at,
                        format!(
                            "buffer member `{first_name}`: nested struct alignment in `std140` is not supported with `layout(offset)`"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                let first_decl = &parsed.declarators[0];
                let first_base_align =
                    array_align(base_layout.align, layout, !first_decl.array_dims.is_empty());
                if !target.is_multiple_of(first_base_align) {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: `layout(offset = {target})` is not aligned to {first_base_align} bytes"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                if target < prev_end {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: `layout(offset = {target})` overlaps previous member ending at byte {prev_end}"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                let Some(placement) = target.checked_next_multiple_of(extra_align) else {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: `layout(offset = {target}, align = {extra_align})` overflows 32-bit offset"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                };
                let Some(naga_gap) = placement.checked_sub(naga_prev_end) else {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: cannot pad to `layout(offset = {placement})`"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                };
                if !naga_gap.is_multiple_of(4) {
                    errors.push(line_of(
                        qual.offset_at,
                        format!(
                            "buffer member `{first_name}`: cannot pad {naga_gap} bytes to `layout(offset = {placement})`"
                        ),
                    ));
                    cur = None;
                    naga_cur = None;
                    continue;
                }
                if naga_gap > 0 {
                    let Some(pad) = emit_padding(
                        layout,
                        naga_prev_end,
                        placement,
                        &mut pad_counter,
                        &used_names,
                    ) else {
                        errors.push(line_of(
                            qual.offset_at,
                            format!(
                                "buffer member `{first_name}`: padding to `layout(offset = {placement})` overflows 32-bit std140 layout"
                            ),
                        ));
                        cur = None;
                        naga_cur = None;
                        continue;
                    };
                    before.entry(words[0]).or_default().push_str(&pad);
                }
                for &(start, end) in &qual.spans {
                    blanked.push(start..=end);
                }
                changed = true;

                // Advance `cur` and `naga_cur` past all declarators in this statement.
                let Some((next_cur, next_naga_cur)) = advance_declarators_with_padding(
                    &tokens,
                    &parsed,
                    placement,
                    placement,
                    base_layout,
                    layout,
                    &mut pad_counter,
                    &used_names,
                    &mut replace,
                    &mut changed,
                    &line_of,
                    &mut errors,
                ) else {
                    cur = None;
                    naga_cur = None;
                    continue;
                };
                cur = Some(next_cur);
                naga_cur = Some(next_naga_cur);
            } else {
                // Non-offset member: advance `cur` and `naga_cur` using standard layout rules,
                // inserting std140 struct padding where vendored naga omits the min-16 rounding.
                let mut visiting = Vec::new();
                let base_layout = type_layout(
                    &tokens,
                    &parsed.type_spec,
                    layout,
                    &structs,
                    &consts,
                    &matching,
                    &mut visiting,
                    &mut struct_cache,
                );
                if let Some(b) = base_layout {
                    if effective_matrix_order == MatrixOrder::RowMajor && b.has_matrix {
                        errors.push(line_of(
                            parsed.matrix_order_at.unwrap_or(parsed.type_at),
                            format!(
                                "buffer member `{first_name}`: `row_major` matrix layout is not supported with `layout(offset)`"
                            ),
                        ));
                        cur = None;
                        naga_cur = None;
                        continue;
                    }
                    if layout == BlockLayout::Std140 && b.naga_inner_mismatch {
                        errors.push(line_of(
                            parsed.type_at,
                            format!(
                                "buffer member `{first_name}`: nested struct alignment in `std140` is not supported with `layout(offset)`"
                            ),
                        ));
                        cur = None;
                        naga_cur = None;
                        continue;
                    }
                }
                match (cur, naga_cur, base_layout) {
                    (Some(pos), Some(naga_pos), Some(b)) => {
                        let first_decl = &parsed.declarators[0];
                        let is_array = !first_decl.array_dims.is_empty();
                        let first_std_align = array_align(b.align, layout, is_array);
                        let first_naga_align = array_align(b.naga_align, layout, is_array);
                        let (Some(std_start), Some(naga_start)) = (
                            pos.checked_next_multiple_of(first_std_align),
                            naga_pos.checked_next_multiple_of(first_naga_align),
                        ) else {
                            cur = None;
                            naga_cur = None;
                            continue;
                        };
                        let mut effective_naga_pos = naga_start;
                        if layout == BlockLayout::Std140 && naga_start < std_start {
                            let gap = std_start - naga_pos;
                            if !gap.is_multiple_of(4) {
                                errors.push(line_of(
                                    parsed.type_at,
                                    format!(
                                        "buffer member `{first_name}`: cannot pad {gap} bytes for `std140` alignment"
                                    ),
                                ));
                                cur = None;
                                naga_cur = None;
                                continue;
                            }
                            let Some(pad) = emit_padding(
                                layout,
                                naga_pos,
                                std_start,
                                &mut pad_counter,
                                &used_names,
                            ) else {
                                errors.push(line_of(
                                    parsed.type_at,
                                    format!(
                                        "buffer member `{first_name}`: padding for `std140` alignment overflows 32-bit layout"
                                    ),
                                ));
                                cur = None;
                                naga_cur = None;
                                continue;
                            };
                            before.entry(words[0]).or_default().push_str(&pad);
                            changed = true;
                            effective_naga_pos = std_start;
                        }
                        if let Some((next_cur, next_naga_cur)) = advance_declarators_with_padding(
                            &tokens,
                            &parsed,
                            std_start,
                            effective_naga_pos,
                            b,
                            layout,
                            &mut pad_counter,
                            &used_names,
                            &mut replace,
                            &mut changed,
                            &line_of,
                            &mut errors,
                        ) {
                            cur = Some(next_cur);
                            naga_cur = Some(next_naga_cur);
                        } else {
                            cur = None;
                            naga_cur = None;
                        }
                    }
                    _ => {
                        cur = None;
                        naga_cur = None;
                    }
                }
            }
        }
        if layout == BlockLayout::Std140
            && let (Some(sc), Some(nc)) = (cur, naga_cur)
            && nc < sc
            && (sc - nc).is_multiple_of(4)
        {
            if let Some(pad) = emit_padding(layout, nc, sc, &mut pad_counter, &used_names) {
                before.entry(close).or_default().push_str(&pad);
                changed = true;
            } else {
                errors.push(line_of(
                    close,
                    "buffer block: trailing `std140` padding overflows 32-bit layout".to_owned(),
                ));
            }
        }
        i = close + 1;
    }

    if !changed {
        return (None, errors);
    }
    let mut out: Vec<String> = tokens.iter().map(|t| (*t).to_owned()).collect();
    for range in blanked {
        for idx in range {
            out[idx].retain(|c| c == '\n');
        }
    }
    for (idx, text) in replace {
        let mut newlines: String = out[idx].chars().filter(|&c| c == '\n').collect();
        newlines.push_str(&text);
        out[idx] = newlines;
    }
    for (idx, text) in before {
        out[idx].insert_str(0, &text);
    }
    (
        Some(Preprocessed {
            code: out.concat(),
            ..pp.clone()
        }),
        errors,
    )
}

/// Split `{ ... }` body tokens into `(start, end)` statement ranges (excluding the `;`),
/// ignoring `;` nested inside inner `{ ... }` (e.g. inline struct definitions).
fn split_statements(tokens: &[&str], open_after: usize, close: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = open_after;
    let mut depth = 0usize;
    for (j, &t) in tokens.iter().enumerate().take(close).skip(open_after) {
        match t {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            ";" if depth == 0 => {
                out.push((start, j));
                start = j + 1;
            }
            _ => {}
        }
    }
    if start < close && tokens[start..close].iter().any(|t| significant(t)) {
        out.push((start, close));
    }
    out
}

fn header_matrix_order(
    tokens: &[&str],
    block_start: usize,
    block_kw: usize,
    next: &impl Fn(usize) -> Option<usize>,
    matching: &impl Fn(usize) -> Option<usize>,
) -> MatrixOrder {
    let mut order = MatrixOrder::ColumnMajor;
    let mut j = block_start;
    while j < block_kw {
        if tokens[j] == "layout"
            && let Some(open) = next(j).filter(|&k| tokens[k] == "(")
            && let Some(close) = matching(open)
        {
            if let Some(found) = parse_layout_qual(tokens, j, open, close).matrix_order {
                order = found;
            }
            j = close + 1;
            continue;
        }
        if tokens[j] == "row_major" {
            order = MatrixOrder::RowMajor;
        } else if tokens[j] == "column_major" {
            order = MatrixOrder::ColumnMajor;
        }
        j += 1;
    }
    order
}

struct LayoutQual<'a> {
    spans: Vec<(usize, usize)>,
    first_open: usize,
    has_offset: bool,
    offset_at: usize,
    offset: Option<Vec<&'a str>>,
    align_at: Option<usize>,
    align: Option<Option<Vec<&'a str>>>,
    matrix_order: Option<MatrixOrder>,
    matrix_order_at: Option<usize>,
}

impl<'a> LayoutQual<'a> {
    fn merge(&mut self, other: LayoutQual<'a>) {
        self.spans.extend(other.spans);
        if other.has_offset {
            self.has_offset = true;
            self.offset_at = other.offset_at;
            self.offset = other.offset;
        }
        if other.align.is_some() {
            self.align_at = other.align_at;
            self.align = other.align;
        }
        if other.matrix_order.is_some() {
            self.matrix_order = other.matrix_order;
            self.matrix_order_at = other.matrix_order_at;
        }
    }
}

enum TypeSpec {
    Named {
        name_at: usize,
        dims: Vec<Option<u32>>,
    },
    InlineStruct {
        open: usize,
        close: usize,
        dims: Vec<Option<u32>>,
    },
}

struct Declarator<'a> {
    name: &'a str,
    array_dims: Vec<Option<u32>>,
    comma_at: Option<usize>,
}

struct MemberDecl<'a> {
    layout_qual: Option<LayoutQual<'a>>,
    member_quals: Vec<usize>,
    matrix_order: Option<MatrixOrder>,
    matrix_order_at: Option<usize>,
    type_at: usize,
    type_spec: TypeSpec,
    declarators: Vec<Declarator<'a>>,
}

fn parse_member_decl<'a>(
    tokens: &[&'a str],
    words: &[usize],
    matching: &impl Fn(usize) -> Option<usize>,
    consts: &BTreeMap<&'a str, IntConst<'a>>,
) -> Option<MemberDecl<'a>> {
    let mut k = 0usize;
    let mut layout_qual: Option<LayoutQual<'a>> = None;
    let mut member_quals = Vec::new();
    let mut matrix_order = None;
    let mut matrix_order_at = None;
    while let Some(&tok_idx) = words.get(k) {
        match tokens[tok_idx] {
            "layout" => {
                let open = *words.get(k + 1).filter(|&&j| tokens[j] == "(")?;
                let close = matching(open)?;
                let close_pos = words.iter().position(|&x| x == close)?;
                let qual = parse_layout_qual(tokens, tok_idx, open, close);
                if qual.matrix_order.is_some() {
                    matrix_order = qual.matrix_order;
                    matrix_order_at = qual.matrix_order_at;
                }
                if let Some(existing) = &mut layout_qual {
                    existing.merge(qual);
                } else {
                    layout_qual = Some(qual);
                }
                k = close_pos + 1;
            }
            "row_major" => {
                matrix_order = Some(MatrixOrder::RowMajor);
                matrix_order_at = Some(tok_idx);
                member_quals.push(tok_idx);
                k += 1;
            }
            "column_major" => {
                matrix_order = Some(MatrixOrder::ColumnMajor);
                matrix_order_at = Some(tok_idx);
                member_quals.push(tok_idx);
                k += 1;
            }
            "readonly" | "writeonly" | "coherent" | "volatile" | "restrict" | "highp"
            | "mediump" | "lowp" | "precise" => {
                member_quals.push(tok_idx);
                k += 1;
            }
            _ => break,
        }
    }
    let &type_at = words.get(k)?;
    let (type_spec, mut at) = if tokens[type_at] == "struct" {
        let mut cursor = k + 1;
        // Optional struct name before `{`.
        if words.get(cursor).is_some_and(|&j| is_ident(tokens[j])) {
            cursor += 1;
        }
        let open = *words.get(cursor).filter(|&&j| tokens[j] == "{")?;
        let close = matching(open)?;
        let close_pos = words.iter().position(|&x| x == close)?;
        let (dims, next_pos) = parse_array_dims(tokens, words, close_pos + 1, matching, consts)?;
        (TypeSpec::InlineStruct { open, close, dims }, next_pos)
    } else if is_ident(tokens[type_at]) {
        let (dims, next_pos) = parse_array_dims(tokens, words, k + 1, matching, consts)?;
        (
            TypeSpec::Named {
                name_at: type_at,
                dims,
            },
            next_pos,
        )
    } else {
        return None;
    };

    let mut declarators = Vec::new();
    let mut prev_comma = None;
    while at < words.len() {
        let &name_tok = words.get(at)?;
        let name = tokens[name_tok];
        if !is_ident(name) {
            return None;
        }
        let (dims, next_pos) = parse_array_dims(tokens, words, at + 1, matching, consts)?;
        declarators.push(Declarator {
            name,
            array_dims: dims,
            comma_at: prev_comma,
        });
        at = next_pos;
        if let Some(&comma_tok) = words.get(at).filter(|&&j| tokens[j] == ",") {
            prev_comma = Some(comma_tok);
            at += 1;
        } else {
            break;
        }
    }
    if declarators.is_empty() {
        return None;
    }
    Some(MemberDecl {
        layout_qual,
        member_quals,
        matrix_order,
        matrix_order_at,
        type_at,
        type_spec,
        declarators,
    })
}

fn parse_layout_qual<'a>(
    tokens: &[&'a str],
    layout_at: usize,
    open: usize,
    close: usize,
) -> LayoutQual<'a> {
    let mut has_offset = false;
    let mut offset_at = layout_at;
    let mut offset = None;
    let mut align_at = None;
    let mut align = None;
    let mut matrix_order = None;
    let mut matrix_order_at = None;

    let inner: Vec<usize> = (open + 1..close)
        .filter(|&j| significant(tokens[j]))
        .collect();
    let mut start = 0usize;
    let mut pdepth = 0usize;
    let mut parts = Vec::new();
    for (idx, &tok_idx) in inner.iter().enumerate() {
        match tokens[tok_idx] {
            "(" => pdepth += 1,
            ")" => pdepth = pdepth.saturating_sub(1),
            "," if pdepth == 0 => {
                parts.push(&inner[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < inner.len() {
        parts.push(&inner[start..]);
    }

    for part in parts {
        let Some(&first) = part.first() else {
            continue;
        };
        match tokens[first] {
            "offset" => {
                has_offset = true;
                offset_at = first;
                if part.get(1).is_some_and(|&eq| tokens[eq] == "=") && part.len() > 2 {
                    offset = Some(part[2..].iter().map(|&j| tokens[j]).collect());
                } else {
                    offset = None;
                }
            }
            "align" => {
                align_at = Some(first);
                if part.get(1).is_some_and(|&eq| tokens[eq] == "=") && part.len() > 2 {
                    align = Some(Some(part[2..].iter().map(|&j| tokens[j]).collect()));
                } else {
                    align = Some(None);
                }
            }
            "row_major" => {
                matrix_order = Some(MatrixOrder::RowMajor);
                matrix_order_at = Some(first);
            }
            "column_major" => {
                matrix_order = Some(MatrixOrder::ColumnMajor);
                matrix_order_at = Some(first);
            }
            _ => {}
        }
    }

    LayoutQual {
        spans: vec![(layout_at, close)],
        first_open: open,
        has_offset,
        offset_at,
        offset,
        align_at,
        align,
        matrix_order,
        matrix_order_at,
    }
}

/// Parse zero or more trailing `[...]` array specifiers starting at `words[pos]`.
/// Returns `None` inside the `Vec` for a runtime-sized `[]` or non-constant length.
fn parse_array_dims<'a>(
    tokens: &[&'a str],
    words: &[usize],
    mut pos: usize,
    matching: &impl Fn(usize) -> Option<usize>,
    consts: &BTreeMap<&'a str, IntConst<'a>>,
) -> Option<(Vec<Option<u32>>, usize)> {
    let mut dims = Vec::new();
    while let Some(&open) = words.get(pos).filter(|&&j| tokens[j] == "[") {
        let close = matching(open)?;
        let close_pos = words.iter().position(|&x| x == close)?;
        let len_words: Vec<&str> = words[pos + 1..close_pos]
            .iter()
            .map(|&j| tokens[j])
            .collect();
        let size = if len_words.is_empty() {
            None
        } else {
            eval_int_const(&len_words, consts, false)
        };
        dims.push(size);
        pos = close_pos + 1;
    }
    Some((dims, pos))
}

fn array_align(elem_align: u32, layout: BlockLayout, is_array: bool) -> u32 {
    if is_array && layout == BlockLayout::Std140 {
        elem_align.max(16)
    } else {
        elem_align
    }
}

fn apply_array_dims(
    mut elem: MemberLayout,
    dims: &[Option<u32>],
    layout: BlockLayout,
) -> Option<MemberLayout> {
    // Innermost dimension applies first.
    for &dim in dims.iter().rev() {
        let count = dim?;
        let align = array_align(elem.align, layout, true);
        let stride = elem.size.checked_next_multiple_of(align)?;
        let size = count.checked_mul(stride)?;
        let naga_align = array_align(elem.naga_align, layout, true);
        let naga_stride = elem.naga_size.checked_next_multiple_of(naga_align)?;
        let naga_size = count.checked_mul(naga_stride)?;
        elem = MemberLayout {
            align,
            size,
            naga_align,
            naga_size,
            naga_inner_mismatch: elem.naga_inner_mismatch,
            has_matrix: elem.has_matrix,
        };
    }
    Some(elem)
}

#[allow(clippy::too_many_arguments)]
fn advance_declarators_with_padding(
    tokens: &[&str],
    parsed: &MemberDecl<'_>,
    mut std_pos: u32,
    mut naga_pos: u32,
    base_layout: MemberLayout,
    layout: BlockLayout,
    pad_counter: &mut usize,
    used_names: &BTreeSet<&str>,
    replace: &mut BTreeMap<usize, String>,
    changed: &mut bool,
    line_of: &impl Fn(usize, String) -> Error,
    errors: &mut Vec<Error>,
) -> Option<(u32, u32)> {
    for (idx, decl) in parsed.declarators.iter().enumerate() {
        let is_array = !decl.array_dims.is_empty();
        let m_std_align = array_align(base_layout.align, layout, is_array);
        let m_naga_align = array_align(base_layout.naga_align, layout, is_array);
        let std_start = std_pos.checked_next_multiple_of(m_std_align)?;
        let naga_start = naga_pos.checked_next_multiple_of(m_naga_align)?;
        if idx > 0 && layout == BlockLayout::Std140 && naga_start < std_start {
            let TypeSpec::Named { name_at, .. } = parsed.type_spec else {
                errors.push(line_of(
                    parsed.type_at,
                    format!(
                        "buffer member `{}`: multiple declarators of an inline struct need separate declarations in `std140`",
                        decl.name
                    ),
                ));
                return None;
            };
            let comma_at = decl.comma_at?;
            let gap = std_start - naga_pos;
            if !gap.is_multiple_of(4) {
                errors.push(line_of(
                    comma_at,
                    format!(
                        "buffer member `{}`: cannot pad {gap} bytes for `std140` alignment",
                        decl.name
                    ),
                ));
                return None;
            }
            let Some(pad) = emit_padding(layout, naga_pos, std_start, pad_counter, used_names)
            else {
                errors.push(line_of(
                    comma_at,
                    format!(
                        "buffer member `{}`: padding for `std140` alignment overflows 32-bit layout",
                        decl.name
                    ),
                ));
                return None;
            };
            let mut split = String::from("; ");
            split.push_str(&pad);
            for &q in &parsed.member_quals {
                split.push_str(tokens[q]);
                split.push(' ');
            }
            split.push_str(tokens[name_at]);
            replace.insert(comma_at, split);
            *changed = true;
            naga_pos = std_start;
        } else {
            naga_pos = naga_start;
        }
        let total = apply_array_dims(base_layout, &decl.array_dims, layout)?;
        std_pos = std_start.checked_add(total.size)?;
        naga_pos = naga_pos.checked_add(total.naga_size)?;
    }
    Some((std_pos, naga_pos))
}

#[allow(clippy::too_many_arguments)]
fn type_layout<'a>(
    tokens: &[&'a str],
    spec: &TypeSpec,
    layout: BlockLayout,
    structs: &BTreeMap<&'a str, StructDef>,
    consts: &BTreeMap<&'a str, IntConst<'a>>,
    matching: &impl Fn(usize) -> Option<usize>,
    visiting: &mut Vec<&'a str>,
    cache: &mut BTreeMap<&'a str, Option<MemberLayout>>,
) -> Option<MemberLayout> {
    let (base, dims) = match spec {
        TypeSpec::Named { name_at, dims } => {
            let name = tokens[*name_at];
            let b = if let Some(b) = builtin_layout(name, layout) {
                b
            } else if let Some(&cached) = cache.get(name) {
                cached?
            } else {
                let def = structs.get(name)?;
                if visiting.contains(&name) {
                    return None;
                }
                visiting.push(name);
                let result = struct_body_layout(
                    tokens,
                    &def.members,
                    layout,
                    structs,
                    consts,
                    matching,
                    visiting,
                    cache,
                );
                visiting.pop();
                cache.insert(name, result);
                result?
            };
            (b, dims.as_slice())
        }
        TypeSpec::InlineStruct { open, close, dims } => {
            let members = split_statements(tokens, open + 1, *close);
            let b = struct_body_layout(
                tokens, &members, layout, structs, consts, matching, visiting, cache,
            )?;
            (b, dims.as_slice())
        }
    };
    apply_array_dims(base, dims, layout)
}

#[allow(clippy::too_many_arguments)]
fn struct_body_layout<'a>(
    tokens: &[&'a str],
    members: &[(usize, usize)],
    layout: BlockLayout,
    structs: &BTreeMap<&'a str, StructDef>,
    consts: &BTreeMap<&'a str, IntConst<'a>>,
    matching: &impl Fn(usize) -> Option<usize>,
    visiting: &mut Vec<&'a str>,
    cache: &mut BTreeMap<&'a str, Option<MemberLayout>>,
) -> Option<MemberLayout> {
    let mut span = 0u32;
    let mut align = 1u32;
    let mut naga_span = 0u32;
    let mut naga_align = 1u32;
    let mut naga_inner_mismatch = false;
    let mut has_matrix = false;
    for &(stmt_start, stmt_end) in members {
        let words: Vec<usize> = (stmt_start..stmt_end)
            .filter(|&j| significant(tokens[j]))
            .collect();
        if words.is_empty() {
            continue;
        }
        let parsed = parse_member_decl(tokens, &words, matching, consts)?;
        if parsed.layout_qual.as_ref().is_some_and(|q| q.has_offset) {
            return None;
        }
        let base = type_layout(
            tokens,
            &parsed.type_spec,
            layout,
            structs,
            consts,
            matching,
            visiting,
            cache,
        )?;
        if parsed.matrix_order == Some(MatrixOrder::RowMajor) && base.has_matrix {
            return None;
        }
        has_matrix |= base.has_matrix;
        for decl in &parsed.declarators {
            let m = apply_array_dims(base, &decl.array_dims, layout)?;
            span = span.checked_next_multiple_of(m.align)?;
            naga_span = naga_span.checked_next_multiple_of(m.naga_align)?;
            if span != naga_span {
                naga_inner_mismatch = true;
            }
            naga_inner_mismatch |= m.naga_inner_mismatch;
            align = align.max(m.align);
            naga_align = naga_align.max(m.naga_align);
            span = span.checked_add(m.size)?;
            naga_span = naga_span.checked_add(m.naga_size)?;
        }
    }
    if layout == BlockLayout::Std140 {
        align = align.max(16);
    }
    span = span.checked_next_multiple_of(align)?;
    naga_span = naga_span.checked_next_multiple_of(naga_align)?;
    Some(MemberLayout {
        align,
        size: span,
        naga_align,
        naga_size: naga_span,
        naga_inner_mismatch,
        has_matrix,
    })
}

/// Scalar, vector, and column-major matrix base alignment and size matching naga 31.0.1's
/// `front/glsl/offset.rs`.
fn builtin_layout(ty: &str, layout: BlockLayout) -> Option<MemberLayout> {
    let vec_align = |n: u32, width: u32| -> Option<(u32, u32)> {
        let align = match n {
            2 => 2 * width,
            3 | 4 => 4 * width,
            _ => return None,
        };
        Some((align, n * width))
    };
    let mut has_matrix = false;
    let (align, size) = match ty {
        "int" | "uint" | "float" | "bool" => (4, 4),
        "double" | "int64_t" | "uint64_t" => (8, 8),
        "float16_t" | "int16_t" | "uint16_t" => (2, 2),
        _ if ty.starts_with("mat") || ty.starts_with("dmat") => {
            has_matrix = true;
            let (width, dims) = if let Some(d) = ty.strip_prefix("dmat") {
                (8u32, d)
            } else {
                (4u32, &ty[3..])
            };
            let (cols, rows) = match dims.split_once('x') {
                Some((c, r)) => (c.parse::<u32>().ok()?, r.parse::<u32>().ok()?),
                None => {
                    let n = dims.parse::<u32>().ok()?;
                    (n, n)
                }
            };
            if !(2..=4).contains(&cols) {
                return None;
            }
            let (mut a, _) = vec_align(rows, width)?;
            if layout == BlockLayout::Std140 {
                a = a.max(16);
            }
            (a, a * cols)
        }
        _ => {
            let (width, rest) = if let Some(r) = ty.strip_prefix("dvec") {
                (8u32, r)
            } else if let Some(r) = ty
                .strip_prefix("f16vec")
                .or_else(|| ty.strip_prefix("i16vec"))
                .or_else(|| ty.strip_prefix("u16vec"))
            {
                (2u32, r)
            } else {
                let r = ty
                    .strip_prefix(['i', 'u', 'b'])
                    .unwrap_or(ty)
                    .strip_prefix("vec")?;
                (4u32, r)
            };
            vec_align(rest.parse::<u32>().ok()?, width)?
        }
    };
    Some(MemberLayout {
        align,
        size,
        naga_align: align,
        naga_size: size,
        naga_inner_mismatch: false,
        has_matrix,
    })
}

fn fresh_pad_name(counter: &mut usize, suffix: &str, used_names: &BTreeSet<&str>) -> String {
    loop {
        let id = *counter;
        *counter += 1;
        let name = if suffix.is_empty() {
            format!("hz_pad_{id}")
        } else {
            format!("hz_pad_{id}_{suffix}")
        };
        if !used_names.contains(name.as_str()) {
            return name;
        }
    }
}

/// Emit `hz_pad_*` members on a single line covering `[cur, target)`.
/// Returns `None` if `std140` alignment rounding overflows `u32`.
fn emit_padding(
    layout: BlockLayout,
    cur: u32,
    target: u32,
    counter: &mut usize,
    used_names: &BTreeSet<&str>,
) -> Option<String> {
    let gap = target.checked_sub(cur)?;
    let mut out = String::new();
    match layout {
        BlockLayout::Std430 => {
            let count = gap / 4;
            let name = fresh_pad_name(counter, "", used_names);
            if count == 1 {
                write!(out, "uint {name}; ").unwrap();
            } else {
                write!(out, "uint {name}[{count}]; ").unwrap();
            }
        }
        BlockLayout::Std140 => {
            let mut pos = cur;
            let head_end = target.min(pos.checked_next_multiple_of(16)?);
            while pos < head_end {
                let name = fresh_pad_name(counter, "s", used_names);
                write!(out, "uint {name}; ").unwrap();
                pos += 4;
            }
            let vecs = (target - pos) / 16;
            if vecs == 1 {
                let name = fresh_pad_name(counter, "v", used_names);
                write!(out, "uvec4 {name}; ").unwrap();
                pos += 16;
            } else if vecs > 1 {
                let name = fresh_pad_name(counter, "v", used_names);
                write!(out, "uvec4 {name}[{vecs}]; ").unwrap();
                pos += vecs * 16;
            }
            while pos < target {
                let name = fresh_pad_name(counter, "s", used_names);
                write!(out, "uint {name}; ").unwrap();
                pos += 4;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::rewrite;
    use crate::pack::tests::zip;
    use crate::{Macros, Pack, preprocess};

    fn run(source: &str) -> (Option<String>, Vec<super::Error>) {
        let pack =
            Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", source)])).unwrap();
        let stage = preprocess(&pack, "deferred_a.csh", &Macros::standard());
        let (rewritten, errors) = rewrite(&stage);
        (rewritten.map(|p| p.code), errors)
    }

    #[test]
    fn preserves_line_count_on_multiline_layout_qualifier() {
        let source = "#version 460\n\
                      layout(local_size_x = 64) in;\n\
                      layout(std430, binding = 1) buffer Lists {\n\
                          uint count;\n\
                          layout(\n\
                              offset = 1024\n\
                          ) uint items[];\n\
                      } lists;\n\
                      void main() {}\n";
        let (out, errors) = run(source);
        assert!(errors.is_empty(), "{errors:?}");
        let out = out.unwrap();
        assert_eq!(out.lines().count(), source.lines().count(), "{out}");
        assert!(out.contains("uint hz_pad_0[255];"), "{out}");
        assert!(!out.contains("offset"), "{out}");
    }

    #[test]
    fn rejects_invalid_misaligned_and_overlapping_offsets() {
        let cases = [
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset = -4) uint b; };",
                "not a constant non-negative byte offset",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset = UNDEF) uint b; };",
                "not a constant non-negative byte offset",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset = 1025) uint b; };",
                "not aligned to 4 bytes",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset = 8) vec4 b; };",
                "not aligned to 16 bytes",
            ),
            (
                "layout(std140, binding = 1) buffer B { uint a; layout(offset = 8) uint b[2]; };",
                "not aligned to 16 bytes",
            ),
            (
                "layout(std430, binding = 1) buffer B { vec3 a; layout(offset = 8) uint b; };",
                "overlaps previous member ending at byte 12",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a[]; layout(offset = 64) uint b; };",
                "unknown size",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset) uint b; };",
                "needs a value",
            ),
            (
                "layout(std430, binding = 1) buffer B { uint a; layout(offset = 16, align = 3) uint b; };",
                "positive power of two",
            ),
        ];
        for (block, expected) in cases {
            let src =
                format!("#version 460\nlayout(local_size_x = 1) in;\n{block}\nvoid main() {{}}\n");
            let (_, errors) = run(&src);
            assert!(
                errors.iter().any(|e| e.message.contains(expected)),
                "expected {expected:?} for {block}, got {errors:?}"
            );
        }
    }

    #[test]
    fn no_change_without_offset_qualifier() {
        let src = "#version 460\nlayout(local_size_x = 1) in;\n\
                   layout(std430, binding = 1) buffer B { uint a; uint b[]; };\nvoid main() {}\n";
        let (out, errors) = run(src);
        assert!(out.is_none());
        assert!(errors.is_empty());
    }

    #[test]
    fn std140_uniform_block_offset_uses_exact_scalar_and_vec4_padding() {
        let src = "#version 460\n\
                   layout(std140, binding = 0) uniform Frame {\n\
                       uint count;\n\
                       layout(offset = 12) uint small;\n\
                       layout(offset = 1024) vec4 items[2];\n\
                   } frame;\n\
                   void main() {}\n";
        let (out, errors) = run(src);
        assert!(errors.is_empty(), "{errors:?}");
        let out = out.unwrap();
        assert_eq!(out.lines().count(), src.lines().count(), "{out}");
        assert!(out.contains("uint hz_pad_0_s; uint hz_pad_1_s;"), "{out}");
        assert!(out.contains("uvec4 hz_pad_2_v[63];"), "{out}");
        assert!(!out.contains("offset"), "{out}");
    }

    #[test]
    fn align_rounds_offset_up_after_validating_base_alignment() {
        let src = "#version 460\n\
                   layout(local_size_x = 1) in;\n\
                   layout(std430, binding = 1) buffer B {\n\
                       layout(offset = 4, align = 16) uint value;\n\
                       layout(offset = 24) uint next;\n\
                   } b;\n\
                   void main() {}\n";
        let (out, errors) = run(src);
        assert!(errors.is_empty(), "{errors:?}");
        let out = out.unwrap();
        assert!(out.contains("uint hz_pad_0[4];"), "{out}");
        assert!(out.contains("uint hz_pad_1;"), "{out}");

        // Invalid base alignment is still rejected even when `align` is set.
        let bad_base = "#version 460\nlayout(local_size_x = 1) in;\n\
                        layout(std430, binding = 1) buffer B { layout(offset = 5, align = 16) uint v; };\n\
                        void main() {}\n";
        let (_, errors) = run(bad_base);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("not aligned to 4 bytes")),
            "{errors:?}"
        );

        // Requested offset overlapping previous member is still rejected even if `align` rounds past it.
        let overlap = "#version 460\nlayout(local_size_x = 1) in;\n\
                       layout(std430, binding = 1) buffer B { vec3 a; layout(offset = 8, align = 16) uint b; };\n\
                       void main() {}\n";
        let (_, errors) = run(overlap);
        assert!(
            errors.iter().any(|e| e
                .message
                .contains("overlaps previous member ending at byte 12")),
            "{errors:?}"
        );

        // Rounding `offset` up to `align` past u32::MAX returns a located error.
        let overflow = "#version 460\nlayout(local_size_x = 1) in;\n\
                        layout(std430, binding = 1) buffer B { layout(offset = 4294967284u, align = 16) uint v; };\n\
                        void main() {}\n";
        let (_, errors) = run(overflow);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("overflows 32-bit offset")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_row_major_with_layout_offset() {
        let cases = [
            "layout(std430, binding = 1) buffer B { layout(offset = 16, row_major) mat2x3 m; uint tail; };",
            "layout(row_major, std430, binding = 1) buffer B { uint a; layout(offset = 16) mat2x3 m; uint tail; };",
            "layout(std430, binding = 1) buffer B { layout(offset = 16) layout(row_major) mat2x3 m; uint tail; };",
            "layout(std430, binding = 1) buffer B { layout(row_major) mat2x3 m; layout(offset = 64) uint tail; };",
            "layout(std430, binding = 1) buffer B { layout(offset = 16) row_major mat2x3 m; uint tail; };",
        ];
        for block in cases {
            let src =
                format!("#version 460\nlayout(local_size_x = 1) in;\n{block}\nvoid main() {{}}\n");
            let (_, errors) = run(&src);
            assert!(
                errors.iter().any(|e| e.message.contains("row_major")),
                "expected row_major error for {block}, got {errors:?}"
            );
        }

        // Explicit `column_major` override matches naga's storage order and is accepted.
        let ok = "#version 460\nlayout(local_size_x = 1) in;\n\
                  layout(row_major, std430, binding = 1) buffer B {\n\
                      layout(offset = 16, column_major) mat2x3 m;\n\
                      layout(offset = 48) uint tail;\n\
                  };\nvoid main() {}\n";
        let (out, errors) = run(ok);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(out.is_some());
    }

    #[test]
    fn merges_multiple_layout_qualifiers_on_one_member() {
        for quals in [
            "layout(offset = 4) layout(align = 16)",
            "layout(align = 16) layout(offset = 4)",
        ] {
            let src = format!(
                "#version 460\nlayout(local_size_x = 1) in;\n\
                 layout(std430, binding = 1) buffer B {{ {quals} uint value; }};\n\
                 void main() {{}}\n"
            );
            let (out, errors) = run(&src);
            assert!(errors.is_empty(), "{quals}: {errors:?}");
            let out = out.unwrap();
            assert!(!out.contains("layout(offset"), "{quals}: {out}");
            assert!(!out.contains("layout(align"), "{quals}: {out}");
            assert!(out.contains("uint hz_pad_0[4];"), "{quals}: {out}");
        }
    }

    #[test]
    fn caches_struct_layouts_on_diamond_dag() {
        use std::fmt::Write as _;
        let mut src = String::from("#version 460\nlayout(local_size_x = 1) in;\n");
        src.push_str("struct S0 { uint x; };\n");
        for k in 1..=24 {
            writeln!(src, "struct S{k} {{ S{} a; S{} b; }};", k - 1, k - 1).unwrap();
        }
        src.push_str(
            "layout(std430, binding = 1) buffer B { S24 big; layout(offset = 67108864) uint tail; };\n\
             void main() {}\n",
        );
        let (out, errors) = run(&src);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(out.is_some());
    }

    #[test]
    fn std140_struct_alignment_validation_and_nested_rejection() {
        let misalign = "#version 460\nlayout(local_size_x = 1) in;\n\
                        struct S { uint x; };\n\
                        layout(std140, binding = 0) uniform U { layout(offset = 24) S s; };\n\
                        void main() {}\n";
        let (_, errors) = run(misalign);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("not aligned to 16 bytes")),
            "{errors:?}"
        );

        let overlap = "#version 460\nlayout(local_size_x = 1) in;\n\
                       struct S { uint x; };\n\
                       layout(std140, binding = 0) uniform U { S s; layout(offset = 8) uint b; };\n\
                       void main() {}\n";
        let (_, errors) = run(overlap);
        assert!(
            errors.iter().any(|e| e
                .message
                .contains("overlaps previous member ending at byte 16")),
            "{errors:?}"
        );

        let nested = "#version 460\nlayout(local_size_x = 1) in;\n\
                      struct Inner { uint x; };\n\
                      struct Outer { uint a; Inner inner; };\n\
                      layout(std140, binding = 0) uniform U { Outer o; layout(offset = 32) uint b; };\n\
                      void main() {}\n";
        let (_, errors) = run(nested);
        assert!(
            errors.iter().any(|e| e.message.contains("nested struct")),
            "{errors:?}"
        );
    }

    #[test]
    fn std140_padding_near_u32_max_errors_instead_of_overflowing() {
        let src = "#version 460\nlayout(local_size_x = 1) in;\n\
                   layout(std140, binding = 0) buffer B {\n\
                       layout(offset = 4294967280u) uint a;\n\
                       layout(offset = 4294967288u) uint b;\n\
                   };\nvoid main() {}\n";
        let (_, errors) = run(src);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("overflows 32-bit std140 layout")),
            "{errors:?}"
        );
    }
}
