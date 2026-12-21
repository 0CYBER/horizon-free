//! Flow-sensitive component-wise backward slicing for a single Naga function.
//!
//! Statements are walked backwards while resolving `Expression::Load` at its exact
//! `Statement::Emit` program point, preserving evaluation order and discard equivalence while
//! dropping post-discard lighting/shading writes and dead branches.

use std::collections::{BTreeMap, HashMap, HashSet};

use naga::proc::TypeResolution;
use naga::valid::FunctionInfo;
use naga::{
    Block, Expression, Function, Handle, Literal, MathFunction, Module, Range, Statement,
    SwitchCase, TypeInner,
};

use super::summary::{
    ALL_MASK, GlobalKey, PtrRoot, Summaries, global_overlaps, inner_lane_mask, is_finite_loop,
    is_pointer_ty, resolve_ptr, root_full_mask,
};

pub(super) type VoidDemands = HashMap<Handle<Function>, HashMap<GlobalKey, u8>>;

#[derive(Clone, Default, PartialEq, Eq)]
struct LiveSet(BTreeMap<PtrRoot, u8>);

impl LiveSet {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn root_mask(&self, root: PtrRoot) -> u8 {
        match root {
            PtrRoot::Global(gv) => self
                .0
                .iter()
                .filter(|&(&k, _)| matches!(k, PtrRoot::Global(g) | PtrRoot::GlobalElem(g, _) if g == gv))
                .fold(0, |acc, (_, &m)| acc | m),
            PtrRoot::GlobalElem(gv, _) => {
                self.0.get(&root).copied().unwrap_or(0)
                    | self.0.get(&PtrRoot::Global(gv)).copied().unwrap_or(0)
            }
            other => self.0.get(&other).copied().unwrap_or(0),
        }
    }
    fn add_root(&mut self, module: &Module, func: &Function, root: PtrRoot, mask: u8) {
        let clamped = mask & root_full_mask(module, func, root);
        if clamped != 0 {
            *self.0.entry(root).or_insert(0) |= clamped;
        }
    }
    fn globals_map(&self) -> HashMap<GlobalKey, u8> {
        self.0
            .iter()
            .filter_map(|(&k, &m)| {
                let gk = match k {
                    PtrRoot::Global(g) => GlobalKey::Whole(g),
                    PtrRoot::GlobalElem(g, i) => GlobalKey::Elem(g, i),
                    _ => return None,
                };
                (m != 0).then_some((gk, m))
            })
            .collect()
    }
    fn kill_exact(&mut self, root: PtrRoot, write_mask: u8) {
        if matches!(root, PtrRoot::Arg(_)) {
            return;
        }
        if let Some(m) = self.0.get_mut(&root) {
            *m &= !write_mask;
            if *m == 0 {
                self.0.remove(&root);
            }
        }
        if let PtrRoot::Global(gv) = root
            && write_mask == ALL_MASK
        {
            self.0
                .retain(|k, _| !matches!(k, PtrRoot::GlobalElem(g, _) if *g == gv));
        }
    }
    fn union_with(&mut self, other: &Self) {
        for (&k, &m) in &other.0 {
            if m != 0 {
                *self.0.entry(k).or_insert(0) |= m;
            }
        }
    }
}

struct SliceEnv<'a> {
    module: &'a Module,
    func: &'a Function,
    fn_info: &'a FunctionInfo,
    summaries: &'a Summaries,
}

#[derive(Clone, Copy)]
struct ExitTargets<'a> {
    on_return: &'a LiveSet,
    on_break: Option<&'a LiveSet>,
    break_eff: bool,
    on_continue: Option<&'a LiveSet>,
    cont_eff: bool,
    /// True if any enclosing loop is retained (`Return` must stay to preserve termination).
    in_any_live_loop: bool,
    /// True if the innermost enclosing `Loop` or `Switch` is retained (`Break`).
    in_live_break: bool,
    /// True if the innermost enclosing `Loop` is retained (`Continue`).
    in_live_continue: bool,
}

/// Bounds backward analysis work across the entire module so adversarial shaders bail out
/// cleanly (`None`) instead of taking exponential time or memory.
pub(super) const MAX_ANALYSIS_STEPS: usize = 200_000;

/// O(1) lookup table for scalar and vector types already interned in `module.types`.
pub(super) type TypeIndex = HashMap<(Option<naga::VectorSize>, naga::Scalar), Handle<naga::Type>>;

pub(super) fn build_type_index(module: &Module) -> TypeIndex {
    let mut index = TypeIndex::new();
    for (h, t) in module.types.iter() {
        let key = match t.inner {
            TypeInner::Scalar(s) => (None, s),
            TypeInner::Vector { size, scalar } => (Some(size), scalar),
            _ => continue,
        };
        index.entry(key).or_insert(h);
    }
    index
}

pub(super) struct SliceCtx<'a> {
    pub summaries: &'a Summaries,
    pub types: &'a TypeIndex,
    pub budget: &'a mut usize,
}

impl SliceCtx<'_> {
    pub(super) fn slice_fn(
        &mut self,
        module: &mut Module,
        target: Result<Handle<Function>, usize>,
        fn_info: &FunctionInfo,
        needed: &HashMap<GlobalKey, u8>,
    ) -> Option<VoidDemands> {
        let mut func = match target {
            Ok(fh) => std::mem::take(&mut module.functions[fh]),
            Err(ep) => std::mem::take(&mut module.entry_points[ep].function),
        };
        let d = slice_function(module, self, &mut func, fn_info, needed, target.is_err())?;
        match target {
            Ok(fh) => module.functions[fh] = func,
            Err(ep) => module.entry_points[ep].function = func,
        }
        Some(d)
    }
}

struct SliceAcc<'a> {
    budget: &'a mut usize,
    live_stmts: HashSet<usize>,
    live_exprs: HashMap<Handle<Expression>, u8>,
    resolved_loads: HashSet<Handle<Expression>>,
    void_call_demands: HashMap<Handle<Function>, HashMap<GlobalKey, u8>>,
}

impl SliceAcc<'_> {
    fn charge(&mut self, cost: usize) -> Option<()> {
        *self.budget = self.budget.checked_sub(cost.max(1))?;
        Some(())
    }
}

#[inline]
fn stmt_id(stmt: &Statement) -> usize {
    std::ptr::from_ref(stmt) as usize
}

fn slice_function(
    module: &Module,
    ctx: &mut SliceCtx<'_>,
    func: &mut Function,
    fn_info: &FunctionInfo,
    needed_globals: &HashMap<GlobalKey, u8>,
    is_entry_point: bool,
) -> Option<VoidDemands> {
    let mut exit_live = LiveSet::default();
    for (&gk, &m) in needed_globals {
        exit_live.add_root(module, func, gk.to_root(), m);
    }
    let mut live = exit_live.clone();
    let mut has_later_effect = false;
    let mut acc = SliceAcc {
        budget: ctx.budget,
        live_stmts: HashSet::new(),
        live_exprs: HashMap::new(),
        resolved_loads: HashSet::new(),
        void_call_demands: HashMap::new(),
    };
    {
        let env = SliceEnv {
            module,
            func,
            fn_info,
            summaries: ctx.summaries,
        };
        let targets = ExitTargets {
            on_return: &exit_live,
            on_break: None,
            break_eff: false,
            on_continue: None,
            cont_eff: false,
            in_any_live_loop: false,
            in_live_break: false,
            in_live_continue: false,
        };
        let _ = analyze_block(
            &env,
            &func.body,
            &targets,
            &mut live,
            &mut has_later_effect,
            &mut acc,
        )?;
        for (lh, lv) in func.local_variables.iter() {
            let m = live.root_mask(PtrRoot::Local(lh));
            if let Some(init) = lv.init.filter(|_| m != 0) {
                demand_expr(&env, init, m, &mut acc)?;
            }
        }
    }
    // Self-verify the Emit-point Load invariant: every live Load resolved at its Emit.
    if acc.live_exprs.iter().any(|(&eh, &m)| {
        m != 0
            && matches!(func.expressions[eh], Expression::Load { .. })
            && !acc.resolved_loads.contains(&eh)
    }) {
        return None;
    }
    let mut kept_body = filter_block(&func.body, &acc.live_stmts, is_entry_point);
    if is_entry_point {
        let mut stmts: Vec<Statement> = kept_body.span_into_iter().map(|(s, _)| s).collect();
        while matches!(stmts.last(), Some(Statement::Return { value: None })) {
            stmts.pop();
        }
        kept_body = Block::from_vec(stmts);
    }
    zero_dead_compose_lanes(
        module,
        ctx.types,
        func,
        fn_info,
        &kept_body,
        &live,
        &acc.live_exprs,
    );
    let mut referenced = HashSet::new();
    collect_all_refs(func, &kept_body, &live, &HashSet::new(), &mut referenced);
    // Fail closed if any kept expression still references a `CallResult` whose `Call` was dropped.
    let mut kept_call_results = HashSet::new();
    super::visit_slice(&kept_body, &mut |stmt| {
        if let Statement::Call {
            result: Some(r), ..
        } = stmt
        {
            kept_call_results.insert(*r);
        }
        true
    });
    if referenced.iter().any(|&h| {
        matches!(func.expressions[h], Expression::CallResult(_)) && !kept_call_results.contains(&h)
    }) {
        return None;
    }
    rewrite_emits(func, &mut kept_body, &referenced);
    // Drop names of dead expressions in linear time and neutralize dead `CallResult` handles
    // with a same-typed `ZeroValue` so uncompacted dead expressions stay type-valid.
    func.named_expressions.retain(|h, _| referenced.contains(h));
    for (h, expr) in func.expressions.iter_mut() {
        if !referenced.contains(&h)
            && let Expression::CallResult(callee) = *expr
        {
            *expr = match &module.functions[callee].result {
                Some(res) => Expression::ZeroValue(res.ty),
                None => Expression::Literal(Literal::Bool(false)),
            };
        }
    }
    func.body = kept_body;
    Some(acc.void_call_demands)
}

fn collect_all_refs(
    func: &Function,
    block: &Block,
    entry_live: &LiveSet,
    skip_compose: &HashSet<(Handle<Expression>, usize)>,
    refs: &mut HashSet<Handle<Expression>>,
) {
    collect_refs(func, block, skip_compose, refs);
    for (lh, lv) in func.local_variables.iter() {
        if entry_live.root_mask(PtrRoot::Local(lh)) != 0
            && let Some(init) = lv.init
        {
            collect_expr_refs(func, init, skip_compose, refs);
        }
    }
}

fn zero_dead_compose_lanes(
    module: &Module,
    types: &TypeIndex,
    func: &mut Function,
    fn_info: &FunctionInfo,
    kept_body: &Block,
    entry_live: &LiveSet,
    live_exprs: &HashMap<Handle<Expression>, u8>,
) {
    let mut pre_refs = HashSet::new();
    collect_refs(func, kept_body, &HashSet::new(), &mut pre_refs);
    let mut dead_slots = HashSet::new();
    for (&eh, &mask) in live_exprs {
        if mask == inner_lane_mask(fn_info[eh].ty.inner_with(&module.types))
            || !pre_refs.contains(&eh)
        {
            continue;
        }
        if let Expression::Compose { ty, components } = &func.expressions[eh]
            && matches!(module.types[*ty].inner, TypeInner::Vector { .. })
        {
            let mut lane = 0u32;
            for (idx, &comp) in components.iter().enumerate() {
                let Some(width) = expr_lane_width(module, fn_info, comp) else {
                    break;
                };
                if ((mask >> lane) & (((1u16 << width) - 1) as u8)) == 0 {
                    dead_slots.insert((eh, idx));
                }
                lane += width;
            }
        }
    }
    if dead_slots.is_empty() {
        return;
    }
    let mut live_refs = HashSet::new();
    collect_all_refs(func, kept_body, entry_live, &dead_slots, &mut live_refs);
    let mut to_zero = HashMap::new();
    for &(eh, idx) in &dead_slots {
        if let Expression::Compose { components, .. } = &func.expressions[eh] {
            let comp = components[idx];
            if !live_refs.contains(&comp)
                && !func.expressions[comp].needs_pre_emit()
                && let Some(comp_ty) = resolve_type_handle(types, &fn_info[comp].ty)
            {
                to_zero.insert(comp, comp_ty);
            }
        }
    }
    for (comp, comp_ty) in to_zero {
        func.expressions[comp] = Expression::ZeroValue(comp_ty);
    }
}

fn analyze_block(
    env: &SliceEnv<'_>,
    block: &Block,
    targets: &ExitTargets<'_>,
    live: &mut LiveSet,
    has_later_effect: &mut bool,
    acc: &mut SliceAcc,
) -> Option<bool> {
    let mut any_live = false;
    for stmt in block.iter().rev() {
        acc.charge(1)?;
        let kept = match stmt {
            Statement::Emit(range) => {
                acc.charge(range.index_range().len())?;
                let handles: Vec<_> = range.clone().collect();
                for &h in handles.iter().rev() {
                    let Some(&m) = acc.live_exprs.get(&h).filter(|&&m| m != 0) else {
                        continue;
                    };
                    if let Expression::Load { pointer } = &env.func.expressions[h] {
                        let rp = resolve_ptr(env.module, env.func, *pointer)?;
                        live.add_root(
                            env.module,
                            env.func,
                            rp.root,
                            if rp.direct_lanes { m } else { rp.mask },
                        );
                        acc.resolved_loads.insert(h);
                    }
                }
                false
            }
            Statement::Kill => {
                acc.live_stmts.insert(stmt_id(stmt));
                *live = LiveSet::default();
                *has_later_effect = true;
                true
            }
            Statement::Break => {
                if let Some(ob) = targets.on_break {
                    acc.charge(ob.len())?;
                    *live = ob.clone();
                    *has_later_effect = targets.break_eff;
                }
                if targets.in_live_break {
                    acc.live_stmts.insert(stmt_id(stmt));
                }
                targets.in_live_break
            }
            Statement::Continue => {
                if let Some(oc) = targets.on_continue {
                    acc.charge(oc.len())?;
                    *live = oc.clone();
                    *has_later_effect = targets.cont_eff;
                }
                if targets.in_live_continue {
                    acc.live_stmts.insert(stmt_id(stmt));
                }
                targets.in_live_continue
            }
            Statement::Return { .. } => {
                // Keep returns inside any retained enclosing loop so early exits never become
                // infinite loops, even when probing a nested finite loop.
                let keep = *has_later_effect || targets.in_any_live_loop;
                if keep {
                    acc.charge(targets.on_return.len())?;
                    acc.live_stmts.insert(stmt_id(stmt));
                    *live = targets.on_return.clone();
                    *has_later_effect = true;
                }
                keep
            }
            Statement::Block(b) => {
                let sub = analyze_block(env, b, targets, live, has_later_effect, acc)?;
                if sub {
                    acc.live_stmts.insert(stmt_id(stmt));
                }
                sub
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                acc.charge(live.len().saturating_mul(2))?;
                let (mut live_a, mut eff_a) = (live.clone(), *has_later_effect);
                let a = analyze_block(env, accept, targets, &mut live_a, &mut eff_a, acc)?;
                let (mut live_r, mut eff_r) = (live.clone(), *has_later_effect);
                let r = analyze_block(env, reject, targets, &mut live_r, &mut eff_r, acc)?;
                if a || r {
                    acc.charge(live_r.len())?;
                    acc.live_stmts.insert(stmt_id(stmt));
                    demand_expr(env, *condition, ALL_MASK, acc)?;
                    live_a.union_with(&live_r);
                    *live = live_a;
                    *has_later_effect = eff_a || eff_r;
                    true
                } else {
                    false
                }
            }
            Statement::Switch { selector, cases } => {
                acc.charge(live.len())?;
                let (live_after, eff_after) = (live.clone(), *has_later_effect);
                let (any_case, mut merged, merged_eff) =
                    analyze_switch_cases(env, cases, targets, &live_after, eff_after, false, acc)?;
                if any_case {
                    acc.live_stmts.insert(stmt_id(stmt));
                    let (_, merged2, merged_eff2) = analyze_switch_cases(
                        env,
                        cases,
                        targets,
                        &live_after,
                        eff_after,
                        true,
                        acc,
                    )?;
                    acc.charge(merged2.len())?;
                    demand_expr(env, *selector, ALL_MASK, acc)?;
                    merged.union_with(&merged2);
                    *live = merged;
                    *has_later_effect = merged_eff || merged_eff2;
                    true
                } else {
                    false
                }
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => analyze_loop(
                env,
                LoopStmt {
                    stmt,
                    body,
                    continuing,
                    break_if: *break_if,
                },
                targets,
                live,
                has_later_effect,
                acc,
            )?,
            Statement::Store { pointer, value } => {
                let rp = resolve_ptr(env.module, env.func, *pointer)?;
                if matches!(rp.root, PtrRoot::Global(_)) {
                    acc.charge(live.len())?;
                }
                let demand = live.root_mask(rp.root);
                if (rp.mask & demand) != 0 {
                    acc.live_stmts.insert(stmt_id(stmt));
                    if rp.exact_kill {
                        live.kill_exact(rp.root, rp.mask);
                    }
                    demand_ptr_indices(env, *pointer, acc)?;
                    let val_mask = if rp.direct_lanes { demand } else { ALL_MASK };
                    demand_expr(env, *value, val_mask, acc)?;
                    *has_later_effect = true;
                    true
                } else {
                    false
                }
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                let cs = env.summaries.get(function)?;
                acc.charge(
                    live.len()
                        .saturating_add(cs.global_reads.len())
                        .saturating_add(cs.global_writes.len())
                        .saturating_add(arguments.len()),
                )?;
                let callee = &env.module.functions[*function];
                let res_live =
                    result.is_some_and(|r| acc.live_exprs.get(&r).copied().unwrap_or(0) != 0);
                let live_globals = live.globals_map();
                let g_live = global_overlaps(&cs.global_writes, &live_globals);
                let mut p_live = false;
                for (i, &arg) in arguments.iter().enumerate() {
                    if is_pointer_ty(env.module, callee.arguments[i].ty) {
                        let rp = resolve_ptr(env.module, env.func, arg)?;
                        if matches!(rp.root, PtrRoot::Global(_)) {
                            acc.charge(live.len())?;
                        }
                        p_live |= (rp.effective(cs.param_writes[i]) & live.root_mask(rp.root)) != 0;
                    }
                }
                if cs.has_kill || cs.may_not_terminate || res_live || g_live || p_live {
                    acc.live_stmts.insert(stmt_id(stmt));
                    if callee.result.is_none() && callee.arguments.is_empty() {
                        let write_vars: HashSet<_> =
                            cs.global_writes.keys().map(|k| k.var()).collect();
                        let entry = acc.void_call_demands.entry(*function).or_default();
                        for (&gk, &m) in &live_globals {
                            let writes_it = m != 0
                                && match gk {
                                    GlobalKey::Whole(gv) => write_vars.contains(&gv),
                                    GlobalKey::Elem(gv, idx) => {
                                        cs.global_writes.contains_key(&GlobalKey::Elem(gv, idx))
                                            || cs.global_writes.contains_key(&GlobalKey::Whole(gv))
                                    }
                                };
                            if writes_it {
                                *entry.entry(gk).or_insert(0) |= m;
                            }
                        }
                    }
                    for (&gk, &rm) in &cs.global_reads {
                        live.add_root(env.module, env.func, gk.to_root(), rm);
                    }
                    for (i, &arg) in arguments.iter().enumerate() {
                        if is_pointer_ty(env.module, callee.arguments[i].ty) {
                            demand_ptr_indices(env, arg, acc)?;
                            let rp = resolve_ptr(env.module, env.func, arg)?;
                            live.add_root(
                                env.module,
                                env.func,
                                rp.root,
                                rp.effective(cs.param_reads[i]),
                            );
                        } else {
                            demand_expr(env, arg, ALL_MASK, acc)?;
                        }
                    }
                    *has_later_effect = true;
                    true
                } else {
                    false
                }
            }
            _ => return None,
        };
        any_live |= kept;
    }
    Some(any_live)
}

fn analyze_switch_cases(
    env: &SliceEnv<'_>,
    cases: &[SwitchCase],
    outer: &ExitTargets<'_>,
    live_after: &LiveSet,
    eff_after: bool,
    switch_live: bool,
    acc: &mut SliceAcc,
) -> Option<(bool, LiveSet, bool)> {
    let mut any_live = false;
    let sw_targets = ExitTargets {
        on_break: Some(live_after),
        break_eff: eff_after,
        in_live_break: switch_live,
        ..*outer
    };
    let mut merged = LiveSet::default();
    let mut merged_eff = eff_after;
    let mut next_in: Option<(LiveSet, bool)> = None;
    for i in (0..cases.len()).rev() {
        acc.charge(live_after.len().saturating_add(1))?;
        let (mut cur_live, mut cur_eff) = match (cases[i].fall_through, next_in.take()) {
            (true, Some(prev)) => prev,
            _ => (live_after.clone(), eff_after),
        };
        any_live |= analyze_block(
            env,
            &cases[i].body,
            &sw_targets,
            &mut cur_live,
            &mut cur_eff,
            acc,
        )?;
        acc.charge(cur_live.len())?;
        merged.union_with(&cur_live);
        merged_eff |= cur_eff;
        next_in = Some((cur_live, cur_eff));
    }
    Some((any_live, merged, merged_eff))
}

struct LoopStmt<'a> {
    stmt: &'a Statement,
    body: &'a Block,
    continuing: &'a Block,
    break_if: Option<Handle<Expression>>,
}

fn analyze_loop(
    env: &SliceEnv<'_>,
    node: LoopStmt<'_>,
    outer: &ExitTargets<'_>,
    live: &mut LiveSet,
    has_later_effect: &mut bool,
    acc: &mut SliceAcc,
) -> Option<bool> {
    acc.charge(live.len())?;
    let (live_after, eff_after) = (live.clone(), *has_later_effect);
    let mut loop_live =
        !is_finite_loop(env.module, env.func, node.body, node.continuing, acc.budget)?;
    let step = |end_cont: &mut LiveSet,
                end_eff: &mut bool,
                in_this_loop: bool,
                acc: &mut SliceAcc|
     -> Option<(bool, LiveSet, bool, LiveSet, bool)> {
        let cont_targets = ExitTargets {
            on_return: outer.on_return,
            on_break: Some(&live_after),
            break_eff: eff_after,
            on_continue: None,
            cont_eff: false,
            in_any_live_loop: outer.in_any_live_loop || in_this_loop,
            in_live_break: in_this_loop,
            in_live_continue: false,
        };
        let c_hit = analyze_block(env, node.continuing, &cont_targets, end_cont, end_eff, acc)?;
        acc.charge(end_cont.len().saturating_mul(2))?;
        let (c_in, c_eff) = (end_cont.clone(), *end_eff);
        let body_targets = ExitTargets {
            on_continue: Some(&c_in),
            cont_eff: c_eff,
            in_live_continue: in_this_loop,
            ..cont_targets
        };
        let (mut b_live, mut b_eff) = (c_in.clone(), c_eff);
        let b_hit = analyze_block(env, node.body, &body_targets, &mut b_live, &mut b_eff, acc)?;
        Some((c_hit || b_hit, c_in, c_eff, b_live, b_eff))
    };
    if !loop_live {
        acc.charge(live_after.len())?;
        let (mut c_live, mut c_eff) = (live_after.clone(), eff_after);
        loop_live = step(&mut c_live, &mut c_eff, false, acc)?.0;
    }
    if !loop_live {
        *live = live_after;
        *has_later_effect = eff_after;
        return Some(false);
    }
    acc.live_stmts.insert(stmt_id(node.stmt));
    let (mut head_live, mut head_eff, mut cont_in, mut cont_eff) =
        (LiveSet::default(), false, LiveSet::default(), false);
    let count_bits = |m: &HashMap<Handle<Expression>, u8>| -> usize {
        m.values().map(|v| v.count_ones() as usize).sum()
    };
    loop {
        acc.charge(head_live.len() + cont_in.len() + acc.live_exprs.len())?;
        let (prev_bits, prev_stmts) = (count_bits(&acc.live_exprs), acc.live_stmts.len());
        let (prev_head, prev_he, prev_cont, prev_ce) =
            (head_live.clone(), head_eff, cont_in.clone(), cont_eff);
        let (mut end_cont, mut end_eff) = (head_live.clone(), head_eff);
        if let Some(bi) = node.break_if {
            acc.charge(live_after.len())?;
            end_cont.union_with(&live_after);
            end_eff |= eff_after;
            demand_expr(env, bi, ALL_MASK, acc)?;
        }
        let (_, new_cont, new_ce, new_head, new_he) = step(&mut end_cont, &mut end_eff, true, acc)?;
        acc.charge(new_cont.len().saturating_add(new_head.len()))?;
        cont_in.union_with(&new_cont);
        cont_eff |= new_ce;
        head_live.union_with(&new_head);
        head_eff |= new_he;
        if head_live == prev_head
            && head_eff == prev_he
            && cont_in == prev_cont
            && cont_eff == prev_ce
            && count_bits(&acc.live_exprs) == prev_bits
            && acc.live_stmts.len() == prev_stmts
        {
            break;
        }
    }
    *live = head_live;
    *has_later_effect = true;
    Some(true)
}

fn push_ptr_indices(
    env: &SliceEnv<'_>,
    mut ptr: Handle<Expression>,
    work: &mut Vec<(Handle<Expression>, u8)>,
    acc: &mut SliceAcc,
) -> Option<()> {
    loop {
        acc.charge(1)?;
        match &env.func.expressions[ptr] {
            Expression::Access { base, index } => {
                work.push((*index, ALL_MASK));
                ptr = *base;
            }
            Expression::AccessIndex { base, .. } => ptr = *base,
            _ => return Some(()),
        }
    }
}

fn demand_ptr_indices(
    env: &SliceEnv<'_>,
    ptr: Handle<Expression>,
    acc: &mut SliceAcc,
) -> Option<()> {
    let mut work = Vec::new();
    push_ptr_indices(env, ptr, &mut work, acc)?;
    for (h, m) in work {
        demand_expr(env, h, m, acc)?;
    }
    Some(())
}

fn is_vec(env: &SliceEnv<'_>, expr: Handle<Expression>) -> bool {
    matches!(
        env.fn_info[expr].ty.inner_with(&env.module.types),
        TypeInner::Vector { .. }
    )
}

fn expr_lane_width(
    module: &Module,
    fn_info: &FunctionInfo,
    expr: Handle<Expression>,
) -> Option<u32> {
    match fn_info[expr].ty.inner_with(&module.types) {
        TypeInner::Scalar(_) => Some(1),
        TypeInner::Vector { size, .. } => Some(*size as u32),
        _ => None,
    }
}

fn resolve_type_handle(types: &TypeIndex, res: &TypeResolution) -> Option<Handle<naga::Type>> {
    match res {
        TypeResolution::Handle(h) => Some(*h),
        TypeResolution::Value(TypeInner::Scalar(s)) => types.get(&(None, *s)).copied(),
        TypeResolution::Value(TypeInner::Vector { size, scalar }) => {
            types.get(&(Some(*size), *scalar)).copied()
        }
        TypeResolution::Value(_) => None,
    }
}

fn is_componentwise_math(fun: MathFunction) -> bool {
    use MathFunction::*;
    matches!(
        fun,
        Abs | Min | Max | Clamp | Saturate | Floor | Ceil | Round
    ) || matches!(fun, Fract | Trunc | Pow | Sqrt | InverseSqrt | Sign | Step)
        || matches!(
            fun,
            SmoothStep | Mix | Fma | Exp | Exp2 | Log | Log2 | Sin | Cos
        )
}

fn for_each_expr_child(expr: &Expression, mut f: impl FnMut(Handle<Expression>)) {
    use Expression as E;
    match expr {
        E::Compose { components, .. } => components.iter().for_each(|&c| f(c)),
        E::Access { base: a, index: b }
        | E::Binary {
            left: a, right: b, ..
        } => [a, b].into_iter().for_each(|&h| f(h)),
        E::AccessIndex { base: a, .. }
        | E::Splat { value: a, .. }
        | E::Swizzle { vector: a, .. }
        | E::Load { pointer: a }
        | E::Unary { expr: a, .. }
        | E::Relational { argument: a, .. }
        | E::As { expr: a, .. }
        | E::Bitcast { expr: a, .. }
        | E::Derivative { expr: a, .. }
        | E::ArrayLength(a) => f(*a),
        E::Select {
            condition: a,
            accept: b,
            reject: c,
        } => [a, b, c].into_iter().for_each(|&h| f(h)),
        E::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => {
            f(*arg);
            [arg1, arg2, arg3].into_iter().flatten().for_each(|&h| f(h));
        }
        E::ImageSample {
            image: a,
            sampler: b,
            coordinate: c,
            array_index: d,
            offset: e,
            level,
            depth_ref: g,
            ..
        } => {
            [a, b, c].into_iter().for_each(|&h| f(h));
            [d, e, g].into_iter().flatten().for_each(|&h| f(h));
            match level {
                naga::SampleLevel::Exact(h) | naga::SampleLevel::Bias(h) => f(*h),
                naga::SampleLevel::Gradient { x, y } => [x, y].into_iter().for_each(|&h| f(h)),
                _ => {}
            }
        }
        E::ImageLoad {
            image: a,
            coordinate: b,
            array_index: c,
            sample: d,
            level: e,
        } => {
            [a, b].into_iter().for_each(|&h| f(h));
            [c, d, e].into_iter().flatten().for_each(|&h| f(h));
        }
        E::ImageQuery { image, query } => {
            f(*image);
            if let naga::ImageQuery::Size { level: Some(l) } = query {
                f(*l);
            }
        }
        _ => {}
    }
}

fn demand_expr(
    env: &SliceEnv<'_>,
    root: Handle<Expression>,
    root_mask: u8,
    acc: &mut SliceAcc,
) -> Option<()> {
    let is_mat = |h: Handle<Expression>| {
        matches!(
            env.fn_info[h].ty.inner_with(&env.module.types),
            TypeInner::Matrix { .. }
        )
    };
    let mut work = vec![(root, root_mask)];
    while let Some((expr, raw_mask)) = work.pop() {
        let mask = raw_mask & inner_lane_mask(env.fn_info[expr].ty.inner_with(&env.module.types));
        if mask == 0 {
            continue;
        }
        let prev = acc.live_exprs.get(&expr).copied().unwrap_or(0);
        let next = prev | mask;
        if next == prev {
            continue;
        }
        acc.charge(1)?;
        acc.live_exprs.insert(expr, next);
        let res_vec = is_vec(env, expr);
        let vm = |cw: bool, h| if cw && is_vec(env, h) { next } else { ALL_MASK };
        match &env.func.expressions[expr] {
            e if e.needs_pre_emit() || matches!(e, Expression::CallResult(_)) => {}
            Expression::Load { pointer } => push_ptr_indices(env, *pointer, &mut work, acc)?,
            Expression::AccessIndex { base, index } => {
                let bm = if is_vec(env, *base) && *index < 4 {
                    1u8 << *index
                } else {
                    ALL_MASK
                };
                work.push((*base, bm));
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let src = pattern
                    .iter()
                    .take(*size as usize)
                    .enumerate()
                    .fold(0u8, |m, (i, c)| {
                        if (next & (1u8 << i)) != 0 {
                            m | (1u8 << (*c as u8))
                        } else {
                            m
                        }
                    });
                work.push((*vector, src));
            }
            Expression::Compose { ty, components }
                if matches!(env.module.types[*ty].inner, TypeInner::Vector { .. }) =>
            {
                let (mut lane, mut exact, mut staged) = (0u32, true, Vec::new());
                for &c in components {
                    let Some(w) = expr_lane_width(env.module, env.fn_info, c) else {
                        exact = false;
                        break;
                    };
                    let sub = (next >> lane) & (((1u16 << w) - 1) as u8);
                    if sub != 0 {
                        staged.push((c, if w == 1 { ALL_MASK } else { sub }));
                    }
                    lane += w;
                }
                if exact {
                    work.extend(staged);
                } else {
                    work.extend(components.iter().map(|&c| (c, ALL_MASK)));
                }
            }
            Expression::Unary { expr: inner, .. }
            | Expression::As { expr: inner, .. }
            | Expression::Derivative { expr: inner, .. } => {
                work.push((*inner, vm(res_vec, *inner)))
            }
            Expression::Binary { left, right, .. } => {
                let cw = res_vec && !is_mat(*left) && !is_mat(*right);
                work.extend([(*left, vm(cw, *left)), (*right, vm(cw, *right))]);
            }
            Expression::Select {
                condition,
                accept,
                reject,
            } => {
                let m = if res_vec { next } else { ALL_MASK };
                work.extend([
                    (*condition, vm(res_vec, *condition)),
                    (*accept, m),
                    (*reject, m),
                ]);
            }
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                arg3,
            } => {
                let cw = res_vec && is_componentwise_math(*fun);
                work.push((*arg, vm(cw, *arg)));
                [arg1, arg2, arg3]
                    .into_iter()
                    .flatten()
                    .for_each(|&a| work.push((a, vm(cw, a))));
            }
            e @ (Expression::Access { .. }
            | Expression::Splat { .. }
            | Expression::Compose { .. }
            | Expression::Relational { .. }
            | Expression::Bitcast { .. }
            | Expression::ImageSample { .. }
            | Expression::ImageLoad { .. }
            | Expression::ImageQuery { .. }
            | Expression::ArrayLength(_)) => {
                for_each_expr_child(e, |c| work.push((c, ALL_MASK)));
            }
            _ => return None,
        }
    }
    Some(())
}

fn filter_block(block: &Block, live_stmts: &HashSet<usize>, is_entry_point: bool) -> Block {
    let f = |b: &Block| filter_block(b, live_stmts, is_entry_point);
    Block::from_vec(
        block
            .iter()
            .filter_map(|stmt| {
                if let Statement::Emit(r) = stmt {
                    return Some(Statement::Emit(r.clone()));
                }
                if !live_stmts.contains(&stmt_id(stmt)) {
                    return None;
                }
                Some(match stmt {
                    Statement::Block(b) => Statement::Block(f(b)),
                    Statement::If {
                        condition,
                        accept,
                        reject,
                    } => Statement::If {
                        condition: *condition,
                        accept: f(accept),
                        reject: f(reject),
                    },
                    Statement::Switch { selector, cases } => Statement::Switch {
                        selector: *selector,
                        cases: cases
                            .iter()
                            .map(|c| SwitchCase {
                                value: c.value,
                                body: f(&c.body),
                                fall_through: c.fall_through,
                            })
                            .collect(),
                    },
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    } => Statement::Loop {
                        body: f(body),
                        continuing: f(continuing),
                        break_if: *break_if,
                    },
                    Statement::Return { value } => Statement::Return {
                        value: (!is_entry_point).then_some(*value).flatten(),
                    },
                    other => other.clone(),
                })
            })
            .collect(),
    )
}

fn collect_refs(
    func: &Function,
    block: &Block,
    skip_compose: &HashSet<(Handle<Expression>, usize)>,
    refs: &mut HashSet<Handle<Expression>>,
) {
    super::visit_slice(block, &mut |stmt| {
        match stmt {
            Statement::If { condition: e, .. }
            | Statement::Switch { selector: e, .. }
            | Statement::Loop {
                break_if: Some(e), ..
            }
            | Statement::Return { value: Some(e) } => {
                collect_expr_refs(func, *e, skip_compose, refs);
            }
            Statement::Store { pointer, value } => {
                collect_expr_refs(func, *pointer, skip_compose, refs);
                collect_expr_refs(func, *value, skip_compose, refs);
            }
            Statement::Call {
                arguments, result, ..
            } => {
                for &a in arguments {
                    collect_expr_refs(func, a, skip_compose, refs);
                }
                if let Some(r) = result {
                    refs.insert(*r);
                }
            }
            _ => {}
        }
        true
    });
}

fn collect_expr_refs(
    func: &Function,
    root: Handle<Expression>,
    skip_compose: &HashSet<(Handle<Expression>, usize)>,
    refs: &mut HashSet<Handle<Expression>>,
) {
    let mut stack = vec![root];
    while let Some(expr) = stack.pop() {
        if !refs.insert(expr) {
            continue;
        }
        if let Expression::Compose { components, .. } = &func.expressions[expr] {
            for (idx, &c) in components.iter().enumerate() {
                if !skip_compose.contains(&(expr, idx)) {
                    stack.push(c);
                }
            }
        } else {
            for_each_expr_child(&func.expressions[expr], |c| stack.push(c));
        }
    }
}

fn rewrite_emits(func: &Function, block: &mut Block, refs: &HashSet<Handle<Expression>>) {
    let mut out = Vec::new();
    for mut stmt in std::mem::take(block).span_into_iter().map(|(s, _)| s) {
        match &mut stmt {
            Statement::Emit(range) => {
                let kept: Vec<_> = range
                    .clone()
                    .filter(|h| refs.contains(h) && !func.expressions[*h].needs_pre_emit())
                    .collect();
                let mut i = 0;
                while i < kept.len() {
                    let (start, mut end) = (kept[i], kept[i]);
                    while i + 1 < kept.len() && kept[i + 1].index() == end.index() + 1 {
                        i += 1;
                        end = kept[i];
                    }
                    out.push(Statement::Emit(Range::new_from_bounds(start, end)));
                    i += 1;
                }
                continue;
            }
            Statement::Block(b) => rewrite_emits(func, b, refs),
            Statement::If { accept, reject, .. } => {
                rewrite_emits(func, accept, refs);
                rewrite_emits(func, reject, refs);
            }
            Statement::Switch { cases, .. } => {
                cases
                    .iter_mut()
                    .for_each(|c| rewrite_emits(func, &mut c.body, refs));
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                rewrite_emits(func, body, refs);
                rewrite_emits(func, continuing, refs);
            }
            _ => {}
        }
        out.push(stmt);
    }
    *block = Block::from_vec(out);
}
