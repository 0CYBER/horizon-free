//! Prunes `Statement::If` branches whose condition is statically constant (for example,
//! entity- or item-only `discard` checks in terrain shaders after terrain-constant `HzDraw`
//! uniforms are folded), then compacts the module so unreachable `Statement::Kill`, helper
//! functions, and dead code are removed from the emitted IR.

use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{
    BinaryOperator, Block, Constant, Expression, Function, Handle, Literal, LocalVariable, Module,
    Scalar, Statement, TypeInner, UnaryOperator,
};

/// Upper bound on visited statements and expressions across one module so pathological
/// inputs never cause noticeable compile latency.
const MAX_PRUNE_STEPS: usize = 200_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConstVal {
    Bool(bool),
    I32(i32),
    U32(u32),
}

/// Prunes provably dead `Statement::If` branches in `module`. When at least one branch is
/// pruned and the compacted module passes full Naga validation, replaces `module` in place
/// and returns `true`; otherwise leaves `module` untouched and returns `false`.
pub(super) fn prune(module: &mut Module) -> bool {
    let mut candidate = module.clone();
    let mut budget = MAX_PRUNE_STEPS;
    let mut changed = false;

    for (_, func) in candidate.functions.iter_mut() {
        let Some(c) = prune_function(
            &candidate.constants,
            &candidate.global_expressions,
            &candidate.types,
            func,
            &mut budget,
        ) else {
            return false;
        };
        changed |= c;
    }
    for ep in &mut candidate.entry_points {
        let Some(c) = prune_function(
            &candidate.constants,
            &candidate.global_expressions,
            &candidate.types,
            &mut ep.function,
            &mut budget,
        ) else {
            return false;
        };
        changed |= c;
    }
    if !changed {
        return false;
    }
    naga::compact::compact(&mut candidate, naga::compact::KeepUnused::No);
    let valid = crate::on_glsl_stack(|| {
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .subgroup_operations(naga::valid::SubgroupOperationSet::all())
            .subgroup_stages(naga::valid::ShaderStages::all())
            .validate(&candidate)
            .is_ok()
    })
    .unwrap_or(false);
    if valid {
        *module = candidate;
        true
    } else {
        false
    }
}

struct ModuleConsts<'a> {
    constants: &'a naga::Arena<Constant>,
    global_expressions: &'a naga::Arena<Expression>,
    types: &'a naga::UniqueArena<naga::Type>,
}

fn charge_n(budget: &mut usize, n: usize) -> Option<()> {
    *budget = budget.checked_sub(n.max(1))?;
    Some(())
}

fn charge(budget: &mut usize) -> Option<()> {
    charge_n(budget, 1)
}

fn prune_function(
    constants: &naga::Arena<Constant>,
    global_expressions: &naga::Arena<Expression>,
    types: &naga::UniqueArena<naga::Type>,
    func: &mut Function,
    budget: &mut usize,
) -> Option<bool> {
    let mc = ModuleConsts {
        constants,
        global_expressions,
        types,
    };
    charge_n(
        budget,
        func.local_variables
            .len()
            .saturating_add(func.expressions.len()),
    )?;
    let mut locals: Vec<Option<ConstVal>> = vec![None; func.local_variables.len()];
    for (h, lv) in func.local_variables.iter() {
        charge(budget)?;
        if let Some(init) = lv.init {
            locals[h.index()] = eval_non_emitted(init, &mc, &func.expressions, budget)?;
        }
    }
    let mut emitted: Vec<Option<ConstVal>> = vec![None; func.expressions.len()];
    let mut changed = false;
    let body = std::mem::take(&mut func.body);
    let (new_body, _) = prune_block(
        &mc,
        &func.expressions,
        body,
        &mut locals,
        &mut emitted,
        &mut changed,
        budget,
    )?;
    func.body = new_body;
    Some(changed)
}

fn eval_global_expr(
    handle: Handle<Expression>,
    mc: &ModuleConsts<'_>,
    budget: &mut usize,
) -> Option<Option<ConstVal>> {
    charge(budget)?;
    let val = match mc.global_expressions[handle] {
        Expression::Literal(Literal::Bool(b)) => Some(ConstVal::Bool(b)),
        Expression::Literal(Literal::I32(i)) => Some(ConstVal::I32(i)),
        Expression::Literal(Literal::U32(u)) => Some(ConstVal::U32(u)),
        Expression::Constant(c) => eval_global_expr(mc.constants[c].init, mc, budget)?,
        Expression::ZeroValue(ty) => match mc.types[ty].inner {
            TypeInner::Scalar(Scalar::BOOL) => Some(ConstVal::Bool(false)),
            TypeInner::Scalar(Scalar::I32) => Some(ConstVal::I32(0)),
            TypeInner::Scalar(Scalar::U32) => Some(ConstVal::U32(0)),
            _ => None,
        },
        Expression::Unary { op, expr } => eval_unary(op, eval_global_expr(expr, mc, budget)?),
        Expression::Binary { op, left, right } => {
            let l = eval_global_expr(left, mc, budget)?;
            let r = eval_global_expr(right, mc, budget)?;
            eval_binary(op, l, r)
        }
        Expression::As { expr, target } => eval_as(eval_global_expr(expr, mc, budget)?, target),
        _ => None,
    };
    Some(val)
}

fn eval_non_emitted(
    handle: Handle<Expression>,
    mc: &ModuleConsts<'_>,
    expressions: &naga::Arena<Expression>,
    budget: &mut usize,
) -> Option<Option<ConstVal>> {
    charge(budget)?;
    let val = match expressions[handle] {
        Expression::Literal(Literal::Bool(b)) => Some(ConstVal::Bool(b)),
        Expression::Literal(Literal::I32(i)) => Some(ConstVal::I32(i)),
        Expression::Literal(Literal::U32(u)) => Some(ConstVal::U32(u)),
        Expression::Constant(c) => eval_global_expr(mc.constants[c].init, mc, budget)?,
        Expression::ZeroValue(ty) => match mc.types[ty].inner {
            TypeInner::Scalar(Scalar::BOOL) => Some(ConstVal::Bool(false)),
            TypeInner::Scalar(Scalar::I32) => Some(ConstVal::I32(0)),
            TypeInner::Scalar(Scalar::U32) => Some(ConstVal::U32(0)),
            _ => None,
        },
        _ => None,
    };
    Some(val)
}

fn cached_or_const(
    handle: Handle<Expression>,
    mc: &ModuleConsts<'_>,
    expressions: &naga::Arena<Expression>,
    emitted: &[Option<ConstVal>],
    budget: &mut usize,
) -> Option<Option<ConstVal>> {
    if let Some(v) = emitted[handle.index()] {
        return Some(Some(v));
    }
    eval_non_emitted(handle, mc, expressions, budget)
}

fn eval_emitted_expr(
    handle: Handle<Expression>,
    mc: &ModuleConsts<'_>,
    expressions: &naga::Arena<Expression>,
    locals: &[Option<ConstVal>],
    emitted: &[Option<ConstVal>],
    budget: &mut usize,
) -> Option<Option<ConstVal>> {
    charge(budget)?;
    let val = match expressions[handle] {
        Expression::Literal(Literal::Bool(b)) => Some(ConstVal::Bool(b)),
        Expression::Literal(Literal::I32(i)) => Some(ConstVal::I32(i)),
        Expression::Literal(Literal::U32(u)) => Some(ConstVal::U32(u)),
        Expression::Constant(c) => eval_global_expr(mc.constants[c].init, mc, budget)?,
        Expression::ZeroValue(ty) => match mc.types[ty].inner {
            TypeInner::Scalar(Scalar::BOOL) => Some(ConstVal::Bool(false)),
            TypeInner::Scalar(Scalar::I32) => Some(ConstVal::I32(0)),
            TypeInner::Scalar(Scalar::U32) => Some(ConstVal::U32(0)),
            _ => None,
        },
        Expression::Load { pointer } => match expressions[pointer] {
            Expression::LocalVariable(lv) => locals[lv.index()],
            _ => None,
        },
        Expression::Unary { op, expr } => {
            let v = cached_or_const(expr, mc, expressions, emitted, budget)?;
            eval_unary(op, v)
        }
        Expression::Binary { op, left, right } => {
            let l = cached_or_const(left, mc, expressions, emitted, budget)?;
            let r = cached_or_const(right, mc, expressions, emitted, budget)?;
            eval_binary(op, l, r)
        }
        Expression::As { expr, target } => {
            let v = cached_or_const(expr, mc, expressions, emitted, budget)?;
            eval_as(v, target)
        }
        Expression::Select {
            condition,
            accept,
            reject,
        } => match cached_or_const(condition, mc, expressions, emitted, budget)? {
            Some(ConstVal::Bool(true)) => {
                cached_or_const(accept, mc, expressions, emitted, budget)?
            }
            Some(ConstVal::Bool(false)) => {
                cached_or_const(reject, mc, expressions, emitted, budget)?
            }
            _ => None,
        },
        _ => None,
    };
    Some(val)
}

fn eval_unary(op: UnaryOperator, v: Option<ConstVal>) -> Option<ConstVal> {
    match (op, v?) {
        (UnaryOperator::LogicalNot, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
        (UnaryOperator::Negate, ConstVal::I32(i)) => i.checked_neg().map(ConstVal::I32),
        (UnaryOperator::BitwiseNot, ConstVal::I32(i)) => Some(ConstVal::I32(!i)),
        (UnaryOperator::BitwiseNot, ConstVal::U32(u)) => Some(ConstVal::U32(!u)),
        _ => None,
    }
}

fn eval_binary(
    op: BinaryOperator,
    left: Option<ConstVal>,
    right: Option<ConstVal>,
) -> Option<ConstVal> {
    use BinaryOperator as Op;
    match (op, left, right) {
        (Op::LogicalAnd, Some(ConstVal::Bool(false)), _)
        | (Op::LogicalAnd, _, Some(ConstVal::Bool(false))) => return Some(ConstVal::Bool(false)),
        (Op::LogicalOr, Some(ConstVal::Bool(true)), _)
        | (Op::LogicalOr, _, Some(ConstVal::Bool(true))) => return Some(ConstVal::Bool(true)),
        _ => {}
    }
    match (op, left?, right?) {
        (Op::Equal, ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a == b)),
        (Op::NotEqual, ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a != b)),
        (Op::LogicalAnd, ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a && b)),
        (Op::LogicalOr, ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a || b)),

        (Op::Equal, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a == b)),
        (Op::NotEqual, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a != b)),
        (Op::Less, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a < b)),
        (Op::LessEqual, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a <= b)),
        (Op::Greater, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a > b)),
        (Op::GreaterEqual, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::Bool(a >= b)),
        (Op::Add, ConstVal::I32(a), ConstVal::I32(b)) => a.checked_add(b).map(ConstVal::I32),
        (Op::Subtract, ConstVal::I32(a), ConstVal::I32(b)) => a.checked_sub(b).map(ConstVal::I32),
        (Op::Multiply, ConstVal::I32(a), ConstVal::I32(b)) => a.checked_mul(b).map(ConstVal::I32),
        (Op::Divide, ConstVal::I32(a), ConstVal::I32(b)) => a.checked_div(b).map(ConstVal::I32),
        (Op::Modulo, ConstVal::I32(a), ConstVal::I32(b)) if a >= 0 && b > 0 => {
            Some(ConstVal::I32(a % b))
        }
        (Op::And, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::I32(a & b)),
        (Op::InclusiveOr, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::I32(a | b)),
        (Op::ExclusiveOr, ConstVal::I32(a), ConstVal::I32(b)) => Some(ConstVal::I32(a ^ b)),

        (Op::Equal, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a == b)),
        (Op::NotEqual, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a != b)),
        (Op::Less, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a < b)),
        (Op::LessEqual, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a <= b)),
        (Op::Greater, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a > b)),
        (Op::GreaterEqual, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::Bool(a >= b)),
        (Op::Add, ConstVal::U32(a), ConstVal::U32(b)) => a.checked_add(b).map(ConstVal::U32),
        (Op::Subtract, ConstVal::U32(a), ConstVal::U32(b)) => a.checked_sub(b).map(ConstVal::U32),
        (Op::Multiply, ConstVal::U32(a), ConstVal::U32(b)) => a.checked_mul(b).map(ConstVal::U32),
        (Op::Divide, ConstVal::U32(a), ConstVal::U32(b)) => a.checked_div(b).map(ConstVal::U32),
        (Op::Modulo, ConstVal::U32(a), ConstVal::U32(b)) if b > 0 => Some(ConstVal::U32(a % b)),
        (Op::And, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::U32(a & b)),
        (Op::InclusiveOr, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::U32(a | b)),
        (Op::ExclusiveOr, ConstVal::U32(a), ConstVal::U32(b)) => Some(ConstVal::U32(a ^ b)),
        _ => None,
    }
}

fn eval_as(v: Option<ConstVal>, target: Scalar) -> Option<ConstVal> {
    use naga::ScalarKind as K;
    match (v?, target.kind, target.width) {
        (ConstVal::Bool(b), K::Sint, 4) => Some(ConstVal::I32(i32::from(b))),
        (ConstVal::Bool(b), K::Uint, 4) => Some(ConstVal::U32(u32::from(b))),
        (ConstVal::I32(i), K::Bool, 1) => Some(ConstVal::Bool(i != 0)),
        (ConstVal::U32(u), K::Bool, 1) => Some(ConstVal::Bool(u != 0)),
        (ConstVal::I32(i), K::Uint, 4) => Some(ConstVal::U32(i as u32)),
        (ConstVal::U32(u), K::Sint, 4) => Some(ConstVal::I32(u as i32)),
        (ConstVal::I32(i), K::Sint, 4) => Some(ConstVal::I32(i)),
        (ConstVal::U32(u), K::Uint, 4) => Some(ConstVal::U32(u)),
        (ConstVal::Bool(b), K::Bool, 1) => Some(ConstVal::Bool(b)),
        _ => None,
    }
}

enum PointerRoot {
    Local(Handle<LocalVariable>),
    Other,
    Unknown,
}

fn pointer_root(expressions: &naga::Arena<Expression>, mut h: Handle<Expression>) -> PointerRoot {
    for _ in 0..64 {
        match expressions[h] {
            Expression::LocalVariable(lv) => return PointerRoot::Local(lv),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => h = base,
            // In Naga IR only `LocalVariable` (possibly indexed via `Access`/`AccessIndex`) can
            // address one of this function's own `local_variables`; scalars, globals, and formal
            // parameters cannot alias caller-owned locals.
            _ => return PointerRoot::Other,
        }
    }
    PointerRoot::Unknown
}

fn invalidate_pointer(
    expressions: &naga::Arena<Expression>,
    ptr: Handle<Expression>,
    locals: &mut [Option<ConstVal>],
    budget: &mut usize,
) -> Option<()> {
    match pointer_root(expressions, ptr) {
        PointerRoot::Local(lv) => locals[lv.index()] = None,
        PointerRoot::Other => {}
        PointerRoot::Unknown => {
            charge_n(budget, locals.len())?;
            locals.fill(None);
        }
    }
    Some(())
}

/// Prunes `block` in place, returning `(pruned_block, terminates_enclosing_block)`.
fn prune_block(
    mc: &ModuleConsts<'_>,
    expressions: &naga::Arena<Expression>,
    block: Block,
    locals: &mut [Option<ConstVal>],
    emitted: &mut [Option<ConstVal>],
    changed: &mut bool,
    budget: &mut usize,
) -> Option<(Block, bool)> {
    let mut out = Block::with_capacity(block.len());
    for (stmt, span) in block.span_into_iter() {
        charge(budget)?;
        match stmt {
            Statement::Emit(range) => {
                for h in range.clone() {
                    emitted[h.index()] =
                        eval_emitted_expr(h, mc, expressions, locals, emitted, budget)?;
                }
                out.push(Statement::Emit(range), span);
            }
            Statement::Store { pointer, value } => {
                if let Expression::LocalVariable(lv) = expressions[pointer] {
                    locals[lv.index()] = cached_or_const(value, mc, expressions, emitted, budget)?;
                } else {
                    invalidate_pointer(expressions, pointer, locals, budget)?;
                }
                out.push(Statement::Store { pointer, value }, span);
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                let cond = cached_or_const(condition, mc, expressions, emitted, budget)?;
                match cond {
                    Some(ConstVal::Bool(true)) => {
                        *changed = true;
                        let (kept, term) =
                            prune_block(mc, expressions, accept, locals, emitted, changed, budget)?;
                        for (s, sp) in kept.span_into_iter() {
                            out.push(s, sp);
                        }
                        if term {
                            return Some((out, true));
                        }
                    }
                    Some(ConstVal::Bool(false)) => {
                        *changed = true;
                        let (kept, term) =
                            prune_block(mc, expressions, reject, locals, emitted, changed, budget)?;
                        for (s, sp) in kept.span_into_iter() {
                            out.push(s, sp);
                        }
                        if term {
                            return Some((out, true));
                        }
                    }
                    _ => {
                        charge_n(budget, locals.len().saturating_mul(2))?;
                        let mut accept_locals = locals.to_vec();
                        let mut reject_locals = locals.to_vec();
                        let (accept, term_a) = prune_block(
                            mc,
                            expressions,
                            accept,
                            &mut accept_locals,
                            emitted,
                            changed,
                            budget,
                        )?;
                        let (reject, term_r) = prune_block(
                            mc,
                            expressions,
                            reject,
                            &mut reject_locals,
                            emitted,
                            changed,
                            budget,
                        )?;
                        match (term_a, term_r) {
                            (true, true) => {
                                out.push(
                                    Statement::If {
                                        condition,
                                        accept,
                                        reject,
                                    },
                                    span,
                                );
                                return Some((out, true));
                            }
                            (true, false) => locals.copy_from_slice(&reject_locals),
                            (false, true) => locals.copy_from_slice(&accept_locals),
                            (false, false) => {
                                for ((slot, &a), &r) in
                                    locals.iter_mut().zip(&accept_locals).zip(&reject_locals)
                                {
                                    *slot = if a == r { a } else { None };
                                }
                            }
                        }
                        out.push(
                            Statement::If {
                                condition,
                                accept,
                                reject,
                            },
                            span,
                        );
                    }
                }
            }
            Statement::Block(inner) => {
                let (inner, term) =
                    prune_block(mc, expressions, inner, locals, emitted, changed, budget)?;
                out.push(Statement::Block(inner), span);
                if term {
                    return Some((out, true));
                }
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                charge_n(budget, locals.len())?;
                locals.fill(None);
                let (body, _) =
                    prune_block(mc, expressions, body, locals, emitted, changed, budget)?;
                charge_n(budget, locals.len())?;
                locals.fill(None);
                let (continuing, _) = prune_block(
                    mc,
                    expressions,
                    continuing,
                    locals,
                    emitted,
                    changed,
                    budget,
                )?;
                charge_n(budget, locals.len())?;
                locals.fill(None);
                out.push(
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            Statement::Switch { selector, cases } => {
                charge_n(budget, locals.len())?;
                locals.fill(None);
                let mut new_cases = Vec::with_capacity(cases.len());
                for mut case in cases {
                    charge_n(budget, locals.len())?;
                    locals.fill(None);
                    let (body, _) =
                        prune_block(mc, expressions, case.body, locals, emitted, changed, budget)?;
                    case.body = body;
                    new_cases.push(case);
                }
                charge_n(budget, locals.len())?;
                locals.fill(None);
                out.push(
                    Statement::Switch {
                        selector,
                        cases: new_cases,
                    },
                    span,
                );
            }
            Statement::Call {
                function,
                arguments,
                result,
            } => {
                charge_n(budget, arguments.len())?;
                for &arg in &arguments {
                    invalidate_pointer(expressions, arg, locals, budget)?;
                }
                out.push(
                    Statement::Call {
                        function,
                        arguments,
                        result,
                    },
                    span,
                );
            }
            stmt @ (Statement::Return { .. } | Statement::Break | Statement::Continue) => {
                out.push(stmt, span);
                return Some((out, true));
            }
            // `Statement::Kill` demotes to a helper invocation on backends that support
            // quad derivatives, so keep following statements and merge locals conservatively.
            Statement::Kill => {
                out.push(Statement::Kill, span);
            }
            other => {
                out.push(other, span);
            }
        }
    }
    Some((out, false))
}
