//! Conservative interprocedural backward kill-slicing for terrain depth pre-passes.
//!
//! On tiled GPUs (Apple Silicon Metal), a `discard` (`Statement::Kill`) in a heavy terrain
//! fragment shader disables hardware hidden-surface removal (HSR) across occluded depth layers.
//! Splitting eligible programs into:
//! 1. a depth-only pre-pass (`result = None`, `LessEqual`, `depth_write = true`) running only the
//!    backward slice of statements/expressions that can affect `Statement::Kill`, and
//! 2. the shaded pass (`Equal`, `depth_write = false`, `EarlyDepthTest::Force`) keeping the
//!    original fragment shader (including all `Kill` statements for coplanar soundness)
//!
//! preserves color and depth while letting early-Z reject occluded fragments before heavy shading.

mod slice;
mod summary;

use std::collections::{HashMap, HashSet};

use naga::{
    AddressSpace, Binding, Block, BuiltIn, EarlyDepthTest, Expression, Function, Handle,
    ImageClass, Module, ShaderStage, Span, Statement, StorageAccess, TypeInner,
};

use self::slice::{MAX_ANALYSIS_STEPS, SliceCtx, TypeIndex, build_type_index};
use self::summary::{GlobalKey, block_has_kill, cost_of_function, summarize_functions};

const MAX_CONTROL_DEPTH: usize = 128;
const MAX_CALL_DEPTH: usize = 128;
const MAX_MODULE_STMTS: usize = 200_000;

/// Validated shader pair for a terrain depth pre-pass and its matching early-depth shaded pass.
pub struct DepthPrepassShaders {
    /// Vertex module with `BuiltIn::Position { invariant: true }`, shared by both pipelines.
    pub vertex: Module,
    /// Depth-only (`result = None`) fragment module containing the backward slice of every `Kill`.
    pub prepass_fragment: Module,
    /// Original fragment module with `EarlyDepthTest::Force` for the read-only `Equal` pass.
    pub shaded_fragment: Module,
    /// Reachable fragment work before and after slicing.
    pub stats: KillSliceStats,
}

/// Reachable call-weighted fragment work before and after kill slicing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillSliceStats {
    pub full_texture_ops: u32,
    pub sliced_texture_ops: u32,
    pub full_weighted_ops: u32,
    pub sliced_weighted_ops: u32,
}

impl KillSliceStats {
    /// Whether the slice removes enough heavy fragment work to beat the extra geometry pass.
    pub fn worth_prepass(self) -> bool {
        if self.full_weighted_ops == 0 {
            return false;
        }
        let removed_tex = self
            .full_texture_ops
            .saturating_sub(self.sliced_texture_ops);
        let removed_w = self
            .full_weighted_ops
            .saturating_sub(self.sliced_weighted_ops);
        let kept_pct =
            (u64::from(self.sliced_weighted_ops) * 100) / u64::from(self.full_weighted_ops);
        kept_pct <= 45 && (removed_tex >= 20 || removed_w >= 1500)
    }
}

/// Builds a validated `(vertex, prepass_fragment, shaded_fragment)` depth pre-pass set for a
/// translated terrain program, or `None` when ineligible, lacking `Kill`, or failing validation.
pub fn build_depth_prepass(vertex: &Module, fragment: &Module) -> Option<DepthPrepassShaders> {
    let invariant_vertex = make_invariant_vertex(vertex)?;
    let (ep_idx, reachable) = check_fragment_eligible(fragment)?;
    let orig_info = validate_module(fragment)?;
    let summaries = summarize_functions(fragment, &reachable)?;
    let ep = &fragment.entry_points[ep_idx];
    if !block_has_kill(&ep.function.body, &summaries) {
        return None;
    }
    let full_cost = cost_of_function(&ep.function, &summaries);
    let mut prepass = fragment.clone();
    prepass.entry_points[ep_idx].function.result = None;
    prepass.entry_points[ep_idx].early_depth_test = None;
    let mut call_counts: HashMap<Handle<Function>, usize> = HashMap::new();
    count_calls(
        &prepass.entry_points[ep_idx].function.body,
        &mut call_counts,
    );
    for &fh in &reachable {
        count_calls(&prepass.functions[fh].body, &mut call_counts);
    }
    let type_index: TypeIndex = build_type_index(&prepass);
    let mut budget = MAX_ANALYSIS_STEPS;
    // Top-down slicing: entry point, then single-caller 0-arg void helpers (`main`, `hz_main`).
    let mut ctx = SliceCtx {
        summaries: &summaries,
        types: &type_index,
        budget: &mut budget,
    };
    let ep_info = orig_info.get_entry_point(ep_idx);
    let ep_demand = ctx.slice_fn(&mut prepass, Err(ep_idx), ep_info, &HashMap::new())?;
    let mut pending: Vec<(Handle<Function>, HashMap<GlobalKey, u8>)> = ep_demand
        .into_iter()
        .filter(|(fh, _)| call_counts.get(fh).copied() == Some(1))
        .collect();
    let (mut sliced, mut sliced_order) = (HashSet::new(), Vec::new());
    while let Some((fh, needed_globals)) = pending.pop() {
        if !sliced.insert(fh) {
            continue;
        }
        let f_ref = &prepass.functions[fh];
        if f_ref.result.is_some() || !f_ref.arguments.is_empty() {
            continue;
        }
        let demand = ctx.slice_fn(&mut prepass, Ok(fh), &orig_info[fh], &needed_globals)?;
        sliced_order.push((fh, needed_globals));
        for (callee, g_demands) in demand {
            if call_counts.get(&callee).copied() == Some(1) && !sliced.contains(&callee) {
                pending.push((callee, g_demands));
            }
        }
    }
    // Bottom-up cleanup: re-slice callers after leaf wrappers drop unused global reads.
    if sliced_order.len() > 1 {
        let mid_info = validate_module(&prepass)?;
        let mid_reachable = collect_reachable(&prepass, &prepass.entry_points[ep_idx].function)?;
        let mid_summaries = summarize_functions(&prepass, &mid_reachable)?;
        let mut mid_ctx = SliceCtx {
            summaries: &mid_summaries,
            types: &type_index,
            budget: &mut budget,
        };
        for (fh, needed_globals) in sliced_order[..sliced_order.len() - 1].iter().rev() {
            if mid_summaries.contains_key(fh) {
                let _ = mid_ctx.slice_fn(&mut prepass, Ok(*fh), &mid_info[*fh], needed_globals)?;
            }
        }
    }
    // Validate before compaction so malformed IR never reaches `naga::compact::compact`.
    validate_module(&prepass)?;
    naga::compact::compact(&mut prepass, naga::compact::KeepUnused::No);
    validate_module(&prepass)?;
    let prepass_ep_idx = prepass
        .entry_points
        .iter()
        .position(|e| e.stage == ShaderStage::Fragment && e.name == "main")?;
    let prepass_fn = &prepass.entry_points[prepass_ep_idx].function;
    let prepass_reachable = collect_reachable(&prepass, prepass_fn)?;
    let prepass_summaries = summarize_functions(&prepass, &prepass_reachable)?;
    let sliced_cost = cost_of_function(prepass_fn, &prepass_summaries);
    let mut shaded = fragment.clone();
    shaded.entry_points[ep_idx].early_depth_test = Some(EarlyDepthTest::Force);
    validate_module(&shaded)?;
    Some(DepthPrepassShaders {
        vertex: invariant_vertex,
        prepass_fragment: prepass,
        shaded_fragment: shaded,
        stats: KillSliceStats {
            full_texture_ops: full_cost.0,
            sliced_texture_ops: sliced_cost.0,
            full_weighted_ops: full_cost.1,
            sliced_weighted_ops: sliced_cost.1,
        },
    })
}

/// Iteratively visits every statement in `stmts` and nested control-flow blocks in pre-order;
/// stops early on `false`.
pub(super) fn visit_slice(stmts: &[Statement], f: &mut impl FnMut(&Statement) -> bool) -> bool {
    let mut stack: Vec<&Statement> = stmts.iter().rev().collect();
    while let Some(stmt) = stack.pop() {
        if !f(stmt) {
            return false;
        }
        match stmt {
            Statement::Block(b) => stack.extend(b.iter().rev()),
            Statement::If { accept, reject, .. } => {
                stack.extend(reject.iter().rev());
                stack.extend(accept.iter().rev());
            }
            Statement::Switch { cases, .. } => cases
                .iter()
                .rev()
                .for_each(|c| stack.extend(c.body.iter().rev())),
            Statement::Loop {
                body, continuing, ..
            } => {
                stack.extend(continuing.iter().rev());
                stack.extend(body.iter().rev());
            }
            _ => {}
        }
    }
    true
}

fn validate_module(module: &Module) -> Option<naga::valid::ModuleInfo> {
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator.validate(module).ok()
}

fn has_writable_storage_global(module: &Module) -> bool {
    module
        .global_variables
        .iter()
        .any(|(_, gv)| match gv.space {
            AddressSpace::Storage { access } => {
                access.contains(StorageAccess::STORE) || access.contains(StorageAccess::ATOMIC)
            }
            AddressSpace::Handle => matches!(
                module.types[gv.ty].inner,
                TypeInner::Image {
                    class: ImageClass::Storage { access, .. },
                    ..
                } if access.contains(StorageAccess::STORE) || access.contains(StorageAccess::ATOMIC)
            ),
            _ => false,
        })
}

fn is_forbidden_builtin(b: &Option<Binding>) -> bool {
    use BuiltIn as B;
    matches!(
        b,
        Some(Binding::BuiltIn(
            B::FragDepth
                | B::SampleMask
                | B::SubgroupSize
                | B::SubgroupInvocationId
                | B::NumSubgroups
                | B::SubgroupId
        ))
    )
}

fn check_stage_pure(module: &Module, stage: ShaderStage) -> Option<(usize, Vec<Handle<Function>>)> {
    if has_writable_storage_global(module) {
        return None;
    }
    let ep_idx = module
        .entry_points
        .iter()
        .position(|ep| ep.stage == stage && ep.name == "main")?;
    let ep_fn = &module.entry_points[ep_idx].function;
    let bad = |b: &Option<Binding>, ty: Handle<naga::Type>| {
        is_forbidden_builtin(b)
            || matches!(
                &module.types[ty].inner,
                TypeInner::Struct { members, .. } if members.iter().any(|m| is_forbidden_builtin(&m.binding))
            )
    };
    if ep_fn.arguments.iter().any(|a| bad(&a.binding, a.ty))
        || ep_fn.result.as_ref().is_some_and(|r| bad(&r.binding, r.ty))
    {
        return None;
    }
    let reachable = collect_reachable(module, ep_fn)?;
    let mut total_stmts = 0usize;
    check_function_pure(ep_fn, &mut total_stmts)?;
    for &fh in &reachable {
        check_function_pure(&module.functions[fh], &mut total_stmts)?;
    }
    Some((ep_idx, reachable))
}

fn make_invariant_vertex(vertex: &Module) -> Option<Module> {
    let (ep_idx, _) = check_stage_pure(vertex, ShaderStage::Vertex)?;
    let mut out = vertex.clone();
    let result = out.entry_points[ep_idx].function.result.as_mut()?;
    if let Some(Binding::BuiltIn(BuiltIn::Position { invariant })) = &mut result.binding {
        *invariant = true;
    } else {
        let res_ty = result.ty;
        let orig = out.types[res_ty].clone();
        let TypeInner::Struct { mut members, span } = orig.inner else {
            return None;
        };
        let mut found = false;
        for m in &mut members {
            if let Some(Binding::BuiltIn(BuiltIn::Position { invariant })) = &mut m.binding {
                *invariant = true;
                found = true;
            }
        }
        found.then_some(())?;
        let new_ty = out.types.insert(
            naga::Type {
                name: orig.name,
                inner: TypeInner::Struct { members, span },
            },
            Span::default(),
        );
        let ep_fn = &mut out.entry_points[ep_idx].function;
        ep_fn.result.as_mut()?.ty = new_ty;
        for (_, lv) in ep_fn.local_variables.iter_mut() {
            if lv.ty == res_ty {
                lv.ty = new_ty;
            }
        }
        for (_, expr) in ep_fn.expressions.iter_mut() {
            if let Expression::Compose { ty, .. } | Expression::ZeroValue(ty) = expr
                && *ty == res_ty
            {
                *ty = new_ty;
            }
        }
    }
    validate_module(&out)?;
    Some(out)
}

fn check_fragment_eligible(fragment: &Module) -> Option<(usize, Vec<Handle<Function>>)> {
    let (ep_idx, reachable) = check_stage_pure(fragment, ShaderStage::Fragment)?;
    fragment.entry_points[ep_idx]
        .early_depth_test
        .is_none()
        .then_some((ep_idx, reachable))
}

fn check_function_pure(func: &Function, total_stmts: &mut usize) -> Option<()> {
    use Expression as E;
    let impure = func.expressions.iter().any(|(_, e)| {
        matches!(
            e,
            E::SubgroupBallotResult
                | E::SubgroupOperationResult { .. }
                | E::RayQueryGetIntersection { .. }
                | E::RayQueryVertexPositions { .. }
                | E::RayQueryProceedResult
                | E::AtomicResult { .. }
                | E::WorkGroupUniformLoadResult { .. }
        )
    });
    if impure {
        return None;
    }
    let mut stack: Vec<(&[Statement], usize)> = vec![(&func.body, 0)];
    while let Some((stmts, depth)) = stack.pop() {
        if depth > MAX_CONTROL_DEPTH {
            return None;
        }
        for stmt in stmts {
            *total_stmts += 1;
            if *total_stmts > MAX_MODULE_STMTS {
                return None;
            }
            use Statement as S;
            match stmt {
                S::Emit(_)
                | S::Break
                | S::Continue
                | S::Return { .. }
                | S::Kill
                | S::Store { .. }
                | S::Call { .. } => {}
                S::Block(b) => stack.push((b, depth + 1)),
                S::If { accept, reject, .. } => {
                    stack.extend([(reject.as_ref(), depth + 1), (accept.as_ref(), depth + 1)])
                }
                S::Switch { cases, .. } => {
                    cases.iter().for_each(|c| stack.push((&c.body, depth + 1)))
                }
                S::Loop {
                    body, continuing, ..
                } => stack.extend([(continuing.as_ref(), depth + 1), (body.as_ref(), depth + 1)]),
                _ => return None,
            }
        }
    }
    Some(())
}

/// Iteratively collects reachable helpers in bottom-up topological order; returns `None` on
/// recursion, call chains deeper than [`MAX_CALL_DEPTH`], or oversized statement budgets.
fn collect_reachable(module: &Module, root: &Function) -> Option<Vec<Handle<Function>>> {
    let (mut order, mut visiting, mut visited) = (Vec::new(), HashSet::new(), HashSet::new());
    let mut stmts_seen = 0usize;
    let mut push_callees = |block: &Block,
                            depth: usize,
                            stack: &mut Vec<(Handle<Function>, usize, bool)>|
     -> Option<()> {
        let mut calls = Vec::new();
        visit_slice(block, &mut |stmt| {
            stmts_seen += 1;
            if let Statement::Call { function, .. } = stmt {
                calls.push(*function);
            }
            stmts_seen <= MAX_MODULE_STMTS
        })
        .then_some(())?;
        stack.extend(calls.into_iter().rev().map(|fh| (fh, depth, false)));
        Some(())
    };
    let mut stack = Vec::new();
    push_callees(&root.body, 1, &mut stack)?;
    while let Some((fh, depth, exiting)) = stack.pop() {
        if exiting {
            visiting.remove(&fh);
            order.push(fh);
            continue;
        }
        if visiting.contains(&fh) || (depth > MAX_CALL_DEPTH && !visited.contains(&fh)) {
            return None;
        }
        if !visited.insert(fh) {
            continue;
        }
        visiting.insert(fh);
        stack.push((fh, depth, true));
        push_callees(&module.functions[fh].body, depth + 1, &mut stack)?;
    }
    // Bottom-up call height check catches deep chains even when callees were visited leaf-first.
    let mut heights: HashMap<Handle<Function>, usize> = HashMap::new();
    for &fh in &order {
        let mut h = 1usize;
        visit_slice(&module.functions[fh].body, &mut |stmt| {
            if let Statement::Call { function, .. } = stmt {
                h = h.max(heights.get(function).copied().unwrap_or(0) + 1);
            }
            true
        });
        if h > MAX_CALL_DEPTH {
            return None;
        }
        heights.insert(fh, h);
    }
    Some(order)
}

fn count_calls(block: &Block, counts: &mut HashMap<Handle<Function>, usize>) {
    visit_slice(block, &mut |stmt| {
        if let Statement::Call { function, .. } = stmt {
            *counts.entry(*function).or_insert(0) += 1;
        }
        true
    });
}
