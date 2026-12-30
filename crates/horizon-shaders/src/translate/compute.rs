//! Compute dispatch, work group dimensions and integer constant evaluation.
use super::{
    BTreeMap, ComputeProgram, Error, Image, Interface, MAX_WORK_GROUPS_PER_DIMENSION, Preprocessed,
    Sampler, ShaderStage, Stage, anonymous_structs, atomic_vectors, bind_images, block_layout,
    buffer_bools, buffer_offsets, compile, defaults, mark_atomic, ordering, reflected_uniforms,
    resources, scan,
};
use std::fmt::Write;

pub(crate) fn translate_compute_dispatch(
    compute: &Preprocessed,
    indirect: Option<crate::IndirectDispatch>,
) -> Result<ComputeProgram, Vec<Error>> {
    let named = anonymous_structs::name(&compute.code).map(|code| Preprocessed {
        code,
        ..compute.clone()
    });
    let compute = named.as_ref().unwrap_or(compute);
    let (offset_rewritten, offset_errors) = buffer_offsets::rewrite(compute);
    let compute = offset_rewritten.as_ref().unwrap_or(compute);
    let split = atomic_vectors::rewrite(compute);
    let compute = split.as_ref().unwrap_or(compute);
    let (bools, bool_errors) = buffer_bools::rewrite(compute);
    let compute = bools.as_ref().unwrap_or(compute);
    let mut c = Stage::scan(compute, ShaderStage::Compute);
    let mut errors = std::mem::take(&mut c.errors);
    errors.extend(offset_errors);
    errors.extend(bool_errors);
    let mut uniforms: BTreeMap<String, String> = BTreeMap::new();
    for (name, ty, _) in &c.uniforms {
        uniforms.insert(name.clone(), ty.clone());
    }
    let samplers: Vec<Sampler> = c
        .samplers
        .iter()
        .map(|(name, ty)| (name, ty))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .enumerate()
        .map(|(i, (name, ty))| Sampler {
            name: name.clone(),
            ty: ty.clone(),
            binding: 1 + 2 * i as u32,
        })
        .collect();
    let mut images = bind_images([&c, &c], samplers.len());
    // `workGroups` is an ivec3, `workGroupsRender` a vec2 (a third number, the depth of a 2D
    // render, is taken as 1); anything else is not understood rather than guessed.
    let mut sizes = |name: &str, counts: &[usize]| {
        let v = constant(&c, name)?;
        if !counts.contains(&v.len()) {
            errors.push(Error {
                file: compute.files.first().cloned().unwrap_or_default(),
                line: 0,
                message: format!("`{name}` must have {counts:?} numbers, not {}", v.len()),
            });
            return None;
        }
        Some(v)
    };
    let mut work_groups = if indirect.is_none() {
        sizes("workGroups", &[3]).map(|v| [v[0] as u32, v[1] as u32, v[2] as u32])
    } else {
        None
    };
    let work_groups_render = if indirect.is_none() {
        sizes("workGroupsRender", &[2, 3]).map_or([1.0, 1.0], |v| [v[0] as f32, v[1] as f32])
    } else {
        [1.0, 1.0]
    };
    let code = c.rewrite(&samplers, &uniforms);
    let mut folded = None;
    let code = match work_groups.map(|g| fold_work_groups(&code, g)) {
        Some(Ok(Some((code, fold)))) => {
            work_groups = Some(fold.dispatch);
            folded = Some(fold);
            code
        }
        Some(Err(message)) => {
            errors.push(Error {
                file: compute.files.first().cloned().unwrap_or_default(),
                line: 0,
                message,
            });
            code
        }
        _ => code,
    };
    let code = work_group_size(&code).unwrap_or_else(|message| {
        errors.push(Error {
            file: compute.files.first().cloned().unwrap_or_default(),
            line: 0,
            message,
        });
        code
    });
    let code = ordering::barriers_after_atomics(&code).unwrap_or(code);
    let declared: Vec<(String, bool)> = c
        .images
        .iter()
        .map(|i| (i.name.clone(), i.coherent))
        .collect();
    let before = ordering::snapshots(&code, &declared);
    let code = ordering::read_before(&code, &before);
    for name in before {
        let image = images.iter().find(|i| i.name == name).expect("declared");
        let copy = Image {
            name: ordering::before_name(&name),
            ty: image.ty.clone(),
            format: image.format.clone(),
            access: String::new(),
            binding: 1 + 2 * samplers.len() as u32 + images.len() as u32,
            before: Some(name),
        };
        images.push(copy);
    }
    let mut main = String::from("\nvoid main() {\n");
    if let Some(fold) = &folded {
        main.push_str(&fold.unfold());
    }
    main.push_str(
        "    hz_Fog = hz_FogParameters(hz_fog_color, hz_fog.x, hz_fog.y, hz_fog.z, hz_fog.w);\n",
    );
    for name in &c.inits {
        writeln!(main, "    {name} = hz_init_{name}();").unwrap();
    }
    main.push_str("    hz_main();\n}\n");
    let mut header = resources(&uniforms, &samplers, &images) + &c.prelude();
    if folded.is_some() {
        header.push_str("uvec3 hz_WorkGroupID;\n");
    }
    let text = format!("{header}{code}{main}");
    if !errors.is_empty() {
        return Err(errors);
    }
    let module = compile(&c, &text, header.lines().count()).map_err(|e| {
        errors.extend(e);
        std::mem::take(&mut errors)
    })?;
    let (uniform_size, offsets) = block_layout(&module);
    let (initial_values, notes) = defaults::merge([(&c, &module)])?;
    let mut interface = Interface {
        uniform_size,
        initial_values,
        uniforms: reflected_uniforms(offsets, &uniforms),
        samplers,
        outputs: Vec::new(),
        draw: false,
        images,
        buffers: c.buffers.iter().copied().collect(),
    };
    mark_atomic(&module, &mut interface.images);
    Ok(ComputeProgram {
        notes,
        module,
        interface,
        work_groups,
        work_groups_render,
        indirect,
    })
}

/// A `workGroups` over [`MAX_WORK_GROUPS_PER_DIMENSION`] in some dimension, run as the same
/// number of groups in the shape `dispatch`.
#[derive(Debug, PartialEq)]
struct Fold {
    groups: [u32; 3],
    dispatch: [u32; 3],
}

impl Fold {
    /// The start of `main`: the group's place in `groups`, from its linear index in `dispatch`.
    fn unfold(&self) -> String {
        let ([x, y, _], [a, b, _]) = (self.groups, self.dispatch);
        format!(
            "    uint hz_group = gl_WorkGroupID.x + {a}u * (gl_WorkGroupID.y + {b}u * gl_WorkGroupID.z);\n    \
             hz_WorkGroupID = uvec3(hz_group % {x}u, hz_group / {x}u % {y}u, hz_group / {}u);\n",
            x * y
        )
    }
}

/// `code` for a dispatch of `groups` laid out as a [`Fold`] when a dimension is over the limit:
/// `gl_WorkGroupID`, `gl_GlobalInvocationID` and `gl_NumWorkGroups` read what they would in
/// `groups`. The shape uses every group exactly, so no group returns early before a `barrier()`.
fn fold_work_groups(code: &str, groups: [u32; 3]) -> Result<Option<(String, Fold)>, String> {
    if groups.iter().all(|&n| n <= MAX_WORK_GROUPS_PER_DIMENSION) {
        return Ok(None);
    }
    let too_many = || {
        format!(
            "`workGroups` {groups:?} can't be dispatched: no shape of at most \
                 {MAX_WORK_GROUPS_PER_DIMENSION} per dimension holds them"
        )
    };
    let total = groups
        .iter()
        .try_fold(1u32, |t, &n| t.checked_mul(n))
        .ok_or_else(too_many)?;
    let divisor = |n: u32| {
        (1..=n.min(MAX_WORK_GROUPS_PER_DIMENSION))
            .rev()
            .find(|d| n.is_multiple_of(*d))
            .unwrap_or(1)
    };
    let a = divisor(total);
    let b = divisor(total / a);
    let c = total / a / b;
    if c > MAX_WORK_GROUPS_PER_DIMENSION {
        return Err(too_many());
    }
    let [x, y, z] = groups;
    let mut tokens: Vec<String> = crate::macros::lex(code)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for t in &mut tokens {
        match t.as_str() {
            "gl_WorkGroupID" => *t = "hz_WorkGroupID".to_owned(),
            "gl_GlobalInvocationID" => {
                *t = "(hz_WorkGroupID * gl_WorkGroupSize + gl_LocalInvocationID)".to_owned()
            }
            "gl_NumWorkGroups" => *t = format!("uvec3({x}u, {y}u, {z}u)"),
            _ => {}
        }
    }
    Ok(Some((
        tokens.concat(),
        Fold {
            groups,
            dispatch: [a, b, c],
        },
    )))
}

/// `code` with `gl_WorkGroupSize` written as the constant its `layout(local_size_*)` declares:
/// GLSL defines it so, and naga's HLSL writer has no such built-in.
pub(super) fn work_group_size(code: &str) -> Result<String, String> {
    let mut tokens: Vec<String> = crate::macros::lex(code)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut sizes = [1u32; 3];
    let axes = ["local_size_x", "local_size_y", "local_size_z"];
    let sig: Vec<usize> = (0..tokens.len())
        .filter(|&i| scan::significant(&tokens[i]))
        .collect();
    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    let mut folded_consts: BTreeMap<(usize, usize), String> = BTreeMap::new();
    {
        let token_refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
        let mut depth = 0usize;
        let mut k = 0usize;
        while k < sig.len() {
            let at = sig[k];
            match token_refs[at] {
                "{" => {
                    depth += 1;
                    k += 1;
                    continue;
                }
                "}" => {
                    depth = depth.saturating_sub(1);
                    k += 1;
                    continue;
                }
                "layout" if depth == 0 => {}
                _ => {
                    k += 1;
                    continue;
                }
            }
            if sig.get(k + 1).is_none_or(|&j| token_refs[j] != "(") {
                k += 1;
                continue;
            }
            let mut pdepth = 0usize;
            let Some(close_k) = (k + 1..sig.len()).find(|&idx| match token_refs[sig[idx]] {
                "(" => {
                    pdepth += 1;
                    false
                }
                ")" => {
                    pdepth -= 1;
                    pdepth == 0
                }
                _ => false,
            }) else {
                break;
            };
            let is_input_layout = sig.get(close_k + 1).is_some_and(|&j| token_refs[j] == "in")
                && sig.get(close_k + 2).is_some_and(|&j| token_refs[j] == ";");
            if !is_input_layout {
                k = close_k + 1;
                continue;
            }
            let consts = collect_int_consts(&token_refs[..at]);
            let inner = &sig[k + 2..close_k];
            let mut start = 0usize;
            let mut id_depth = 0usize;
            let mut entries = Vec::new();
            for (idx, &tok_idx) in inner.iter().enumerate() {
                match token_refs[tok_idx] {
                    "(" => id_depth += 1,
                    ")" => id_depth = id_depth.saturating_sub(1),
                    "," if id_depth == 0 => {
                        entries.push(&inner[start..idx]);
                        start = idx + 1;
                    }
                    _ => {}
                }
            }
            if start < inner.len() {
                entries.push(&inner[start..]);
            }
            for entry in entries {
                let Some(&name_at) = entry.first() else {
                    continue;
                };
                let Some(axis) = axes.iter().position(|a| token_refs[name_at] == *a) else {
                    continue;
                };
                if entry.get(1).is_none_or(|&e| token_refs[e] != "=") {
                    continue;
                }
                let expr = &entry[2..];
                let words: Vec<&str> = expr.iter().map(|&i| token_refs[i]).collect();
                let (value, folded) = eval_int_const_tracking(&words, &consts, true);
                let size = value.filter(|&n| n > 0).ok_or_else(|| {
                    format!("`{}` is not a size Horizon can work out", axes[axis])
                })?;
                sizes[axis] = size;
                folded_consts.extend(folded);
                if let (Some(&first), Some(&last)) = (expr.first(), expr.last()) {
                    replacements.push((first, last, size.to_string()));
                }
            }
            k = close_k + 3;
        }
    }
    // naga takes a number there: each expression (and any named const using
    // `gl_MaxComputeWorkGroupSize`) becomes its folded value.
    for ((first, last), value) in folded_consts {
        replacements.push((first, last, value));
    }
    for (first, last, value) in replacements {
        tokens[first] = value;
        for t in &mut tokens[first + 1..=last] {
            t.retain(|c| c == '\n');
        }
    }
    let value = format!("uvec3({}u, {}u, {}u)", sizes[0], sizes[1], sizes[2]);
    for t in &mut tokens {
        if t == "gl_WorkGroupSize" {
            *t = value.clone();
        }
    }
    Ok(tokens.concat())
}

#[derive(Clone, Debug)]
pub(super) struct IntConst<'a> {
    pub(super) is_unsigned: bool,
    pub(super) expr: Vec<&'a str>,
    pub(super) span: (usize, usize),
    /// Token index of the declared name; initializers only see constants declared before it.
    pub(super) name_at: usize,
}

/// Collect global `const int`/`const uint` scalar initializers visible in `tokens`.
pub(super) fn collect_int_consts<'a>(tokens: &[&'a str]) -> BTreeMap<&'a str, IntConst<'a>> {
    let mut consts = BTreeMap::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            "{" => {
                depth += 1;
                i += 1;
                continue;
            }
            "}" => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ if depth != 0 => {
                i += 1;
                continue;
            }
            _ => {}
        }
        let end = (i..tokens.len())
            .find(|&j| matches!(tokens[j], ";" | "{"))
            .unwrap_or(tokens.len());
        if tokens.get(end) == Some(&";") {
            let word_idx: Vec<usize> = (i..end).filter(|&j| scan::significant(tokens[j])).collect();
            let mut k = 0usize;
            if word_idx.first().is_some_and(|&j| tokens[j] == "const") {
                k += 1;
                while word_idx
                    .get(k)
                    .is_some_and(|&j| matches!(tokens[j], "highp" | "mediump" | "lowp"))
                {
                    k += 1;
                }
                if let Some(&ty_idx) = word_idx
                    .get(k)
                    .filter(|&&j| matches!(tokens[j], "int" | "uint"))
                {
                    let is_unsigned = tokens[ty_idx] == "uint";
                    k += 1;
                    // Split comma-separated declarators at paren depth 0.
                    let mut start = k;
                    let mut pdepth = 0usize;
                    let mut parts = Vec::new();
                    for (idx, &tok_idx) in word_idx.iter().enumerate().skip(k) {
                        match tokens[tok_idx] {
                            "(" | "[" => pdepth += 1,
                            ")" | "]" => pdepth = pdepth.saturating_sub(1),
                            "," if pdepth == 0 => {
                                parts.push(&word_idx[start..idx]);
                                start = idx + 1;
                            }
                            _ => {}
                        }
                    }
                    if start < word_idx.len() {
                        parts.push(&word_idx[start..]);
                    }
                    for part in parts {
                        if let [name_idx, eq_idx, expr_idx @ ..] = part
                            && tokens[*eq_idx] == "="
                            && scan::is_ident(tokens[*name_idx])
                            && let (Some(&first), Some(&last)) = (expr_idx.first(), expr_idx.last())
                        {
                            consts.insert(
                                tokens[*name_idx],
                                IntConst {
                                    is_unsigned,
                                    expr: expr_idx.iter().map(|&j| tokens[j]).collect(),
                                    span: (first, last),
                                    name_at: *name_idx,
                                },
                            );
                        }
                    }
                }
            }
            i = end + 1;
        } else {
            i = end;
        }
    }
    consts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConstVal {
    I32(i32),
    U32(u32),
}

impl ConstVal {
    fn as_i32(self) -> i32 {
        match self {
            Self::I32(v) => v,
            Self::U32(v) => v as i32,
        }
    }

    fn as_u32(self) -> u32 {
        match self {
            Self::I32(v) => v as u32,
            Self::U32(v) => v,
        }
    }

    fn to_declared(self, is_unsigned: bool) -> Self {
        if is_unsigned {
            Self::U32(self.as_u32())
        } else {
            Self::I32(self.as_i32())
        }
    }

    fn to_non_negative_u32(self) -> Option<u32> {
        match self {
            Self::I32(v) => u32::try_from(v).ok(),
            Self::U32(v) => Some(v),
        }
    }

    fn format_glsl(self) -> String {
        match self {
            Self::I32(v) => v.to_string(),
            Self::U32(v) => format!("{v}u"),
        }
    }

    fn shift_amount(self) -> Option<u32> {
        let n = self.to_non_negative_u32()?;
        (n < 32).then_some(n)
    }
}

/// Evaluate a GLSL integer constant expression to a `u32`, resolving named constants from `consts`.
pub(super) fn eval_int_const<'a>(
    words: &[&'a str],
    consts: &BTreeMap<&'a str, IntConst<'a>>,
    allow_work_group_max: bool,
) -> Option<u32> {
    eval_int_const_tracking(words, consts, allow_work_group_max).0
}

/// Evaluate a GLSL integer constant expression and return folded GLSL literals for any referenced
/// named constants whose initializer depended on `gl_MaxComputeWorkGroupSize`.
fn eval_int_const_tracking<'a>(
    words: &[&'a str],
    consts: &BTreeMap<&'a str, IntConst<'a>>,
    allow_work_group_max: bool,
) -> (Option<u32>, BTreeMap<(usize, usize), String>) {
    let mut visiting = Vec::new();
    let mut memo = BTreeMap::new();
    let mut used_max = false;
    let mut hit_depth_cap = false;
    let v = ConstantSize::eval_with(
        words,
        consts,
        allow_work_group_max,
        &mut visiting,
        &mut memo,
        &mut used_max,
        &mut hit_depth_cap,
        usize::MAX,
    );
    let mut folded = BTreeMap::new();
    if let Some(val) = v.and_then(ConstVal::to_non_negative_u32) {
        if used_max {
            for (name, entry) in memo {
                if let Some((cval, true)) = entry
                    && let Some(decl) = consts.get(name)
                {
                    folded.insert(decl.span, cval.format_glsl());
                }
            }
        }
        (Some(val), folded)
    } else {
        (None, folded)
    }
}

/// Parse a decimal, hexadecimal (`0x`), or octal (`0`) GLSL 32-bit integer literal with optional
/// `u`/`U` suffix, preserving signedness per GLSL 4.60, 4.1.3.
fn parse_int_literal(word: &str) -> Option<ConstVal> {
    let (digits, is_unsigned) =
        if let Some(d) = word.strip_suffix('u').or_else(|| word.strip_suffix('U')) {
            (d, true)
        } else {
            (word, false)
        };
    if digits.is_empty() {
        return None;
    }
    let (unsigned, is_hex_or_oct) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        if hex.is_empty() {
            return None;
        }
        (u32::from_str_radix(hex, 16).ok()?, true)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (u32::from_str_radix(digits, 8).ok()?, true)
    } else {
        (digits.parse::<u32>().ok()?, false)
    };
    if is_unsigned {
        Some(ConstVal::U32(unsigned))
    } else if let Ok(signed) = i32::try_from(unsigned) {
        Some(ConstVal::I32(signed))
    } else if is_hex_or_oct {
        Some(ConstVal::I32(unsigned as i32))
    } else {
        None
    }
}

/// An integer constant expression (GLSL 4.60, 4.4 and 4.4.1): 32-bit signed/unsigned integer
/// literals (decimal, hex, octal), named `const int`/`uint` identifiers, `| ^ & << >> + - * / %`,
/// unary `+ - ~`, brackets, `int()`/`uint()`, `min`, `max`, and optionally
/// `gl_MaxComputeWorkGroupSize` (`ivec3(1024, 1024, 64)`, the minimum GLSL requires, 7.3).
struct ConstantSize<'w, 'c> {
    words: &'w [&'c str],
    at: usize,
    consts: &'w BTreeMap<&'c str, IntConst<'c>>,
    allow_work_group_max: bool,
    visiting: &'w mut Vec<&'c str>,
    memo: &'w mut BTreeMap<&'c str, Option<(ConstVal, bool)>>,
    used_work_group_max: &'w mut bool,
    hit_depth_cap: &'w mut bool,
    /// Only constants whose declared name sits before this token index may be resolved.
    visible_before: usize,
}

const MAX_CONST_DEPTH: usize = 64;

impl<'w, 'c> ConstantSize<'w, 'c> {
    fn eval_with(
        words: &[&'c str],
        consts: &BTreeMap<&'c str, IntConst<'c>>,
        allow_work_group_max: bool,
        visiting: &mut Vec<&'c str>,
        memo: &mut BTreeMap<&'c str, Option<(ConstVal, bool)>>,
        used_work_group_max: &mut bool,
        hit_depth_cap: &mut bool,
        visible_before: usize,
    ) -> Option<ConstVal> {
        if visiting.len() >= MAX_CONST_DEPTH {
            *hit_depth_cap = true;
            return None;
        }
        let mut p = ConstantSize {
            words,
            at: 0,
            consts,
            allow_work_group_max,
            visiting,
            memo,
            used_work_group_max,
            hit_depth_cap,
            visible_before,
        };
        let v = p.bit_or()?;
        (p.at == words.len()).then_some(v)
    }

    fn peek(&self) -> Option<&'c str> {
        self.words.get(self.at).copied()
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.peek() == Some(word);
        self.at += usize::from(found);
        found
    }

    fn eat_pair(&mut self, a: &str, b: &str) -> bool {
        if self.words.get(self.at).copied() == Some(a)
            && self.words.get(self.at + 1).copied() == Some(b)
        {
            self.at += 2;
            true
        } else {
            false
        }
    }

    fn bit_or(&mut self) -> Option<ConstVal> {
        let mut v = self.bit_xor()?;
        while self.eat("|") {
            let rhs = self.bit_xor()?;
            v = match (v, rhs) {
                (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a | b),
                _ => ConstVal::U32(v.as_u32() | rhs.as_u32()),
            };
        }
        Some(v)
    }

    fn bit_xor(&mut self) -> Option<ConstVal> {
        let mut v = self.bit_and()?;
        while self.eat("^") {
            let rhs = self.bit_and()?;
            v = match (v, rhs) {
                (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a ^ b),
                _ => ConstVal::U32(v.as_u32() ^ rhs.as_u32()),
            };
        }
        Some(v)
    }

    fn bit_and(&mut self) -> Option<ConstVal> {
        let mut v = self.shift()?;
        while self.eat("&") {
            let rhs = self.shift()?;
            v = match (v, rhs) {
                (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a & b),
                _ => ConstVal::U32(v.as_u32() & rhs.as_u32()),
            };
        }
        Some(v)
    }

    fn shift(&mut self) -> Option<ConstVal> {
        let mut v = self.sum()?;
        loop {
            if self.eat_pair("<", "<") {
                let n = self.sum()?.shift_amount()?;
                v = match v {
                    ConstVal::I32(a) => ConstVal::I32(a.checked_shl(n)?),
                    ConstVal::U32(a) => ConstVal::U32(a.checked_shl(n)?),
                };
            } else if self.eat_pair(">", ">") {
                let n = self.sum()?.shift_amount()?;
                v = match v {
                    ConstVal::I32(a) => ConstVal::I32(a.checked_shr(n)?),
                    ConstVal::U32(a) => ConstVal::U32(a.checked_shr(n)?),
                };
            } else {
                return Some(v);
            }
        }
    }

    fn sum(&mut self) -> Option<ConstVal> {
        let mut v = self.product()?;
        loop {
            if self.eat("+") {
                let rhs = self.product()?;
                v = match (v, rhs) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a.checked_add(b)?),
                    _ => ConstVal::U32(v.as_u32().wrapping_add(rhs.as_u32())),
                };
            } else if self.eat("-") {
                let rhs = self.product()?;
                v = match (v, rhs) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a.checked_sub(b)?),
                    _ => ConstVal::U32(v.as_u32().wrapping_sub(rhs.as_u32())),
                };
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<ConstVal> {
        let mut v = self.unary()?;
        loop {
            if self.eat("*") {
                let rhs = self.unary()?;
                v = match (v, rhs) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a.checked_mul(b)?),
                    _ => ConstVal::U32(v.as_u32().wrapping_mul(rhs.as_u32())),
                };
            } else if self.eat("/") {
                let rhs = self.unary()?;
                v = match (v, rhs) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a.checked_div(b)?),
                    _ => ConstVal::U32(v.as_u32().checked_div(rhs.as_u32())?),
                };
            } else if self.eat("%") {
                let rhs = self.unary()?;
                v = match (v, rhs) {
                    (ConstVal::I32(a), ConstVal::I32(b)) => ConstVal::I32(a.checked_rem(b)?),
                    _ => ConstVal::U32(v.as_u32().checked_rem(rhs.as_u32())?),
                };
            } else {
                return Some(v);
            }
        }
    }

    fn unary(&mut self) -> Option<ConstVal> {
        if self.eat("-") {
            return match self.unary()? {
                ConstVal::I32(v) => v.checked_neg().map(ConstVal::I32),
                ConstVal::U32(v) => Some(ConstVal::U32(v.wrapping_neg())),
            };
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("~") {
            return Some(match self.unary()? {
                ConstVal::I32(v) => ConstVal::I32(!v),
                ConstVal::U32(v) => ConstVal::U32(!v),
            });
        }
        if self.eat("(") {
            let v = self.bit_or()?;
            return self.eat(")").then_some(v);
        }
        let word = self.peek()?;
        self.at += 1;
        match word {
            "min" | "max" => {
                if !self.eat("(") {
                    return None;
                }
                let a = self.bit_or()?;
                if !self.eat(",") {
                    return None;
                }
                let b = self.bit_or()?;
                if !self.eat(")") {
                    return None;
                }
                Some(match (a, b) {
                    (ConstVal::I32(x), ConstVal::I32(y)) => {
                        ConstVal::I32(if word == "min" { x.min(y) } else { x.max(y) })
                    }
                    _ => {
                        let (x, y) = (a.as_u32(), b.as_u32());
                        ConstVal::U32(if word == "min" { x.min(y) } else { x.max(y) })
                    }
                })
            }
            "int" | "uint" if self.eat("(") => {
                let v = self.bit_or()?;
                if !self.eat(")") {
                    return None;
                }
                Some(if word == "uint" {
                    ConstVal::U32(v.as_u32())
                } else {
                    ConstVal::I32(v.as_i32())
                })
            }
            "gl_MaxComputeWorkGroupSize" if self.allow_work_group_max => {
                if !self.eat(".") {
                    return None;
                }
                let axis = self.peek()?;
                self.at += 1;
                let value = match axis {
                    "x" => 1024,
                    "y" => 1024,
                    "z" => 64,
                    _ => return None,
                };
                *self.used_work_group_max = true;
                Some(ConstVal::I32(value))
            }
            ident if scan::is_ident(ident) => {
                let decl = self.consts.get(ident)?;
                if decl.name_at >= self.visible_before {
                    return None;
                }
                if let Some(&cached) = self.memo.get(ident) {
                    return cached.map(|(v, used)| {
                        *self.used_work_group_max |= used;
                        v
                    });
                }
                if self.visiting.contains(&ident) {
                    return None;
                }
                self.visiting.push(ident);
                let mut child_used = false;
                let mut child_depth_cap = false;
                let result = Self::eval_with(
                    &decl.expr,
                    self.consts,
                    self.allow_work_group_max,
                    self.visiting,
                    self.memo,
                    &mut child_used,
                    &mut child_depth_cap,
                    decl.name_at,
                )
                .map(|v| (v.to_declared(decl.is_unsigned), child_used));
                self.visiting.pop();
                if child_depth_cap {
                    *self.hit_depth_cap = true;
                } else {
                    self.memo.insert(ident, result);
                }
                result.map(|(v, used)| {
                    *self.used_work_group_max |= used;
                    v
                })
            }
            number => parse_int_literal(number),
        }
    }
}

/// The numbers of a constant's constructor, `const ivec3 name = ivec3(1, 2, 3);` → 1, 2, 3.
fn constant(stage: &Stage, name: &str) -> Option<Vec<f64>> {
    let at = stage.tokens.iter().position(|&t| t == name)?;
    let rest = &stage.tokens[at + 1..];
    if rest.iter().find(|t| scan::significant(t)) != Some(&"=") {
        return None;
    }
    let end = rest.iter().position(|&t| t == ";")?;
    let mut values: Vec<f64> = rest[..end]
        .iter()
        .filter_map(|t| t.trim_end_matches(['u', 'U', 'f', 'F']).parse().ok())
        .collect();
    if values.len() == 1 && values[0] >= 0.0 {
        // A vector constructor with one scalar fills every component (GLSL 5.4.2).
        // Only splat a literal; collecting a number out of an expression loses its operators.
        let words: Vec<_> = rest[..end]
            .iter()
            .copied()
            .filter(|t| scan::significant(t))
            .collect();
        let count = match words.as_slice() {
            ["=", "ivec2" | "uvec2" | "vec2", "(", _, ")"] => 2,
            ["=", "ivec3" | "uvec3" | "vec3", "(", _, ")"] => 3,
            _ => 1,
        };
        values.resize(count, values[0]);
    }
    Some(values)
}
