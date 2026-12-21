//! Interprocedural function summaries, pointer resolution, loop termination proofs, and cost
//! estimates for [`super::build_depth_prepass`].

use std::collections::{BTreeMap, HashMap};

use naga::{
    Arena, BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal,
    LocalVariable, Module, Scalar, Statement, TypeInner, UnaryOperator,
};

use super::visit_slice;

pub(super) const ALL_MASK: u8 = 0xff;
const MAX_EXPR_DEPTH: usize = 128;
const MAX_SUMMARY_BUDGET: usize = 200_000;

pub(super) fn is_pointer_ty(module: &Module, ty: Handle<naga::Type>) -> bool {
    module.types[ty].inner.pointer_space().is_some()
}

pub(super) fn inner_lane_mask(inner: &TypeInner) -> u8 {
    match inner {
        TypeInner::Scalar(_) | TypeInner::ValuePointer { size: None, .. } => 0x01,
        TypeInner::Vector { size, .. }
        | TypeInner::ValuePointer {
            size: Some(size), ..
        } => (1u8 << (*size as u8)) - 1,
        _ => ALL_MASK,
    }
}

fn root_type_inner<'a>(
    module: &'a Module,
    func: &Function,
    root: PtrRoot,
) -> Option<&'a TypeInner> {
    Some(match root {
        PtrRoot::Local(lv) => &module.types[func.local_variables[lv].ty].inner,
        PtrRoot::Global(gv) => &module.types[module.global_variables[gv].ty].inner,
        PtrRoot::GlobalElem(gv, _) => match module.types[module.global_variables[gv].ty].inner {
            TypeInner::Array { base, .. } => &module.types[base].inner,
            _ => return None,
        },
        PtrRoot::Arg(i) => match &module.types[func.arguments[i as usize].ty].inner {
            TypeInner::Pointer { base, .. } => &module.types[*base].inner,
            other => other,
        },
    })
}

pub(super) fn root_full_mask(module: &Module, func: &Function, root: PtrRoot) -> u8 {
    root_type_inner(module, func, root).map_or(ALL_MASK, inner_lane_mask)
}

fn root_is_vec(module: &Module, func: &Function, root: PtrRoot) -> bool {
    matches!(
        root_type_inner(module, func, root),
        Some(TypeInner::Vector { .. } | TypeInner::ValuePointer { size: Some(_), .. })
    )
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PtrRoot {
    Local(Handle<LocalVariable>),
    Global(Handle<GlobalVariable>),
    GlobalElem(Handle<GlobalVariable>, u32),
    Arg(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum GlobalKey {
    Whole(Handle<GlobalVariable>),
    Elem(Handle<GlobalVariable>, u32),
}

impl GlobalKey {
    pub(super) fn var(self) -> Handle<GlobalVariable> {
        match self {
            Self::Whole(gv) | Self::Elem(gv, _) => gv,
        }
    }
    pub(super) fn to_root(self) -> PtrRoot {
        match self {
            Self::Whole(g) => PtrRoot::Global(g),
            Self::Elem(g, i) => PtrRoot::GlobalElem(g, i),
        }
    }
}

pub(super) struct ResolvedPtr {
    pub root: PtrRoot,
    pub mask: u8,
    /// True only when the pointed-to object maps 1-to-1 onto `root`'s vector lanes (bare local,
    /// global, pointer argument, or constant global-array element — not a widened dynamic index
    /// or nested struct/matrix access).
    pub direct_lanes: bool,
    /// True only when a `Store` through this pointer definitely overwrites every bit of
    /// `(root, mask)` with no unmodeled struct-field, matrix-column, or dynamic-index aliasing.
    pub exact_kill: bool,
}

impl ResolvedPtr {
    fn new(root: PtrRoot, mask: u8, direct_lanes: bool, exact_kill: bool) -> Self {
        Self {
            root,
            mask,
            direct_lanes,
            exact_kill,
        }
    }
    pub(super) fn effective(&self, param_mask: u8) -> u8 {
        if self.direct_lanes {
            param_mask
        } else if param_mask != 0 {
            self.mask
        } else {
            0
        }
    }
}

/// Resolves a pointer expression to `(root, component_mask, direct_lanes, exact_kill)`.
pub(super) fn resolve_ptr(
    module: &Module,
    func: &Function,
    ptr: Handle<Expression>,
) -> Option<ResolvedPtr> {
    fn go(
        module: &Module,
        func: &Function,
        ptr: Handle<Expression>,
        depth: usize,
    ) -> Option<ResolvedPtr> {
        if depth > MAX_EXPR_DEPTH {
            return None;
        }
        let widen = |root| match root {
            PtrRoot::GlobalElem(gv, _) => PtrRoot::Global(gv),
            other => other,
        };
        match &func.expressions[ptr] {
            Expression::LocalVariable(lv) => {
                Some(ResolvedPtr::new(PtrRoot::Local(*lv), ALL_MASK, true, true))
            }
            Expression::GlobalVariable(gv) => {
                Some(ResolvedPtr::new(PtrRoot::Global(*gv), ALL_MASK, true, true))
            }
            Expression::FunctionArgument(i) => {
                Some(ResolvedPtr::new(PtrRoot::Arg(*i), ALL_MASK, true, false))
            }
            Expression::AccessIndex { base, index } => {
                if let Expression::GlobalVariable(gv) = func.expressions[*base]
                    && matches!(
                        module.types[module.global_variables[gv].ty].inner,
                        TypeInner::Array { .. }
                    )
                {
                    return Some(ResolvedPtr::new(
                        PtrRoot::GlobalElem(gv, *index),
                        ALL_MASK,
                        true,
                        true,
                    ));
                }
                let inner = go(module, func, *base, depth + 1)?;
                if inner.direct_lanes && root_is_vec(module, func, inner.root) && *index < 4 {
                    Some(ResolvedPtr::new(
                        inner.root,
                        1u8 << *index,
                        false,
                        inner.exact_kill,
                    ))
                } else {
                    Some(ResolvedPtr::new(widen(inner.root), ALL_MASK, false, false))
                }
            }
            Expression::Access { base, .. } => {
                let root = widen(go(module, func, *base, depth + 1)?.root);
                Some(ResolvedPtr::new(root, ALL_MASK, false, false))
            }
            _ => None,
        }
    }
    go(module, func, ptr, 0)
}

pub(super) fn global_overlaps(
    writes: &HashMap<GlobalKey, u8>,
    demand: &HashMap<GlobalKey, u8>,
) -> bool {
    let mut demand_any: HashMap<Handle<GlobalVariable>, u8> = HashMap::new();
    for (&dk, &dm) in demand {
        if dm != 0 {
            *demand_any.entry(dk.var()).or_insert(0) |= dm;
        }
    }
    writes.iter().any(|(&wk, &wm)| {
        wm != 0
            && match wk {
                GlobalKey::Whole(gv) => demand_any.get(&gv).copied().unwrap_or(0) != 0,
                GlobalKey::Elem(gv, idx) => {
                    let d = demand.get(&GlobalKey::Elem(gv, idx)).copied().unwrap_or(0)
                        | demand.get(&GlobalKey::Whole(gv)).copied().unwrap_or(0);
                    (wm & d) != 0
                }
            }
    })
}

#[derive(Default)]
pub(super) struct FnSummary {
    pub has_kill: bool,
    pub may_not_terminate: bool,
    pub global_writes: HashMap<GlobalKey, u8>,
    pub global_reads: HashMap<GlobalKey, u8>,
    pub param_writes: Vec<u8>,
    pub param_reads: Vec<u8>,
    pub texture_ops: u32,
    pub weighted_ops: u32,
}

pub(super) type Summaries = HashMap<Handle<Function>, FnSummary>;

fn charge_summary(budget: &mut usize, cost: usize) -> Option<()> {
    *budget = budget.checked_sub(cost.max(1))?;
    Some(())
}

pub(super) fn summarize_functions(
    module: &Module,
    reachable: &[Handle<Function>],
) -> Option<Summaries> {
    let (mut out, mut budget) = (Summaries::new(), MAX_SUMMARY_BUDGET);
    for &fh in reachable {
        let func = &module.functions[fh];
        let n = func.arguments.len();
        charge_summary(&mut budget, n.saturating_mul(2).saturating_add(1))?;
        let mut s = FnSummary {
            param_writes: vec![0; n],
            param_reads: vec![0; n],
            ..Default::default()
        };
        summarize_block(module, func, &func.body, &out, &mut s, &mut budget)?;
        (s.texture_ops, s.weighted_ops) = cost_of_function(func, &out);
        out.insert(fh, s);
    }
    Some(out)
}

fn record_access(root: PtrRoot, mask: u8, globals: &mut HashMap<GlobalKey, u8>, params: &mut [u8]) {
    if mask == 0 {
        return;
    }
    match root {
        PtrRoot::Global(gv) => *globals.entry(GlobalKey::Whole(gv)).or_insert(0) |= mask,
        PtrRoot::GlobalElem(gv, i) => *globals.entry(GlobalKey::Elem(gv, i)).or_insert(0) |= mask,
        PtrRoot::Arg(i) => params[i as usize] |= mask,
        PtrRoot::Local(_) => {}
    }
}

fn summarize_block(
    module: &Module,
    func: &Function,
    block: &Block,
    known: &Summaries,
    s: &mut FnSummary,
    budget: &mut usize,
) -> Option<()> {
    let mut ok = true;
    visit_slice(block, &mut |stmt| {
        let res = (|| -> Option<()> {
            charge_summary(budget, 1)?;
            match stmt {
                Statement::Kill => s.has_kill = true,
                Statement::Emit(range) => {
                    charge_summary(budget, range.index_range().len())?;
                    for h in range.clone() {
                        summarize_load(module, func, h, s)?;
                    }
                }
                Statement::If { condition: e, .. }
                | Statement::Switch { selector: e, .. }
                | Statement::Return { value: Some(e) } => summarize_load(module, func, *e, s)?,
                Statement::Loop {
                    body,
                    continuing,
                    break_if,
                } => {
                    if !is_finite_loop(module, func, body, continuing, budget)? {
                        s.may_not_terminate = true;
                    }
                    if let Some(bi) = break_if {
                        summarize_load(module, func, *bi, s)?;
                    }
                }
                Statement::Store { pointer, value } => {
                    summarize_load(module, func, *value, s)?;
                    let rp = resolve_ptr(module, func, *pointer)?;
                    record_access(rp.root, rp.mask, &mut s.global_writes, &mut s.param_writes);
                }
                Statement::Call {
                    function,
                    arguments,
                    ..
                } => {
                    let cs = known.get(function)?;
                    charge_summary(
                        budget,
                        cs.global_writes
                            .len()
                            .saturating_add(cs.global_reads.len())
                            .saturating_add(arguments.len()),
                    )?;
                    s.has_kill |= cs.has_kill;
                    s.may_not_terminate |= cs.may_not_terminate;
                    for (&gk, &m) in &cs.global_writes {
                        *s.global_writes.entry(gk).or_insert(0) |= m;
                    }
                    for (&gk, &m) in &cs.global_reads {
                        *s.global_reads.entry(gk).or_insert(0) |= m;
                    }
                    let callee = &module.functions[*function];
                    for (i, &arg) in arguments.iter().enumerate() {
                        if is_pointer_ty(module, callee.arguments[i].ty) {
                            let rp = resolve_ptr(module, func, arg)?;
                            record_access(
                                rp.root,
                                rp.effective(cs.param_writes[i]),
                                &mut s.global_writes,
                                &mut s.param_writes,
                            );
                            record_access(
                                rp.root,
                                rp.effective(cs.param_reads[i]),
                                &mut s.global_reads,
                                &mut s.param_reads,
                            );
                        } else {
                            summarize_load(module, func, arg, s)?;
                        }
                    }
                }
                Statement::Block(_)
                | Statement::Break
                | Statement::Continue
                | Statement::Return { value: None } => {}
                _ => return None,
            }
            Some(())
        })();
        if res.is_none() {
            ok = false;
            return false;
        }
        true
    });
    ok.then_some(())
}

fn summarize_load(
    module: &Module,
    func: &Function,
    expr: Handle<Expression>,
    s: &mut FnSummary,
) -> Option<()> {
    if let Expression::Load { pointer } = &func.expressions[expr] {
        let rp = resolve_ptr(module, func, *pointer)?;
        record_access(rp.root, rp.mask, &mut s.global_reads, &mut s.param_reads);
    }
    Some(())
}

pub(super) fn block_has_kill(block: &Block, summaries: &Summaries) -> bool {
    let mut found = false;
    visit_slice(block, &mut |stmt| {
        if matches!(stmt, Statement::Kill)
            || matches!(stmt, Statement::Call { function, .. } if summaries.get(function).is_some_and(|s| s.has_kill))
        {
            found = true;
            return false;
        }
        true
    });
    found
}

/// Conservative termination proof for simple constant-step counted loops so dead shadow/blur
/// loops can be dropped while any uncertain `while` loop stays live. Returns `None` if `budget`
/// is exhausted.
pub(super) fn is_finite_loop(
    module: &Module,
    func: &Function,
    body: &Block,
    continuing: &Block,
    budget: &mut usize,
) -> Option<bool> {
    fn straight<'a>(
        block: &'a [Statement],
        out: &mut Vec<&'a Statement>,
        budget: &mut usize,
    ) -> Option<()> {
        let mut stack: Vec<&'a Statement> = block.iter().rev().collect();
        while let Some(s) = stack.pop() {
            charge_summary(budget, 1)?;
            match s {
                Statement::Block(inner) => stack.extend(inner.iter().rev()),
                _ => out.push(s),
            }
        }
        Some(())
    }
    let only_breaks = |block: &Block, budget: &mut usize| -> Option<bool> {
        let mut flat = Vec::new();
        straight(block, &mut flat, budget)?;
        Some(matches!(flat.as_slice(), [Statement::Break]))
    };
    let record_emit = |map: &mut BTreeMap<u32, u32>, r: &naga::Range<Expression>| {
        let ir = r.index_range();
        if !ir.is_empty() {
            let e = map.entry(ir.start).or_insert(ir.end);
            *e = (*e).max(ir.end);
        }
    };
    let was_emitted = |map: &BTreeMap<u32, u32>, target: Handle<Expression>| {
        let id = target.index() as u32;
        map.range(..=id)
            .next_back()
            .is_some_and(|(_, &end)| id < end)
    };
    let (mut body_flat, mut cont_flat) = (Vec::new(), Vec::new());
    straight(body, &mut body_flat, budget)?;
    straight(continuing, &mut cont_flat, budget)?;
    let mut body_emitted = BTreeMap::new();
    let mut guard: Option<(Handle<LocalVariable>, bool, bool, Option<i64>)> = None;
    for &stmt in &body_flat {
        if let Statement::Emit(r) = stmt {
            record_emit(&mut body_emitted, r);
            continue;
        }
        if let Statement::If {
            condition,
            accept,
            reject,
        } = stmt
        {
            let on_accept = reject.is_empty() && only_breaks(accept, budget)?;
            let on_reject = accept.is_empty() && only_breaks(reject, budget)?;
            if (on_accept || on_reject)
                && let Some((lv, load_h, asc, strict, bound)) =
                    extract_counted_guard(module, func, *condition, on_accept)
                && was_emitted(&body_emitted, load_h)
            {
                guard = Some((lv, asc, strict, bound));
                break;
            }
        }
        let mut found_cont = false;
        let mut oob = false;
        visit_slice(std::slice::from_ref(stmt), &mut |s| {
            if charge_summary(budget, 1).is_none() {
                oob = true;
            } else if matches!(s, Statement::Continue) {
                found_cont = true;
            } else {
                return true;
            }
            false
        });
        if oob {
            return None;
        }
        if found_cont {
            return Some(false);
        }
    }
    let Some((var, ascending, strict_int, bound)) = guard else {
        return Some(false);
    };
    if writes_local(module, func, body, var, budget)? {
        return Some(false);
    }
    let (mut cont_emitted, mut step_ok, mut writes) = (BTreeMap::new(), false, 0usize);
    for &stmt in &cont_flat {
        match stmt {
            Statement::Emit(r) => record_emit(&mut cont_emitted, r),
            Statement::Store { pointer, value } => {
                if let Some(rp) = resolve_ptr(module, func, *pointer)
                    && rp.root == PtrRoot::Local(var)
                    && rp.direct_lanes
                {
                    writes += 1;
                    step_ok =
                        is_monotonic_step(module, func, *value, var, ascending, strict_int, bound)
                            .is_some_and(|load_h| was_emitted(&cont_emitted, load_h));
                }
            }
            other => {
                if writes_local(module, func, std::slice::from_ref(other), var, budget)? {
                    return Some(false);
                }
            }
        }
    }
    Some(writes == 1 && step_ok)
}

fn eval_const_int<'a>(
    module: &'a Module,
    mut arena: &'a Arena<Expression>,
    mut expr: Handle<Expression>,
) -> Option<i64> {
    let mut neg = false;
    for _ in 0..=MAX_EXPR_DEPTH {
        let n = match &arena[expr] {
            Expression::Literal(Literal::I32(v)) => i64::from(*v),
            Expression::Literal(Literal::U32(v)) => i64::from(*v),
            Expression::Constant(c) => {
                (arena, expr) = (&module.global_expressions, module.constants[*c].init);
                continue;
            }
            Expression::Unary {
                op: UnaryOperator::Negate,
                expr: inner,
            } => {
                (neg, expr) = (!neg, *inner);
                continue;
            }
            _ => return None,
        };
        return if neg { n.checked_neg() } else { Some(n) };
    }
    None
}

fn writes_local(
    module: &Module,
    func: &Function,
    stmts: &[Statement],
    var: Handle<LocalVariable>,
    budget: &mut usize,
) -> Option<bool> {
    let (mut writes, mut out_of_budget) = (false, false);
    visit_slice(stmts, &mut |stmt| {
        if charge_summary(budget, 1).is_none() {
            out_of_budget = true;
            return false;
        }
        let hit = match stmt {
            Statement::Store { pointer, .. } => {
                resolve_ptr(module, func, *pointer).is_none_or(|rp| rp.root == PtrRoot::Local(var))
            }
            Statement::Call {
                function,
                arguments,
                ..
            } => {
                let callee = &module.functions[*function];
                arguments.iter().enumerate().any(|(i, &arg)| {
                    is_pointer_ty(module, callee.arguments[i].ty)
                        && resolve_ptr(module, func, arg)
                            .is_none_or(|rp| rp.root == PtrRoot::Local(var))
                })
            }
            _ => false,
        };
        if hit {
            writes = true;
            return false;
        }
        true
    });
    if out_of_budget {
        return None;
    }
    Some(writes)
}

fn extract_counted_guard(
    module: &Module,
    func: &Function,
    mut cond: Handle<Expression>,
    mut breaks_when_true: bool,
) -> Option<(
    Handle<LocalVariable>,
    Handle<Expression>,
    bool,
    bool,
    Option<i64>,
)> {
    use BinaryOperator::{Greater, GreaterEqual, Less, LessEqual};
    let mut flips = 0usize;
    while let Expression::Unary {
        op: UnaryOperator::LogicalNot,
        expr,
    } = &func.expressions[cond]
    {
        flips += 1;
        if flips > MAX_EXPR_DEPTH {
            return None;
        }
        cond = *expr;
        breaks_when_true = !breaks_when_true;
    }
    let Expression::Binary { op, left, right } = &func.expressions[cond] else {
        return None;
    };
    let (op, left, right) = (*op, *left, *right);
    for (var_expr, bound_expr, swapped) in [(left, right, false), (right, left, true)] {
        let Expression::Load { pointer } = &func.expressions[var_expr] else {
            continue;
        };
        let Expression::LocalVariable(lv) = func.expressions[*pointer] else {
            continue;
        };
        if !matches!(
            module.types[func.local_variables[lv].ty].inner,
            TypeInner::Scalar(Scalar::I32 | Scalar::U32)
        ) {
            continue;
        }
        let eff = match (op, swapped) {
            (Less, true) => Greater,
            (LessEqual, true) => GreaterEqual,
            (Greater, true) => Less,
            (GreaterEqual, true) => LessEqual,
            (o @ (Less | LessEqual | Greater | GreaterEqual), false) => o,
            _ => continue,
        };
        let cop = match (eff, breaks_when_true) {
            (GreaterEqual, true) => Less,
            (Greater, true) => LessEqual,
            (LessEqual, true) => Greater,
            (Less, true) => GreaterEqual,
            (o, false) => o,
            _ => continue,
        };
        if let Some(b) =
            eval_const_int(module, &func.expressions, bound_expr).filter(|b| b.abs() <= 16_384)
        {
            return Some((
                lv,
                var_expr,
                matches!(cop, Less | LessEqual),
                false,
                Some(b),
            ));
        }
        if matches!(cop, Less | Greater) {
            return Some((lv, var_expr, cop == Less, true, None));
        }
    }
    None
}

fn is_monotonic_step(
    module: &Module,
    func: &Function,
    value: Handle<Expression>,
    var: Handle<LocalVariable>,
    ascending: bool,
    strict_int: bool,
    bound: Option<i64>,
) -> Option<Handle<Expression>> {
    let Expression::Binary { op, left, right } = &func.expressions[value] else {
        return None;
    };
    let is_var = |h: Handle<Expression>| {
        matches!(
            &func.expressions[h],
            Expression::Load { pointer }
                if matches!(func.expressions[*pointer], Expression::LocalVariable(lv) if lv == var)
        )
    };
    let (load_h, d) = match (*op, is_var(*left), is_var(*right)) {
        (BinaryOperator::Add, true, false) => {
            (*left, eval_const_int(module, &func.expressions, *right)?)
        }
        (BinaryOperator::Add, false, true) => {
            (*right, eval_const_int(module, &func.expressions, *left)?)
        }
        (BinaryOperator::Subtract, true, false) => (
            *left,
            eval_const_int(module, &func.expressions, *right).and_then(i64::checked_neg)?,
        ),
        _ => return None,
    };
    if strict_int {
        return (if ascending { d == 1 } else { d == -1 }).then_some(load_h);
    }
    if matches!(
        module.types[func.local_variables[var].ty].inner,
        TypeInner::Scalar(Scalar::U32)
    ) && !ascending
        && (d >= 0 || bound.is_none_or(|b| b < -d))
    {
        return None;
    }
    let range = if ascending { 1..=1024 } else { -1024..=-1 };
    range.contains(&d).then_some(load_h)
}

/// Computes `(texture_ops, weighted_ops)`, multiplying loop bodies by 4 and summing callees.
pub(super) fn cost_of_function(func: &Function, summaries: &Summaries) -> (u32, u32) {
    let (mut tex, mut weighted) = (0u32, 0u32);
    let mut stack = vec![(&func.body, 1u32)];
    while let Some((block, mult)) = stack.pop() {
        for stmt in block.iter() {
            match stmt {
                Statement::Emit(range) => {
                    for h in range.clone() {
                        match &func.expressions[h] {
                            Expression::ImageSample { .. } | Expression::ImageLoad { .. } => {
                                tex = tex.saturating_add(mult);
                                weighted = weighted.saturating_add(mult.saturating_mul(12));
                            }
                            Expression::Math { .. } | Expression::Derivative { .. } => {
                                weighted = weighted.saturating_add(mult.saturating_mul(3));
                            }
                            Expression::Binary { .. }
                            | Expression::Unary { .. }
                            | Expression::Select { .. }
                            | Expression::Relational { .. }
                            | Expression::As { .. } => weighted = weighted.saturating_add(mult),
                            _ => {}
                        }
                    }
                }
                Statement::Call { function, .. } => {
                    if let Some(cs) = summaries.get(function) {
                        tex = tex.saturating_add(cs.texture_ops.saturating_mul(mult));
                        weighted = weighted.saturating_add(cs.weighted_ops.saturating_mul(mult));
                    }
                }
                Statement::Block(b) => stack.push((b, mult)),
                Statement::If { accept, reject, .. } => {
                    stack.extend([(accept, mult), (reject, mult)]);
                }
                Statement::Switch { cases, .. } => {
                    cases.iter().for_each(|c| stack.push((&c.body, mult)));
                }
                Statement::Loop {
                    body, continuing, ..
                } => {
                    let inner = mult.saturating_mul(4).min(64);
                    stack.extend([(body, inner), (continuing, inner)]);
                }
                _ => {}
            }
        }
    }
    (tex, weighted)
}
