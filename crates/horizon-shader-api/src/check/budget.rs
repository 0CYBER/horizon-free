//! Advisory estimates of how much work a pack function does in one invocation.
//! Only the static stage counts in the parent module determine acceptance.
use super::{Composed, MAX_EXPRESSIONS, MAX_TEXTURE_READS, Problem, find_statement, located};
use crate::stages::RAY_LIGHT_PER_CELL;
use naga::{
    BinaryOperator as Op, Block, Expression as E, Function, Handle, Literal, LocalVariable, Module,
    Span, Statement as S,
};

pub(super) fn is_read(expression: &E) -> bool {
    matches!(expression, E::ImageSample { .. } | E::ImageLoad { .. })
}

pub(super) fn warning(module: &Module, composed: &Composed) -> Option<Problem> {
    // In validated IR each callee precedes all its callers. Compute its cost once,
    // even when one function calls the next many times over.
    let mut callees = Vec::with_capacity(module.functions.len());
    let mut lights_near = None;
    for (handle, function) in module.functions.iter() {
        let span = module.functions.get_span(handle).to_range();
        let prelude = span
            .as_ref()
            .is_some_and(|s| s.end <= composed.parts[0].1.end);
        if prelude && function.name.as_deref() == Some("ray_lights_near") {
            lights_near = Some(handle);
        }
        let invocation = Invocation {
            module,
            function,
            prelude,
            lights_near,
            callees: &callees,
            writes: writes(function),
        };
        let work = match invocation.cost() {
            Ok(work) => work,
            Err(span) => {
                return Some(located(
                    composed,
                    span.to_range().map(|r| r.start),
                    "cannot bound this loop for the cost estimate".into(),
                ));
            }
        };
        // Entry-point wrappers belong to the renderer. The whole-module check counts
        // their fixed work. Charge the pack for the helpers it actually calls.
        if !prelude {
            for (count, limit, what) in [
                (work.expressions, MAX_EXPRESSIONS, "expressions"),
                (work.texture_reads, MAX_TEXTURE_READS, "texture reads"),
            ] {
                if count > limit {
                    return Some(located(
                        composed,
                        span.as_ref().map(|s| s.start),
                        format!(
                            "estimated {count} {what} after expanding calls and loops (above {limit})"
                        ),
                    ));
                }
            }
        }
        callees.push(work);
    }
    None
}

#[derive(Clone, Copy, Default)]
struct Cost {
    expressions: usize,
    texture_reads: usize,
}

impl Cost {
    fn add(&mut self, other: Cost) {
        self.expressions = self.expressions.saturating_add(other.expressions);
        self.texture_reads = self.texture_reads.saturating_add(other.texture_reads);
    }

    fn include(&mut self, other: Cost) {
        self.expressions = self.expressions.max(other.expressions);
        self.texture_reads = self.texture_reads.max(other.texture_reads);
    }

    fn multiply(&mut self, multiplier: usize) {
        self.expressions = self.expressions.saturating_mul(multiplier);
        self.texture_reads = self.texture_reads.saturating_mul(multiplier);
    }
}

/// Count stores and possible writes via pointer arguments once across the whole function.
/// Only scalar locals are counters, so their pointers have no subfields.
fn writes(function: &Function) -> Vec<usize> {
    let mut counts = vec![0; function.local_variables.len()];
    let mut write = |pointer: Handle<E>| {
        if let E::LocalVariable(local) = function.expressions[pointer] {
            counts[local.index()] += 1;
        }
    };
    find_statement(&function.body, &mut |stmt| {
        match stmt {
            S::Store { pointer, .. } => write(*pointer),
            S::Call { arguments, .. } => {
                for &arg in arguments {
                    write(arg);
                }
            }
            _ => {}
        }
        false
    });
    counts
}

struct Invocation<'a> {
    module: &'a Module,
    function: &'a Function,
    prelude: bool,
    lights_near: Option<Handle<Function>>,
    callees: &'a [Cost],
    writes: Vec<usize>,
}

impl Invocation<'_> {
    fn cost(&self) -> Result<Cost, Span> {
        let mut cost = self.block(&self.function.body, Cost::default())?;
        let initial = self
            .function
            .expressions
            .iter()
            .filter(|(_, e)| e.needs_pre_emit())
            .count();
        cost.expressions = cost.expressions.saturating_add(initial);
        Ok(cost)
    }

    fn emitted(&self, range: &naga::Range<E>) -> Cost {
        Cost {
            expressions: range.index_range().len(),
            texture_reads: range
                .clone()
                .filter(|&id| is_read(&self.function.expressions[id]))
                .count(),
        }
    }

    /// Walk backwards so a branch inherits only the work reachable after it.
    /// A return or discard ends the path before any following statements.
    fn block(&self, block: &Block, mut cost: Cost) -> Result<Cost, Span> {
        for (i, stmt) in block.iter().enumerate().rev() {
            match stmt {
                S::Return { .. } | S::Kill => cost = Cost::default(),
                S::Emit(range) => cost.add(self.emitted(range)),
                S::Block(inner) => cost = self.block(inner, cost)?,
                S::If { accept, reject, .. } => {
                    let mut branch = self.block(accept, cost)?;
                    branch.include(self.block(reject, cost)?);
                    cost = branch;
                }
                S::Switch { cases, .. } => {
                    let mut largest = Cost::default();
                    let mut next = cost;
                    for case in cases.iter().rev() {
                        let tail = if case.fall_through { next } else { cost };
                        next = self.block(&case.body, tail)?;
                        largest.include(next);
                    }
                    cost = largest;
                }
                S::Loop {
                    body, continuing, ..
                } => {
                    let tail = self.block(continuing, Cost::default())?;
                    let mut iteration = self.block(body, tail)?;
                    // The engine's ray traversal and atomic retry loops depend on the
                    // GPU. Count one pass through them, including pack callbacks.
                    if !self.prelude {
                        let previous = i.checked_sub(1).map(|j| &block[j]);
                        let count =
                            self.iterations(body, continuing, previous).ok_or_else(|| {
                                block
                                    .span_iter()
                                    .nth(i)
                                    .map(|(_, span)| *span)
                                    .unwrap_or_default()
                            })?;
                        iteration.multiply(count);
                        // One final evaluation of the guard, even with zero iterations.
                        for stmt in body {
                            let S::Emit(range) = stmt else { break };
                            cost.add(self.emitted(range));
                        }
                    }
                    cost.add(iteration);
                }
                S::Call { function, .. } => {
                    // Include a call even when it produces no result expression.
                    cost.expressions = cost.expressions.saturating_add(1);
                    cost.add(self.callees[function.index()]);
                }
                _ => {}
            }
        }
        Ok(cost)
    }

    fn integer(&self, expression: Handle<E>) -> Option<i128> {
        let value = match self.function.expressions[expression] {
            E::Constant(id) => &self.module.global_expressions[self.module.constants[id].init],
            ref other => other,
        };
        match *value {
            E::ZeroValue(_) => Some(0),
            E::Literal(Literal::U16(n)) => Some(i128::from(n)),
            E::Literal(Literal::I16(n)) => Some(i128::from(n)),
            E::Literal(Literal::U32(n)) => Some(i128::from(n)),
            E::Literal(Literal::I32(n)) => Some(i128::from(n)),
            E::Literal(Literal::U64(n)) => Some(i128::from(n)),
            E::Literal(Literal::I64(n)) => Some(i128::from(n)),
            _ => None,
        }
    }

    /// The renderer caps the number of lights in each cell. Only its prelude
    /// function has that contract, and the cap is an upper bound, never a minimum.
    fn limit(&self, expression: Handle<E>, op: Op) -> Option<i128> {
        if matches!(op, Op::Less | Op::LessEqual)
            && let E::AccessIndex { base, index: 1 } = self.function.expressions[expression]
            && let E::CallResult(callee) = self.function.expressions[base]
            && Some(callee) == self.lights_near
        {
            return Some(i128::from(RAY_LIGHT_PER_CELL));
        }
        self.integer(expression)
    }

    /// Both the comparison and the update must read the counter anew in each iteration.
    fn loaded(&self, block: &Block, expression: Handle<E>) -> Option<Handle<LocalVariable>> {
        let E::Load { pointer } = self.function.expressions[expression] else {
            return None;
        };
        let E::LocalVariable(local) = self.function.expressions[pointer] else {
            return None;
        };
        let fresh = block.iter().any(|stmt| match stmt {
            S::Emit(range) => range.index_range().contains(&(expression.index() as u32)),
            _ => false,
        });
        fresh.then_some(local)
    }

    /// Recognize the leading conditional break and the continuing update Naga emits
    /// for a WGSL for-loop. An earlier break or return can only reduce this count.
    fn iterations(&self, body: &Block, continuing: &Block, previous: Option<&S>) -> Option<usize> {
        let expressions = &self.function.expressions;
        let mut tests = body.iter().filter(|s| !matches!(s, S::Emit(_)));
        let S::If {
            condition,
            accept,
            reject,
        } = tests.next()?
        else {
            return None;
        };
        if !accept.is_empty() || !matches!(&reject[..], [S::Break]) {
            return None;
        }
        let E::Binary {
            mut op,
            left,
            right,
        } = expressions[*condition]
        else {
            return None;
        };
        let (local, limit) = if let Some(local) = self.loaded(body, left) {
            (local, self.limit(right, op)?)
        } else {
            op = match op {
                Op::Less => Op::Greater,
                Op::LessEqual => Op::GreaterEqual,
                Op::Greater => Op::Less,
                Op::GreaterEqual => Op::LessEqual,
                _ => return None,
            };
            (self.loaded(body, right)?, self.limit(left, op)?)
        };
        // Naga hoists a constant initializer to the function's entry except inside
        // another loop, where a Store resets it immediately before this loop.
        let counter = &self.function.local_variables[local];
        let is_counter = |pointer: Handle<E>| matches!(expressions[pointer], E::LocalVariable(id) if id == local);
        let start = match (self.writes[local.index()], previous) {
            (1, _) => match counter.init {
                Some(expr) => self.integer(expr)?,
                None => 0,
            },
            (2, Some(S::Store { pointer, value })) if is_counter(*pointer) => {
                self.integer(*value)?
            }
            _ => return None,
        };

        let mut updates = continuing.iter().filter(|s| !matches!(s, S::Emit(_)));
        let S::Store { pointer, value } = updates.next()? else {
            return None;
        };
        if updates.next().is_some() || !is_counter(*pointer) {
            return None;
        }
        let E::Binary {
            op: update,
            left,
            right,
        } = expressions[*value]
        else {
            return None;
        };
        if self.loaded(continuing, left) != Some(local) {
            return None;
        }
        let amount = self.integer(right)?;
        let step = match update {
            Op::Add => amount,
            Op::Subtract => -amount,
            // Workgroup reductions halve a positive stride until it reaches zero.
            // A divisor of at least two takes at most the integer's bit width.
            Op::Divide if amount >= 2 && op == Op::Greater && limit >= 0 => {
                let mut n = start;
                let mut count = 0;
                while n > limit {
                    n /= amount;
                    count += 1;
                }
                return Some(count);
            }
            _ => return None,
        };

        // Distance to the first excluded value, rounded up to a whole number
        // of steps. Even the last update must not wrap in the counter's type.
        let distance = match op {
            Op::Less if step > 0 => limit - start,
            Op::LessEqual if step > 0 => limit - start + 1,
            Op::Greater if step < 0 => start - limit,
            Op::GreaterEqual if step < 0 => start - limit + 1,
            _ => return None,
        };
        let count = (distance.max(0) + step.abs() - 1) / step.abs();
        let end = start.checked_add(count.checked_mul(step)?)?;
        let naga::TypeInner::Scalar(scalar) = self.module.types[counter.ty].inner else {
            return None;
        };
        let fits = match (scalar.kind, scalar.width) {
            (naga::ScalarKind::Sint, 2) => i16::try_from(end).is_ok(),
            (naga::ScalarKind::Sint, 4) => i32::try_from(end).is_ok(),
            (naga::ScalarKind::Sint, 8) => i64::try_from(end).is_ok(),
            (naga::ScalarKind::Uint, 2) => u16::try_from(end).is_ok(),
            (naga::ScalarKind::Uint, 4) => u32::try_from(end).is_ok(),
            (naga::ScalarKind::Uint, 8) => u64::try_from(end).is_ok(),
            _ => false,
        };
        if !fits {
            return None;
        }
        usize::try_from(count).ok()
    }
}
