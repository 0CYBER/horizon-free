use alloc::{
    borrow::Cow,
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use core::mem;

use hashbrown::HashSet;
use thiserror::Error;

use super::PipelineConstants;
use crate::{
    Arena, Block, Constant, Expression, Function, Handle, Literal, Module, Override, Range, Scalar,
    Span, Statement, TypeInner, WithSpan,
    arena::HandleVec,
    compact::{KeepUnused, compact},
    ir,
    proc::{ConstantEvaluator, ConstantEvaluatorError, Emitter},
    valid::{Capabilities, ModuleInfo, ValidationError, ValidationFlags, Validator},
};

// Possibly unused if not compiled with no_std
#[allow(unused_imports)]
use num_traits::float::FloatCore as _;

#[derive(Error, Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub enum PipelineConstantError {
    #[error("Missing value for pipeline-overridable constant with identifier string: '{0}'")]
    MissingValue(String),
    #[error("pipeline-overridable constant '{0}' not found in the shader")]
    NotFound(String),
    #[error(
        "Source f64 value needs to be finite ({}) for number destinations",
        "NaNs and Inifinites are not allowed"
    )]
    SrcNeedsToBeFinite,
    #[error("Source f64 value doesn't fit in destination")]
    DstRangeTooSmall,
    #[error(transparent)]
    ConstantEvaluatorError(#[from] ConstantEvaluatorError),
    #[error(transparent)]
    ValidationError(#[from] Box<WithSpan<ValidationError>>),
    #[error("workgroup_size override isn't strictly positive")]
    NegativeWorkgroupSize,
    #[error("max vertices or max primitives is negative")]
    NegativeMeshOutputMax,
}

/// Compact `module` and replace all overrides with constants.
///
/// `module` must be valid. Both compaction and constant evaluation may produce
/// invalid results (e.g. replace an invalid expression with a constant) for
/// invalid modules.
///
/// If `entry_point` is specified, remove all other entry points from the
/// returned module. Without this, re-validation will fail if any entry point
/// uses an override whose value wasn't provided.
///
/// If no changes are needed, this just returns `Cow::Borrowed` references to
/// `module` and `module_info`. Otherwise, it clones `module`, retains only the
/// selected entry point, compacts the module, edits its [`global_expressions`]
/// arena to contain only fully-evaluated expressions, and returns the
/// simplified module and its validation results.
///
/// The module returned has an empty `overrides` arena, and the
/// `global_expressions` arena contains only fully-evaluated expressions.
///
/// [`global_expressions`]: Module::global_expressions
pub fn process_overrides<'a>(
    module: &'a Module,
    module_info: &'a ModuleInfo,
    entry_point: Option<(ir::ShaderStage, &str)>,
    pipeline_constants: &PipelineConstants,
) -> Result<(Cow<'a, Module>, Cow<'a, ModuleInfo>), PipelineConstantError> {
    let mut handles = module
        .overrides
        .iter()
        .map(|(handle, _)| handle)
        .collect::<Vec<_>>();
    for c in pipeline_constants.keys() {
        let c_id = c.parse().ok();
        if let Some((i, _)) = handles.iter().enumerate().find(|&(_, handle)| {
            let o = &module.overrides[*handle];
            if o.id.is_some() {
                o.id == c_id
            } else {
                o.name.as_deref() == Some(c.as_str())
            }
        }) {
            handles.swap_remove(i);
        } else {
            return Err(PipelineConstantError::NotFound(c.clone()));
        }
    }

    if (entry_point.is_none() || module.entry_points.len() <= 1) && module.overrides.is_empty() {
        // We skip compacting the module here mostly to reduce the risk of
        // hitting corner cases like https://github.com/gfx-rs/wgpu/issues/7793.
        // Compaction doesn't cost very much [1], so it would also be reasonable
        // to do it unconditionally. Even when there is a single entry point or
        // when no entry point is specified, it is still possible that there
        // are unreferenced items in the module that would be removed by this
        // compaction.
        //
        // [1]: https://github.com/gfx-rs/wgpu/pull/7703#issuecomment-2902153760
        return Ok((Cow::Borrowed(module), Cow::Borrowed(module_info)));
    }

    let mut module = module.clone();
    if let Some((ep_stage, ep_name)) = entry_point {
        module
            .entry_points
            .retain(|ep| ep.stage == ep_stage && ep.name == ep_name);
    }

    // Compact the module to remove anything not reachable from an entry point.
    // This is necessary because we may not have values for overrides that are
    // not reachable from the/an entry point.
    compact(&mut module, KeepUnused::No);

    // If there are no overrides in the module, then we can skip the rest.
    if module.overrides.is_empty() {
        return revalidate(module);
    }

    // A map from override handles to the handles of the constants
    // we've replaced them with.
    let mut override_map = HandleVec::with_capacity(module.overrides.len());

    // A map from `module`'s original global expression handles to
    // handles in the new, simplified global expression arena.
    let mut adjusted_global_expressions = HandleVec::with_capacity(module.global_expressions.len());

    // The set of constants whose initializer handles we've already
    // updated to refer to the newly built global expression arena.
    //
    // All constants in `module` must have their `init` handles
    // updated to point into the new, simplified global expression
    // arena. Some of these we can most easily handle as a side effect
    // during the simplification process, but we must handle the rest
    // in a final fixup pass, guided by `adjusted_global_expressions`. We
    // add their handles to this set, so that the final fixup step can
    // leave them alone.
    let mut adjusted_constant_initializers = HashSet::with_capacity(module.constants.len());

    let mut global_expression_kind_tracker = crate::proc::ExpressionKindTracker::new();
    let mut layouter = crate::proc::Layouter::default();

    // An iterator through the original overrides table, consumed in
    // approximate tandem with the global expressions.
    let mut overrides = module.overrides.take();
    let mut override_iter = overrides.iter_mut_span();

    // Do two things in tandem:
    //
    // - Rebuild the global expression arena from scratch, fully
    //   evaluating all expressions, and replacing each `Override`
    //   expression in `module.global_expressions` with a `Constant`
    //   expression.
    //
    // - Build a new `Constant` in `module.constants` to take the
    //   place of each `Override`.
    //
    // Build a map from old global expression handles to their
    // fully-evaluated counterparts in `adjusted_global_expressions` as we
    // go.
    //
    // Why in tandem? Overrides refer to expressions, and expressions
    // refer to overrides, so we can't disentangle the two into
    // separate phases. However, we can take advantage of the fact
    // that the overrides and expressions must form a DAG, and work
    // our way from the leaves to the roots, replacing and evaluating
    // as we go.
    //
    // Although the two loops are nested, this is really two
    // alternating phases: we adjust and evaluate constant expressions
    // until we hit an `Override` expression, at which point we switch
    // to building `Constant`s for `Overrides` until we've handled the
    // one used by the expression. Then we switch back to processing
    // expressions. Because we know they form a DAG, we know the
    // `Override` expressions we encounter can only have initializers
    // referring to global expressions we've already simplified.
    for (old_h, expr, span) in module.global_expressions.drain() {
        let mut expr = match expr {
            Expression::Override(h) => {
                let c_h = if let Some(new_h) = override_map.get(h) {
                    *new_h
                } else {
                    let mut new_h = None;
                    for entry in override_iter.by_ref() {
                        let stop = entry.0 == h;
                        new_h = Some(process_override(
                            entry,
                            pipeline_constants,
                            &mut module,
                            &mut override_map,
                            &adjusted_global_expressions,
                            &mut adjusted_constant_initializers,
                            &mut global_expression_kind_tracker,
                        )?);
                        if stop {
                            break;
                        }
                    }
                    new_h.unwrap()
                };
                Expression::Constant(c_h)
            }
            Expression::Constant(c_h) => {
                if adjusted_constant_initializers.insert(c_h) {
                    let init = &mut module.constants[c_h].init;
                    *init = adjusted_global_expressions[*init];
                }
                expr
            }
            expr => expr,
        };
        let mut evaluator = ConstantEvaluator::for_wgsl_module(
            &mut module,
            &mut global_expression_kind_tracker,
            &mut layouter,
            false,
        );
        adjust_expr(&adjusted_global_expressions, &mut expr);
        let h = evaluator.try_eval_and_append(expr, span)?;
        adjusted_global_expressions.insert(old_h, h);
    }

    // Finish processing any overrides we didn't visit in the loop above.
    for entry in override_iter {
        match *entry.1 {
            Override { name: Some(_), .. } | Override { id: Some(_), .. } => {
                process_override(
                    entry,
                    pipeline_constants,
                    &mut module,
                    &mut override_map,
                    &adjusted_global_expressions,
                    &mut adjusted_constant_initializers,
                    &mut global_expression_kind_tracker,
                )?;
            }
            Override {
                init: Some(ref mut init),
                ..
            } => {
                *init = adjusted_global_expressions[*init];
            }
            _ => {}
        }
    }

    // Update the initialization expression handles of all `Constant`s
    // and `GlobalVariable`s. Skip `Constant`s we'd already updated en
    // passant.
    for (_, c) in module
        .constants
        .iter_mut()
        .filter(|&(c_h, _)| !adjusted_constant_initializers.contains(&c_h))
    {
        c.init = adjusted_global_expressions[c.init];
    }

    for (_, v) in module.global_variables.iter_mut() {
        if let Some(ref mut init) = v.init {
            *init = adjusted_global_expressions[*init];
        }
    }

    let mut functions = module.functions.take();
    for (_, function) in functions.iter_mut() {
        process_function(&mut module, &override_map, &mut layouter, function)?;
    }
    module.functions = functions;

    let mut entry_points = mem::take(&mut module.entry_points);
    for ep in entry_points.iter_mut() {
        process_function(&mut module, &override_map, &mut layouter, &mut ep.function)?;
        process_workgroup_size_override(&mut module, &adjusted_global_expressions, ep)?;
        process_mesh_shader_overrides(&mut module, &adjusted_global_expressions, ep)?;
    }
    module.entry_points = entry_points;
    module.overrides = overrides;

    // Constant-folded branches (e.g. `if SPRITE_ARRAYS == 1u { return ... }` or
    // `if HDR_LIGHTING && ...`) may leave whole helper functions and texture/sampler
    // bindings unreachable; compact them out before codegen so GLSL drivers like
    // Intel HD 4000 (`ig7icd64.dll` / `igdusc64.dll`) do not have to inline and
    // compile dead multi-sampler switch trees.
    compact(&mut module, KeepUnused::No);

    // Now that we've rewritten all the expressions, we need to
    // recompute their types and other metadata. For the time being,
    // do a full re-validation.
    revalidate(module)
}

fn revalidate(
    module: Module,
) -> Result<(Cow<'static, Module>, Cow<'static, ModuleInfo>), PipelineConstantError> {
    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
    let module_info = validator.validate_resolved_overrides(&module)?;
    Ok((Cow::Owned(module), Cow::Owned(module_info)))
}

fn process_workgroup_size_override(
    module: &mut Module,
    adjusted_global_expressions: &HandleVec<Expression, Handle<Expression>>,
    ep: &mut crate::EntryPoint,
) -> Result<(), PipelineConstantError> {
    match ep.workgroup_size_overrides {
        None => {}
        Some(overrides) => {
            overrides.iter().enumerate().try_for_each(
                |(i, overridden)| -> Result<(), PipelineConstantError> {
                    match *overridden {
                        None => Ok(()),
                        Some(h) => {
                            ep.workgroup_size[i] = module
                                .to_ctx()
                                .get_const_val(adjusted_global_expressions[h])
                                .map(|n| {
                                    if n == 0 {
                                        Err(PipelineConstantError::NegativeWorkgroupSize)
                                    } else {
                                        Ok(n)
                                    }
                                })
                                .map_err(|_| PipelineConstantError::NegativeWorkgroupSize)??;
                            Ok(())
                        }
                    }
                },
            )?;
            ep.workgroup_size_overrides = None;
        }
    }
    Ok(())
}

fn process_mesh_shader_overrides(
    module: &mut Module,
    adjusted_global_expressions: &HandleVec<Expression, Handle<Expression>>,
    ep: &mut crate::EntryPoint,
) -> Result<(), PipelineConstantError> {
    if let Some(ref mut mesh_info) = ep.mesh_info {
        if let Some(r#override) = mesh_info.max_vertices_override {
            mesh_info.max_vertices = module
                .to_ctx()
                .get_const_val(adjusted_global_expressions[r#override])
                .map_err(|_| PipelineConstantError::NegativeMeshOutputMax)?;
            mesh_info.max_vertices_override = None;
        }
        if let Some(r#override) = mesh_info.max_primitives_override {
            mesh_info.max_primitives = module
                .to_ctx()
                .get_const_val(adjusted_global_expressions[r#override])
                .map_err(|_| PipelineConstantError::NegativeMeshOutputMax)?;
            mesh_info.max_primitives_override = None;
        }
    }
    Ok(())
}

/// Add a [`Constant`] to `module` for the override `old_h`.
///
/// Add the new `Constant` to `override_map` and `adjusted_constant_initializers`.
fn process_override(
    (old_h, r#override, span): (Handle<Override>, &mut Override, &Span),
    pipeline_constants: &PipelineConstants,
    module: &mut Module,
    override_map: &mut HandleVec<Override, Handle<Constant>>,
    adjusted_global_expressions: &HandleVec<Expression, Handle<Expression>>,
    adjusted_constant_initializers: &mut HashSet<Handle<Constant>>,
    global_expression_kind_tracker: &mut crate::proc::ExpressionKindTracker,
) -> Result<Handle<Constant>, PipelineConstantError> {
    // Determine which key to use for `r#override` in `pipeline_constants`.
    let key = if let Some(id) = r#override.id {
        Cow::Owned(id.to_string())
    } else if let Some(ref name) = r#override.name {
        Cow::Borrowed(name)
    } else {
        unreachable!();
    };

    // Generate a global expression for `r#override`'s value, either
    // from the provided `pipeline_constants` table or its initializer
    // in the module.
    let init = if let Some(value) = pipeline_constants.get::<str>(&key) {
        let literal = match module.types[r#override.ty].inner {
            TypeInner::Scalar(scalar) => map_value_to_literal(*value, scalar)?,
            _ => unreachable!(),
        };
        let expr = module
            .global_expressions
            .append(Expression::Literal(literal), Span::UNDEFINED);
        global_expression_kind_tracker.insert(expr, crate::proc::ExpressionKind::Const);
        expr
    } else if let Some(init) = r#override.init {
        adjusted_global_expressions[init]
    } else {
        return Err(PipelineConstantError::MissingValue(key.to_string()));
    };

    // Generate a new `Constant` to represent the override's value.
    let constant = Constant {
        name: r#override.name.clone(),
        ty: r#override.ty,
        init,
    };
    let h = module.constants.append(constant, *span);
    override_map.insert(old_h, h);
    adjusted_constant_initializers.insert(h);
    r#override.init = Some(init);
    Ok(h)
}

/// Replace all override expressions in `function` with fully-evaluated constants.
///
/// Replace all `Expression::Override`s in `function`'s expression arena with
/// the corresponding `Expression::Constant`s, as given in `override_map`.
/// Replace any expressions whose values are now known with their fully
/// evaluated form.
///
/// If `h` is a `Handle<Override>`, then `override_map[h]` is the
/// `Handle<Constant>` for the override's final value.
fn process_function(
    module: &mut Module,
    override_map: &HandleVec<Override, Handle<Constant>>,
    layouter: &mut crate::proc::Layouter,
    function: &mut Function,
) -> Result<(), ConstantEvaluatorError> {
    // A map from original local expression handles to
    // handles in the new, local expression arena.
    let mut adjusted_local_expressions = HandleVec::with_capacity(function.expressions.len());

    let mut local_expression_kind_tracker = crate::proc::ExpressionKindTracker::new();

    let mut expressions = function.expressions.take();

    // Dummy `emitter` and `block` for the constant evaluator.
    // We can ignore the concept of emitting expressions here since
    // expressions have already been covered by a `Statement::Emit`
    // in the frontend.
    // The only thing we might have to do is remove some expressions
    // that have been covered by a `Statement::Emit`. See the docs of
    // `filter_emits_in_block` for the reasoning.
    let mut emitter = Emitter::default();
    let mut block = Block::new();

    let mut evaluator = ConstantEvaluator::for_wgsl_function(
        module,
        &mut function.expressions,
        &mut local_expression_kind_tracker,
        layouter,
        &mut emitter,
        &mut block,
        false,
    );

    for (old_h, mut expr, span) in expressions.drain() {
        if let Expression::Override(h) = expr {
            expr = Expression::Constant(override_map[h]);
        }
        adjust_expr(&adjusted_local_expressions, &mut expr);
        let h = evaluator.try_eval_and_append(expr, span)?;
        adjusted_local_expressions.insert(old_h, h);
    }

    adjust_block(&adjusted_local_expressions, &mut function.body);

    filter_emits_in_block(&mut function.body, &function.expressions);

    let mut local_consts = crate::FastHashMap::default();
    let emitted_bools = crate::FastHashMap::default();
    prune_constant_branches_in_block(
        &mut function.body,
        &function.expressions,
        &module.constants,
        &module.global_expressions,
        &mut local_consts,
        &emitted_bools,
    );

    // Update local expression initializers.
    for (_, local) in function.local_variables.iter_mut() {
        if let &mut Some(ref mut init) = &mut local.init {
            *init = adjusted_local_expressions[*init];
        }
    }

    // We've changed the keys of `function.named_expression`, so we have to
    // rebuild it from scratch, dropping names whose expressions were pruned
    // along with dead branches so `compact` can remove dead calls/bindings.
    let mut live_exprs = crate::FastHashSet::default();
    collect_live_exprs_in_block(&function.body, &mut live_exprs);
    let named_expressions = mem::take(&mut function.named_expressions);
    for (expr_h, name) in named_expressions {
        let new_h = adjusted_local_expressions[expr_h];
        let keep = live_exprs.contains(&new_h)
            || matches!(
                function.expressions[new_h],
                Expression::FunctionArgument(_)
                    | Expression::Literal(_)
                    | Expression::Constant(_)
                    | Expression::ZeroValue(_)
                    | Expression::LocalVariable(_)
            );
        if keep {
            function.named_expressions.insert(new_h, name);
        }
    }

    Ok(())
}

/// Replace every expression handle in `expr` with its counterpart
/// given by `new_pos`.
fn adjust_expr(new_pos: &HandleVec<Expression, Handle<Expression>>, expr: &mut Expression) {
    let adjust = |expr: &mut Handle<Expression>| {
        *expr = new_pos[*expr];
    };
    match *expr {
        Expression::Compose {
            ref mut components,
            ty: _,
        } => {
            for c in components.iter_mut() {
                adjust(c);
            }
        }
        Expression::Access {
            ref mut base,
            ref mut index,
        } => {
            adjust(base);
            adjust(index);
        }
        Expression::AccessIndex {
            ref mut base,
            index: _,
        } => {
            adjust(base);
        }
        Expression::Splat {
            ref mut value,
            size: _,
        } => {
            adjust(value);
        }
        Expression::Swizzle {
            ref mut vector,
            size: _,
            pattern: _,
        } => {
            adjust(vector);
        }
        Expression::Load { ref mut pointer } => {
            adjust(pointer);
        }
        Expression::ImageSample {
            ref mut image,
            ref mut sampler,
            ref mut coordinate,
            ref mut array_index,
            ref mut offset,
            ref mut level,
            ref mut depth_ref,
            gather: _,
            clamp_to_edge: _,
        } => {
            adjust(image);
            adjust(sampler);
            adjust(coordinate);
            if let Some(e) = array_index.as_mut() {
                adjust(e);
            }
            if let Some(e) = offset.as_mut() {
                adjust(e);
            }
            match *level {
                crate::SampleLevel::Exact(ref mut expr)
                | crate::SampleLevel::Bias(ref mut expr) => {
                    adjust(expr);
                }
                crate::SampleLevel::Gradient {
                    ref mut x,
                    ref mut y,
                } => {
                    adjust(x);
                    adjust(y);
                }
                _ => {}
            }
            if let Some(e) = depth_ref.as_mut() {
                adjust(e);
            }
        }
        Expression::ImageLoad {
            ref mut image,
            ref mut coordinate,
            ref mut array_index,
            ref mut sample,
            ref mut level,
        } => {
            adjust(image);
            adjust(coordinate);
            if let Some(e) = array_index.as_mut() {
                adjust(e);
            }
            if let Some(e) = sample.as_mut() {
                adjust(e);
            }
            if let Some(e) = level.as_mut() {
                adjust(e);
            }
        }
        Expression::ImageQuery {
            ref mut image,
            ref mut query,
        } => {
            adjust(image);
            match *query {
                crate::ImageQuery::Size { ref mut level } => {
                    if let Some(e) = level.as_mut() {
                        adjust(e);
                    }
                }
                crate::ImageQuery::NumLevels
                | crate::ImageQuery::NumLayers
                | crate::ImageQuery::NumSamples => {}
            }
        }
        Expression::Unary {
            ref mut expr,
            op: _,
        } => {
            adjust(expr);
        }
        Expression::Binary {
            ref mut left,
            ref mut right,
            op: _,
        } => {
            adjust(left);
            adjust(right);
        }
        Expression::Select {
            ref mut condition,
            ref mut accept,
            ref mut reject,
        } => {
            adjust(condition);
            adjust(accept);
            adjust(reject);
        }
        Expression::Derivative {
            ref mut expr,
            axis: _,
            ctrl: _,
        } => {
            adjust(expr);
        }
        Expression::Relational {
            ref mut argument,
            fun: _,
        } => {
            adjust(argument);
        }
        Expression::Math {
            ref mut arg,
            ref mut arg1,
            ref mut arg2,
            ref mut arg3,
            fun: _,
        } => {
            adjust(arg);
            if let Some(e) = arg1.as_mut() {
                adjust(e);
            }
            if let Some(e) = arg2.as_mut() {
                adjust(e);
            }
            if let Some(e) = arg3.as_mut() {
                adjust(e);
            }
        }
        Expression::As {
            ref mut expr,
            target: _,
        } => {
            adjust(expr);
        }
        Expression::Bitcast {
            ref mut expr,
            ty: _,
        } => {
            adjust(expr);
        }
        Expression::ArrayLength(ref mut expr) => {
            adjust(expr);
        }
        Expression::RayQueryGetIntersection {
            ref mut query,
            committed: _,
        } => {
            adjust(query);
        }
        Expression::Literal(_)
        | Expression::FunctionArgument(_)
        | Expression::GlobalVariable(_)
        | Expression::LocalVariable(_)
        | Expression::CallResult(_)
        | Expression::RayQueryProceedResult
        | Expression::Constant(_)
        | Expression::Override(_)
        | Expression::ZeroValue(_)
        | Expression::AtomicResult {
            ty: _,
            comparison: _,
        }
        | Expression::WorkGroupUniformLoadResult { ty: _ }
        | Expression::SubgroupBallotResult
        | Expression::SubgroupOperationResult { .. } => {}
        Expression::RayQueryVertexPositions {
            ref mut query,
            committed: _,
        } => {
            adjust(query);
        }
        Expression::HitObjectQuery {
            ref mut hit_object,
            query: _,
        } => {
            adjust(hit_object);
        }
        Expression::CooperativeLoad { ref mut data, .. } => {
            adjust(&mut data.pointer);
            adjust(&mut data.stride);
        }
        Expression::CooperativeMultiplyAdd {
            ref mut a,
            ref mut b,
            ref mut c,
        } => {
            adjust(a);
            adjust(b);
            adjust(c);
        }
    }
}

/// Replace every expression handle in `block` with its counterpart
/// given by `new_pos`.
fn adjust_block(new_pos: &HandleVec<Expression, Handle<Expression>>, block: &mut Block) {
    for stmt in block.iter_mut() {
        adjust_stmt(new_pos, stmt);
    }
}

/// Replace every expression handle in `stmt` with its counterpart
/// given by `new_pos`.
fn adjust_reorder_hint(
    hint: &mut Option<crate::ReorderHint>,
    adjust: impl Fn(&mut Handle<Expression>),
) {
    if let Some(crate::ReorderHint {
        ref mut hint,
        ref mut bits,
    }) = *hint
    {
        adjust(hint);
        adjust(bits);
    }
}

fn adjust_stmt(new_pos: &HandleVec<Expression, Handle<Expression>>, stmt: &mut Statement) {
    let adjust = |expr: &mut Handle<Expression>| {
        *expr = new_pos[*expr];
    };
    match *stmt {
        Statement::Emit(ref mut range) => {
            if let Some((mut first, mut last)) = range.first_and_last() {
                adjust(&mut first);
                adjust(&mut last);
                *range = Range::new_from_bounds(first, last);
            }
        }
        Statement::Block(ref mut block) => {
            adjust_block(new_pos, block);
        }
        Statement::If {
            ref mut condition,
            ref mut accept,
            ref mut reject,
        } => {
            adjust(condition);
            adjust_block(new_pos, accept);
            adjust_block(new_pos, reject);
        }
        Statement::Switch {
            ref mut selector,
            ref mut cases,
        } => {
            adjust(selector);
            for case in cases.iter_mut() {
                adjust_block(new_pos, &mut case.body);
            }
        }
        Statement::Loop {
            ref mut body,
            ref mut continuing,
            ref mut break_if,
        } => {
            adjust_block(new_pos, body);
            adjust_block(new_pos, continuing);
            if let Some(e) = break_if.as_mut() {
                adjust(e);
            }
        }
        Statement::Return { ref mut value } => {
            if let Some(e) = value.as_mut() {
                adjust(e);
            }
        }
        Statement::Store {
            ref mut pointer,
            ref mut value,
        } => {
            adjust(pointer);
            adjust(value);
        }
        Statement::ImageStore {
            ref mut image,
            ref mut coordinate,
            ref mut array_index,
            ref mut value,
        } => {
            adjust(image);
            adjust(coordinate);
            if let Some(e) = array_index.as_mut() {
                adjust(e);
            }
            adjust(value);
        }
        Statement::Atomic {
            ref mut pointer,
            ref mut value,
            ref mut result,
            ref mut fun,
        } => {
            adjust(pointer);
            adjust(value);
            if let Some(ref mut result) = *result {
                adjust(result);
            }
            match *fun {
                crate::AtomicFunction::Exchange {
                    compare: Some(ref mut compare),
                } => {
                    adjust(compare);
                }
                crate::AtomicFunction::Add
                | crate::AtomicFunction::Subtract
                | crate::AtomicFunction::And
                | crate::AtomicFunction::ExclusiveOr
                | crate::AtomicFunction::InclusiveOr
                | crate::AtomicFunction::Min
                | crate::AtomicFunction::Max
                | crate::AtomicFunction::Exchange { compare: None } => {}
            }
        }
        Statement::ImageAtomic {
            ref mut image,
            ref mut coordinate,
            ref mut array_index,
            fun: _,
            ref mut value,
            ref mut result,
        } => {
            adjust(image);
            adjust(coordinate);
            if let Some(ref mut array_index) = *array_index {
                adjust(array_index);
            }
            adjust(value);
            if let Some(result) = result {
                adjust(result);
            }
        }
        Statement::WorkGroupUniformLoad {
            ref mut pointer,
            ref mut result,
        } => {
            adjust(pointer);
            adjust(result);
        }
        Statement::SubgroupBallot {
            ref mut result,
            ref mut predicate,
        } => {
            if let Some(ref mut predicate) = *predicate {
                adjust(predicate);
            }
            adjust(result);
        }
        Statement::SubgroupCollectiveOperation {
            ref mut argument,
            ref mut result,
            ..
        } => {
            adjust(argument);
            adjust(result);
        }
        Statement::SubgroupGather {
            ref mut mode,
            ref mut argument,
            ref mut result,
        } => {
            match *mode {
                crate::GatherMode::BroadcastFirst => {}
                crate::GatherMode::Broadcast(ref mut index)
                | crate::GatherMode::Shuffle(ref mut index)
                | crate::GatherMode::ShuffleDown(ref mut index)
                | crate::GatherMode::ShuffleUp(ref mut index)
                | crate::GatherMode::ShuffleXor(ref mut index)
                | crate::GatherMode::QuadBroadcast(ref mut index) => {
                    adjust(index);
                }
                crate::GatherMode::QuadSwap(_) => {}
            }
            adjust(argument);
            adjust(result)
        }
        Statement::SubgroupBallotFindBit {
            order: _,
            ref mut argument,
            ref mut result,
        } => {
            adjust(argument);
            adjust(result);
        }
        Statement::Call {
            ref mut arguments,
            ref mut result,
            function: _,
        } => {
            for argument in arguments.iter_mut() {
                adjust(argument);
            }
            if let Some(e) = result.as_mut() {
                adjust(e);
            }
        }
        Statement::RayQuery {
            ref mut query,
            ref mut fun,
        } => {
            adjust(query);
            match *fun {
                crate::RayQueryFunction::Initialize {
                    ref mut acceleration_structure,
                    ref mut descriptor,
                } => {
                    adjust(acceleration_structure);
                    adjust(descriptor);
                }
                crate::RayQueryFunction::Proceed { ref mut result } => {
                    adjust(result);
                }
                crate::RayQueryFunction::GenerateIntersection { ref mut hit_t } => {
                    adjust(hit_t);
                }
                crate::RayQueryFunction::ConfirmIntersection => {}
                crate::RayQueryFunction::Terminate => {}
                crate::RayQueryFunction::Begin => {}
            }
        }
        Statement::HitObject {
            ref mut hit_object,
            ref mut fun,
        } => {
            adjust(hit_object);
            match *fun {
                crate::HitObjectFunction::TraceRay {
                    ref mut acceleration_structure,
                    ref mut descriptor,
                    ref mut payload,
                } => {
                    adjust(acceleration_structure);
                    adjust(descriptor);
                    adjust(payload);
                }
                crate::HitObjectFunction::RecordMiss { ref mut descriptor } => {
                    adjust(descriptor);
                }
                crate::HitObjectFunction::RecordFromQuery { ref mut query } => {
                    adjust(query);
                }
                crate::HitObjectFunction::RecordEmpty => {}
                crate::HitObjectFunction::ExecuteShader { ref mut payload } => {
                    adjust(payload);
                }
                crate::HitObjectFunction::Reorder { ref mut hint } => {
                    adjust_reorder_hint(hint, adjust);
                }
            }
        }
        Statement::CooperativeStore {
            ref mut target,
            ref mut data,
        } => {
            adjust(target);
            adjust(&mut data.pointer);
            adjust(&mut data.stride);
        }
        Statement::RayPipelineFunction(ref mut func) => match *func {
            crate::RayPipelineFunction::ReorderThread {
                ref mut hint,
                ref mut bits,
            } => {
                adjust(hint);
                adjust(bits);
            }
            crate::RayPipelineFunction::TraceRay {
                ref mut acceleration_structure,
                ref mut descriptor,
                ref mut payload,
            } => {
                adjust(acceleration_structure);
                adjust(descriptor);
                adjust(payload);
            }
        },
        Statement::DebugPrintf {
            format: _,
            ref mut arguments,
        } => {
            for argument in arguments.iter_mut() {
                adjust(argument);
            }
        }
        Statement::Break
        | Statement::Continue
        | Statement::Kill
        | Statement::ControlBarrier(_)
        | Statement::MemoryBarrier(_) => {}
    }
}

/// Collects expression handles covered by [`Statement::Emit`] in `block` and its nested statements.
fn collect_live_exprs_in_block(
    block: &Block,
    live: &mut crate::FastHashSet<Handle<Expression>>,
) {
    for stmt in block.iter() {
        match *stmt {
            Statement::Emit(ref range) => {
                for h in range.clone() {
                    live.insert(h);
                }
            }
            Statement::Block(ref b) => collect_live_exprs_in_block(b, live),
            Statement::If {
                condition,
                ref accept,
                ref reject,
            } => {
                live.insert(condition);
                collect_live_exprs_in_block(accept, live);
                collect_live_exprs_in_block(reject, live);
            }
            Statement::Switch {
                selector,
                ref cases,
            } => {
                live.insert(selector);
                for c in cases {
                    collect_live_exprs_in_block(&c.body, live);
                }
            }
            Statement::Loop {
                ref body,
                ref continuing,
                break_if,
            } => {
                collect_live_exprs_in_block(body, live);
                collect_live_exprs_in_block(continuing, live);
                if let Some(h) = break_if {
                    live.insert(h);
                }
            }
            Statement::Return { value } => {
                if let Some(h) = value {
                    live.insert(h);
                }
            }
            Statement::Store { pointer, value } => {
                live.insert(pointer);
                live.insert(value);
            }
            Statement::ImageStore {
                image,
                coordinate,
                array_index,
                value,
            } => {
                live.insert(image);
                live.insert(coordinate);
                if let Some(h) = array_index {
                    live.insert(h);
                }
                live.insert(value);
            }
            Statement::Atomic {
                pointer,
                value,
                result,
                ref fun,
            } => {
                live.insert(pointer);
                live.insert(value);
                if let Some(h) = result {
                    live.insert(h);
                }
                if let crate::AtomicFunction::Exchange { compare: Some(h) } = *fun {
                    live.insert(h);
                }
            }
            Statement::ImageAtomic {
                image,
                coordinate,
                array_index,
                value,
                result,
                ..
            } => {
                live.insert(image);
                live.insert(coordinate);
                if let Some(h) = array_index {
                    live.insert(h);
                }
                live.insert(value);
                if let Some(result) = result {
                    live.insert(result);
                }
            }
            Statement::WorkGroupUniformLoad { pointer, result } => {
                live.insert(pointer);
                live.insert(result);
            }
            Statement::Call {
                ref arguments,
                result,
                ..
            } => {
                for &h in arguments {
                    live.insert(h);
                }
                if let Some(h) = result {
                    live.insert(h);
                }
            }
            Statement::RayQuery { query, ref fun } => {
                live.insert(query);
                if let crate::RayQueryFunction::Initialize {
                    acceleration_structure,
                    descriptor,
                } = *fun
                {
                    live.insert(acceleration_structure);
                    live.insert(descriptor);
                }
            }
            Statement::SubgroupBallot { result, predicate } => {
                live.insert(result);
                if let Some(h) = predicate {
                    live.insert(h);
                }
            }
            Statement::SubgroupCollectiveOperation {
                argument, result, ..
            } => {
                live.insert(argument);
                live.insert(result);
            }
            Statement::SubgroupGather {
                ref mode,
                argument,
                result,
            } => {
                live.insert(argument);
                live.insert(result);
                match *mode {
                    crate::GatherMode::BroadcastFirst => {}
                    crate::GatherMode::Broadcast(h)
                    | crate::GatherMode::Shuffle(h)
                    | crate::GatherMode::ShuffleDown(h)
                    | crate::GatherMode::ShuffleUp(h)
                    | crate::GatherMode::ShuffleXor(h)
                    | crate::GatherMode::QuadBroadcast(h) => {
                        live.insert(h);
                    }
                    crate::GatherMode::QuadSwap(_) => {}
                }
            }
            Statement::CooperativeStore { target, ref data } => {
                live.insert(target);
                live.insert(data.pointer);
                live.insert(data.stride);
            }
            Statement::RayPipelineFunction(ref fun) => match *fun {
                crate::RayPipelineFunction::TraceRay {
                    acceleration_structure,
                    descriptor,
                    payload,
                } => {
                    live.insert(acceleration_structure);
                    live.insert(descriptor);
                    live.insert(payload);
                }
                crate::RayPipelineFunction::ReorderThread { hint, bits } => {
                    live.insert(hint);
                    live.insert(bits);
                }
            },
            Statement::HitObject { hit_object, .. } => {
                live.insert(hit_object);
            }
            Statement::SubgroupBallotFindBit {
                argument, result, ..
            } => {
                live.insert(argument);
                live.insert(result);
            }
            Statement::DebugPrintf { ref arguments, .. } => {
                for &arg in arguments {
                    live.insert(arg);
                }
            }
            Statement::Break
            | Statement::Continue
            | Statement::Kill
            | Statement::ControlBarrier(_)
            | Statement::MemoryBarrier(_) => {}
        }
    }
}

fn root_local_variable(
    mut handle: Handle<Expression>,
    expressions: &Arena<Expression>,
) -> Option<Handle<crate::LocalVariable>> {
    loop {
        match expressions[handle] {
            Expression::LocalVariable(lv) => return Some(lv),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
                handle = base;
            }
            _ => return None,
        }
    }
}

fn collect_written_locals(
    block: &Block,
    expressions: &Arena<Expression>,
    written: &mut crate::FastHashSet<Handle<crate::LocalVariable>>,
) {
    for stmt in block.iter() {
        match *stmt {
            Statement::Store { pointer, .. }
            | Statement::Atomic { pointer, .. }
            | Statement::WorkGroupUniformLoad { pointer, .. } => {
                if let Some(lv) = root_local_variable(pointer, expressions) {
                    written.insert(lv);
                }
            }
            Statement::Call { ref arguments, .. } => {
                for &arg in arguments {
                    if let Some(lv) = root_local_variable(arg, expressions) {
                        written.insert(lv);
                    }
                }
            }
            Statement::Block(ref b) => collect_written_locals(b, expressions, written),
            Statement::If {
                ref accept,
                ref reject,
                ..
            } => {
                collect_written_locals(accept, expressions, written);
                collect_written_locals(reject, expressions, written);
            }
            Statement::Switch { ref cases, .. } => {
                for c in cases {
                    collect_written_locals(&c.body, expressions, written);
                }
            }
            Statement::Loop {
                ref body,
                ref continuing,
                ..
            } => {
                collect_written_locals(body, expressions, written);
                collect_written_locals(continuing, expressions, written);
            }
            _ => {}
        }
    }
}

fn eval_const_bool(
    handle: Handle<Expression>,
    expressions: &Arena<Expression>,
    constants: &Arena<Constant>,
    global_expressions: &Arena<Expression>,
    emitted_bools: Option<&crate::FastHashMap<Handle<Expression>, bool>>,
) -> Option<bool> {
    if let Some(b) = emitted_bools.and_then(|map| map.get(&handle).copied()) {
        return Some(b);
    }
    match expressions[handle] {
        Expression::Literal(Literal::Bool(b)) => Some(b),
        Expression::Constant(c) => eval_const_bool(
            constants[c].init,
            global_expressions,
            constants,
            global_expressions,
            None,
        ),
        Expression::Unary {
            op: crate::UnaryOperator::LogicalNot,
            expr,
        } => eval_const_bool(
            expr,
            expressions,
            constants,
            global_expressions,
            emitted_bools,
        )
        .map(|b| !b),
        Expression::Binary {
            op: crate::BinaryOperator::LogicalAnd,
            left,
            right,
        } => match eval_const_bool(
            left,
            expressions,
            constants,
            global_expressions,
            emitted_bools,
        ) {
            Some(false) => Some(false),
            Some(true) => eval_const_bool(
                right,
                expressions,
                constants,
                global_expressions,
                emitted_bools,
            ),
            None => None,
        },
        Expression::Binary {
            op: crate::BinaryOperator::LogicalOr,
            left,
            right,
        } => match eval_const_bool(
            left,
            expressions,
            constants,
            global_expressions,
            emitted_bools,
        ) {
            Some(true) => Some(true),
            Some(false) => eval_const_bool(
                right,
                expressions,
                constants,
                global_expressions,
                emitted_bools,
            ),
            None => None,
        },
        _ => None,
    }
}

/// Evaluates `handle` at its own [`Statement::Emit`]: only an [`Expression::Load`]
/// emitted right here reads from `local_consts`, so later mutations cannot
/// retroactively change an already-emitted snapshot.
fn eval_const_bool_at_emit(
    handle: Handle<Expression>,
    expressions: &Arena<Expression>,
    constants: &Arena<Constant>,
    global_expressions: &Arena<Expression>,
    emitted_bools: &crate::FastHashMap<Handle<Expression>, bool>,
    local_consts: &crate::FastHashMap<Handle<crate::LocalVariable>, bool>,
) -> Option<bool> {
    if let Expression::Load { pointer } = expressions[handle] {
        if let Expression::LocalVariable(lv) = expressions[pointer] {
            return local_consts.get(&lv).copied();
        }
        return None;
    }
    eval_const_bool(
        handle,
        expressions,
        constants,
        global_expressions,
        Some(emitted_bools),
    )
}

/// Simplifies `Statement::If` whose condition became a compile-time boolean constant
/// after override evaluation (including WGSL short-circuit `&&`/`||` chains lowered
/// through temporary boolean locals), and drops unreachable statements after an
/// unconditional terminator in the same block. Returns `true` if `block`
/// unconditionally terminates.
fn prune_constant_branches_in_block(
    block: &mut Block,
    expressions: &Arena<Expression>,
    constants: &Arena<Constant>,
    global_expressions: &Arena<Expression>,
    local_consts: &mut crate::FastHashMap<Handle<crate::LocalVariable>, bool>,
    parent_emitted: &crate::FastHashMap<Handle<Expression>, bool>,
) -> bool {
    let original = mem::replace(block, Block::with_capacity(block.len()));
    let mut emitted_bools = parent_emitted.clone();
    let mut terminated = false;
    for (stmt, span) in original.span_into_iter() {
        if terminated {
            break;
        }
        match stmt {
            Statement::Emit(ref range) => {
                for expr_h in range.clone() {
                    if let Some(b) = eval_const_bool_at_emit(
                        expr_h,
                        expressions,
                        constants,
                        global_expressions,
                        &emitted_bools,
                        local_consts,
                    ) {
                        emitted_bools.insert(expr_h, b);
                    }
                }
                block.push(stmt, span);
            }
            Statement::Store { pointer, value } => {
                if let Expression::LocalVariable(lv) = expressions[pointer] {
                    match eval_const_bool(
                        value,
                        expressions,
                        constants,
                        global_expressions,
                        Some(&emitted_bools),
                    ) {
                        Some(b) => {
                            local_consts.insert(lv, b);
                        }
                        None => {
                            local_consts.remove(&lv);
                        }
                    }
                } else if let Some(lv) = root_local_variable(pointer, expressions) {
                    local_consts.remove(&lv);
                }
                block.push(Statement::Store { pointer, value }, span);
            }
            Statement::If {
                condition,
                mut accept,
                mut reject,
            } => match eval_const_bool(
                condition,
                expressions,
                constants,
                global_expressions,
                Some(&emitted_bools),
            ) {
                Some(true) => {
                    terminated = prune_constant_branches_in_block(
                        &mut accept,
                        expressions,
                        constants,
                        global_expressions,
                        local_consts,
                        &emitted_bools,
                    );
                    if !accept.is_empty() {
                        block.push(Statement::Block(accept), span);
                    }
                }
                Some(false) => {
                    terminated = prune_constant_branches_in_block(
                        &mut reject,
                        expressions,
                        constants,
                        global_expressions,
                        local_consts,
                        &emitted_bools,
                    );
                    if !reject.is_empty() {
                        block.push(Statement::Block(reject), span);
                    }
                }
                None => {
                    let mut accept_consts = local_consts.clone();
                    let mut reject_consts = local_consts.clone();
                    let accept_term = prune_constant_branches_in_block(
                        &mut accept,
                        expressions,
                        constants,
                        global_expressions,
                        &mut accept_consts,
                        &emitted_bools,
                    );
                    let reject_term = prune_constant_branches_in_block(
                        &mut reject,
                        expressions,
                        constants,
                        global_expressions,
                        &mut reject_consts,
                        &emitted_bools,
                    );
                    if accept_term && !reject_term {
                        *local_consts = reject_consts;
                    } else if reject_term && !accept_term {
                        *local_consts = accept_consts;
                    } else if !accept_term && !reject_term {
                        local_consts.clear();
                        for (k, v) in accept_consts {
                            if reject_consts.get(&k) == Some(&v) {
                                local_consts.insert(k, v);
                            }
                        }
                    }
                    block.push(
                        Statement::If {
                            condition,
                            accept,
                            reject,
                        },
                        span,
                    );
                    if accept_term && reject_term {
                        terminated = true;
                    }
                }
            },
            Statement::Block(mut child) => {
                terminated = prune_constant_branches_in_block(
                    &mut child,
                    expressions,
                    constants,
                    global_expressions,
                    local_consts,
                    &emitted_bools,
                );
                block.push(Statement::Block(child), span);
            }
            Statement::Switch {
                selector,
                mut cases,
            } => {
                let mut written = crate::FastHashSet::default();
                let mut fallthrough_consts: Option<
                    crate::FastHashMap<Handle<crate::LocalVariable>, bool>,
                > = None;
                for case in &mut cases {
                    collect_written_locals(&case.body, expressions, &mut written);
                    let mut case_consts = match fallthrough_consts.take() {
                        Some(prev) => local_consts
                            .iter()
                            .filter(|&(&k, &v)| prev.get(&k) == Some(&v))
                            .map(|(&k, &v)| (k, v))
                            .collect(),
                        None => local_consts.clone(),
                    };
                    let case_terminated = prune_constant_branches_in_block(
                        &mut case.body,
                        expressions,
                        constants,
                        global_expressions,
                        &mut case_consts,
                        &emitted_bools,
                    );
                    if case.fall_through && !case_terminated {
                        fallthrough_consts = Some(case_consts);
                    }
                }
                for lv in written {
                    local_consts.remove(&lv);
                }
                block.push(Statement::Switch { selector, cases }, span);
            }
            Statement::Loop {
                mut body,
                mut continuing,
                break_if,
            } => {
                let mut written = crate::FastHashSet::default();
                collect_written_locals(&body, expressions, &mut written);
                collect_written_locals(&continuing, expressions, &mut written);
                for lv in written {
                    local_consts.remove(&lv);
                }
                let mut body_consts = local_consts.clone();
                prune_constant_branches_in_block(
                    &mut body,
                    expressions,
                    constants,
                    global_expressions,
                    &mut body_consts,
                    &emitted_bools,
                );
                let mut cont_consts = local_consts.clone();
                prune_constant_branches_in_block(
                    &mut continuing,
                    expressions,
                    constants,
                    global_expressions,
                    &mut cont_consts,
                    &emitted_bools,
                );
                block.push(
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            Statement::Call { ref arguments, .. } => {
                for &arg in arguments {
                    if let Some(lv) = root_local_variable(arg, expressions) {
                        local_consts.remove(&lv);
                    }
                }
                block.push(stmt, span);
            }
            Statement::Atomic { pointer, .. }
            | Statement::WorkGroupUniformLoad { pointer, .. } => {
                if let Some(lv) = root_local_variable(pointer, expressions) {
                    local_consts.remove(&lv);
                }
                block.push(stmt, span);
            }
            Statement::Return { .. }
            | Statement::Break
            | Statement::Continue
            | Statement::Kill => {
                block.push(stmt, span);
                terminated = true;
            }
            other => block.push(other, span),
        }
    }
    terminated
}

/// Adjust [`Emit`] statements in `block` to skip [`needs_pre_emit`] expressions we have introduced.
///
/// According to validation, [`Emit`] statements must not cover any expressions
/// for which [`Expression::needs_pre_emit`] returns true. All expressions built
/// by successful constant evaluation fall into that category, meaning that
/// `process_function` will usually rewrite [`Override`] expressions and those
/// that use their values into pre-emitted expressions, leaving any [`Emit`]
/// statements that cover them invalid.
///
/// This function rewrites all [`Emit`] statements into zero or more new
/// [`Emit`] statements covering only those expressions in the original range
/// that are not pre-emitted.
///
/// [`Emit`]: Statement::Emit
/// [`needs_pre_emit`]: Expression::needs_pre_emit
/// [`Override`]: Expression::Override
fn filter_emits_in_block(block: &mut Block, expressions: &Arena<Expression>) {
    let original = mem::replace(block, Block::with_capacity(block.len()));
    for (stmt, span) in original.span_into_iter() {
        match stmt {
            Statement::Emit(range) => {
                let mut current = None;
                for expr_h in range {
                    if expressions[expr_h].needs_pre_emit() {
                        if let Some((first, last)) = current {
                            block.push(Statement::Emit(Range::new_from_bounds(first, last)), span);
                        }

                        current = None;
                    } else if let Some((_, ref mut last)) = current {
                        *last = expr_h;
                    } else {
                        current = Some((expr_h, expr_h));
                    }
                }
                if let Some((first, last)) = current {
                    block.push(Statement::Emit(Range::new_from_bounds(first, last)), span);
                }
            }
            Statement::Block(mut child) => {
                filter_emits_in_block(&mut child, expressions);
                block.push(Statement::Block(child), span);
            }
            Statement::If {
                condition,
                mut accept,
                mut reject,
            } => {
                filter_emits_in_block(&mut accept, expressions);
                filter_emits_in_block(&mut reject, expressions);
                block.push(
                    Statement::If {
                        condition,
                        accept,
                        reject,
                    },
                    span,
                );
            }
            Statement::Switch {
                selector,
                mut cases,
            } => {
                for case in &mut cases {
                    filter_emits_in_block(&mut case.body, expressions);
                }
                block.push(Statement::Switch { selector, cases }, span);
            }
            Statement::Loop {
                mut body,
                mut continuing,
                break_if,
            } => {
                filter_emits_in_block(&mut body, expressions);
                filter_emits_in_block(&mut continuing, expressions);
                block.push(
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            stmt => block.push(stmt.clone(), span),
        }
    }
}

fn map_value_to_literal(value: f64, scalar: Scalar) -> Result<Literal, PipelineConstantError> {
    // note that in rust 0.0 == -0.0
    match scalar {
        Scalar::BOOL => {
            // https://webidl.spec.whatwg.org/#js-boolean
            let value = value != 0.0 && !value.is_nan();
            Ok(Literal::Bool(value))
        }
        Scalar::I16 => {
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = value.trunc();
            if value < f64::from(i16::MIN) || value > f64::from(i16::MAX) {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            let value = value as i16;
            Ok(Literal::I16(value))
        }
        Scalar::U16 => {
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = value.trunc();
            if value < f64::from(u16::MIN) || value > f64::from(u16::MAX) {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            let value = value as u16;
            Ok(Literal::U16(value))
        }
        Scalar::I32 => {
            // https://webidl.spec.whatwg.org/#js-long
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = value.trunc();
            if value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            let value = value as i32;
            Ok(Literal::I32(value))
        }
        Scalar::U32 => {
            // https://webidl.spec.whatwg.org/#js-unsigned-long
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = value.trunc();
            if value < f64::from(u32::MIN) || value > f64::from(u32::MAX) {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            let value = value as u32;
            Ok(Literal::U32(value))
        }
        Scalar::F16 => {
            // https://webidl.spec.whatwg.org/#js-float
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = half::f16::from_f64(value);
            if !value.is_finite() {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            Ok(Literal::F16(value))
        }
        Scalar::F32 => {
            // https://webidl.spec.whatwg.org/#js-float
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            let value = value as f32;
            if !value.is_finite() {
                return Err(PipelineConstantError::DstRangeTooSmall);
            }

            Ok(Literal::F32(value))
        }
        Scalar::F64 => {
            // https://webidl.spec.whatwg.org/#js-double
            if !value.is_finite() {
                return Err(PipelineConstantError::SrcNeedsToBeFinite);
            }

            Ok(Literal::F64(value))
        }
        Scalar::ABSTRACT_FLOAT | Scalar::ABSTRACT_INT => {
            unreachable!("abstract values should not be validated out of override processing")
        }
        _ => unreachable!("unrecognized scalar type for override"),
    }
}

#[test]
fn test_map_value_to_literal() {
    let bool_test_cases = [
        (0.0, false),
        (-0.0, false),
        (f64::NAN, false),
        (1.0, true),
        (f64::INFINITY, true),
        (f64::NEG_INFINITY, true),
    ];
    for (value, out) in bool_test_cases {
        let res = Ok(Literal::Bool(out));
        assert_eq!(map_value_to_literal(value, Scalar::BOOL), res);
    }

    for scalar in [Scalar::I32, Scalar::U32, Scalar::F32, Scalar::F64] {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let res = Err(PipelineConstantError::SrcNeedsToBeFinite);
            assert_eq!(map_value_to_literal(value, scalar), res);
        }
    }

    // i32
    assert_eq!(
        map_value_to_literal(f64::from(i32::MIN), Scalar::I32),
        Ok(Literal::I32(i32::MIN))
    );
    assert_eq!(
        map_value_to_literal(f64::from(i32::MAX), Scalar::I32),
        Ok(Literal::I32(i32::MAX))
    );
    assert_eq!(
        map_value_to_literal(f64::from(i32::MIN) - 1.0, Scalar::I32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );
    assert_eq!(
        map_value_to_literal(f64::from(i32::MAX) + 1.0, Scalar::I32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );

    // u32
    assert_eq!(
        map_value_to_literal(f64::from(u32::MIN), Scalar::U32),
        Ok(Literal::U32(u32::MIN))
    );
    assert_eq!(
        map_value_to_literal(f64::from(u32::MAX), Scalar::U32),
        Ok(Literal::U32(u32::MAX))
    );
    assert_eq!(
        map_value_to_literal(f64::from(u32::MIN) - 1.0, Scalar::U32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );
    assert_eq!(
        map_value_to_literal(f64::from(u32::MAX) + 1.0, Scalar::U32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );

    // f32
    assert_eq!(
        map_value_to_literal(f64::from(f32::MIN), Scalar::F32),
        Ok(Literal::F32(f32::MIN))
    );
    assert_eq!(
        map_value_to_literal(f64::from(f32::MAX), Scalar::F32),
        Ok(Literal::F32(f32::MAX))
    );
    assert_eq!(
        map_value_to_literal(-f64::from_bits(0x47efffffefffffff), Scalar::F32),
        Ok(Literal::F32(f32::MIN))
    );
    assert_eq!(
        map_value_to_literal(f64::from_bits(0x47efffffefffffff), Scalar::F32),
        Ok(Literal::F32(f32::MAX))
    );
    assert_eq!(
        map_value_to_literal(-f64::from_bits(0x47effffff0000000), Scalar::F32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );
    assert_eq!(
        map_value_to_literal(f64::from_bits(0x47effffff0000000), Scalar::F32),
        Err(PipelineConstantError::DstRangeTooSmall)
    );

    // f64
    assert_eq!(
        map_value_to_literal(f64::MIN, Scalar::F64),
        Ok(Literal::F64(f64::MIN))
    );
    assert_eq!(
        map_value_to_literal(f64::MAX, Scalar::F64),
        Ok(Literal::F64(f64::MAX))
    );
}

#[test]
#[cfg(all(feature = "wgsl-in", feature = "glsl-out"))]
fn process_overrides_prunes_dead_override_branches_and_unreachable_bindings() {
    let wgsl = r#"
        @group(0) @binding(0) var tex0: texture_2d<f32>;
        @group(0) @binding(1) var tex1: texture_2d<f32>;
        @group(0) @binding(2) var samp: sampler;
        override ARRAYS: u32 = 1u;
        override USE_EXTRA: bool = false;

        fn sample_tex(uv: vec2<f32>, idx: u32) -> vec4<f32> {
            if ARRAYS == 1u {
                return textureSample(tex0, samp, uv);
            }
            switch idx {
                case 0u: { return textureSample(tex0, samp, uv); }
                default: { return textureSample(tex1, samp, uv); }
            }
        }

        @fragment
        fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
            var c = sample_tex(uv, 0u);
            if USE_EXTRA {
                c += textureSample(tex1, samp, uv);
            }
            return c;
        }
    "#;
    let module = crate::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let constants = PipelineConstants::from([("ARRAYS".into(), 1.0), ("USE_EXTRA".into(), 0.0)]);
    let (resolved, resolved_info) = process_overrides(
        &module,
        &info,
        Some((crate::ShaderStage::Fragment, "fs_main")),
        &constants,
    )
    .unwrap();

    // `tex1` became unreachable after pruning `if ARRAYS == 1u` (followed by switch) and `if USE_EXTRA`.
    assert!(
        resolved
            .global_variables
            .iter()
            .all(|(_, gv)| gv.name.as_deref() != Some("tex1")),
        "dead binding tex1 should be compacted out"
    );

    let mut glsl = String::new();
    let options = crate::back::glsl::Options {
        version: crate::back::glsl::Version::Desktop(400),
        ..Default::default()
    };
    let pipeline_options = crate::back::glsl::PipelineOptions {
        shader_stage: crate::ShaderStage::Fragment,
        entry_point: "fs_main".into(),
        multiview: None,
    };
    let mut writer = crate::back::glsl::Writer::new(
        &mut glsl,
        &resolved,
        &resolved_info,
        &options,
        &pipeline_options,
        crate::proc::BoundsCheckPolicies::default(),
    )
    .unwrap();
    writer.write().unwrap();
    assert!(!glsl.contains("switch"), "dead switch should be pruned:\n{glsl}");
}

#[test]
#[cfg(all(feature = "wgsl-in", feature = "glsl-out"))]
fn process_overrides_prunes_short_circuit_override_branches() {
    let wgsl = r#"
@group(0) @binding(0) var tex0: texture_2d<f32>;
@group(0) @binding(1) var tex1: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> flag: vec4<f32>;
override ENABLE_EXTRA: bool = true;

fn heavy_helper(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tex1, samp, uv, 0.0);
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    if ENABLE_EXTRA && flag.x > 0.5 && flag.y > 0.5 {
        let h = heavy_helper(uv);
        return h;
    }
    return textureSampleLevel(tex0, samp, uv, 0.0);
}
"#;
    let module = crate::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let constants = PipelineConstants::from([("ENABLE_EXTRA".into(), 0.0)]);
    let (resolved, resolved_info) = process_overrides(
        &module,
        &info,
        Some((crate::ShaderStage::Fragment, "fs_main")),
        &constants,
    )
    .unwrap();

    assert!(
        resolved
            .global_variables
            .iter()
            .all(|(_, gv)| gv.name.as_deref() != Some("tex1")),
        "dead binding tex1 behind short-circuit && should be compacted out"
    );
    assert!(
        resolved
            .functions
            .iter()
            .all(|(_, f)| f.name.as_deref() != Some("heavy_helper")),
        "dead helper heavy_helper behind short-circuit && should be compacted out"
    );

    let mut glsl = String::new();
    let options = crate::back::glsl::Options {
        version: crate::back::glsl::Version::Desktop(400),
        ..Default::default()
    };
    let pipeline_options = crate::back::glsl::PipelineOptions {
        shader_stage: crate::ShaderStage::Fragment,
        entry_point: "fs_main".into(),
        multiview: None,
    };
    let mut writer = crate::back::glsl::Writer::new(
        &mut glsl,
        &resolved,
        &resolved_info,
        &options,
        &pipeline_options,
        crate::proc::BoundsCheckPolicies::default(),
    )
    .unwrap();
    writer.write().unwrap();
    assert!(
        !glsl.contains("heavy_helper"),
        "dead helper should not appear in GLSL:\n{glsl}"
    );
}

#[test]
fn process_overrides_emitted_bools_do_not_collide_with_global_expressions() {
    use crate::{
        Block, EntryPoint, Expression, Function, FunctionResult, Literal, LocalVariable, Module,
        Override, Scalar, ShaderStage, Span, Statement, Type, TypeInner,
    };

    let mut module = Module::default();
    let bool_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::BOOL),
        },
        Span::UNDEFINED,
    );
    let u32_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        Span::UNDEFINED,
    );
    // Keep global indices 0..=2 live so first compaction preserves `g_true` at global index 3.
    let g_u0 = module
        .global_expressions
        .append(Expression::Literal(Literal::U32(0)), Span::UNDEFINED);
    let g_u1 = module
        .global_expressions
        .append(Expression::Literal(Literal::U32(1)), Span::UNDEFINED);
    let g_false = module
        .global_expressions
        .append(Expression::Literal(Literal::Bool(false)), Span::UNDEFINED);
    let g_true = module
        .global_expressions
        .append(Expression::Literal(Literal::Bool(true)), Span::UNDEFINED);
    let ov_u0 = module.overrides.append(
        Override {
            name: Some("OV_U0".into()),
            id: None,
            ty: u32_ty,
            init: Some(g_u0),
        },
        Span::UNDEFINED,
    );
    let ov_u1 = module.overrides.append(
        Override {
            name: Some("OV_U1".into()),
            id: None,
            ty: u32_ty,
            init: Some(g_u1),
        },
        Span::UNDEFINED,
    );
    let ov_false = module.overrides.append(
        Override {
            name: Some("OV_FALSE".into()),
            id: None,
            ty: bool_ty,
            init: Some(g_false),
        },
        Span::UNDEFINED,
    );
    let ov_true = module.overrides.append(
        Override {
            name: Some("OV_TRUE".into()),
            id: None,
            ty: bool_ty,
            init: Some(g_true),
        },
        Span::UNDEFINED,
    );

    let mut func = Function {
        result: Some(FunctionResult {
            ty: u32_ty,
            binding: Some(crate::Binding::Location {
                location: 0,
                interpolation: None,
                sampling: None,
                blend_src: None,
                per_primitive: false,
            }),
        }),
        ..Default::default()
    };
    let lv = func.local_variables.append(
        LocalVariable {
            name: Some("tmp".into()),
            ty: bool_ty,
            init: None,
        },
        Span::UNDEFINED,
    );
    let e_lv = func
        .expressions
        .append(Expression::LocalVariable(lv), Span::UNDEFINED);
    let e_false = func
        .expressions
        .append(Expression::Literal(Literal::Bool(false)), Span::UNDEFINED);
    let _e_pad = func
        .expressions
        .append(Expression::Override(ov_u0), Span::UNDEFINED);
    // e_load is at local index 3, matching g_true's global index 3!
    let e_load = func
        .expressions
        .append(Expression::Load { pointer: e_lv }, Span::UNDEFINED);
    assert_eq!(e_load.index(), g_true.index());

    let e_ov_true = func
        .expressions
        .append(Expression::Override(ov_true), Span::UNDEFINED);
    let _e_ov_u1 = func
        .expressions
        .append(Expression::Override(ov_u1), Span::UNDEFINED);
    let _e_ov_false = func
        .expressions
        .append(Expression::Override(ov_false), Span::UNDEFINED);
    let e_true_ret = func
        .expressions
        .append(Expression::Literal(Literal::U32(1)), Span::UNDEFINED);
    let e_false_ret = func
        .expressions
        .append(Expression::Literal(Literal::U32(0)), Span::UNDEFINED);

    // Store false to `lv` and emit `e_load` so `emitted_bools[3] = false` from a real local load.
    func.body.push(
        Statement::Store {
            pointer: e_lv,
            value: e_false,
        },
        Span::UNDEFINED,
    );
    func.body.push(
        Statement::Emit(Range::new_from_bounds(e_load, e_load)),
        Span::UNDEFINED,
    );
    let mut accept = Block::new();
    accept.push(
        Statement::Return {
            value: Some(e_true_ret),
        },
        Span::UNDEFINED,
    );
    let mut reject = Block::new();
    reject.push(
        Statement::Return {
            value: Some(e_false_ret),
        },
        Span::UNDEFINED,
    );
    func.body.push(
        Statement::If {
            condition: e_ov_true,
            accept,
            reject,
        },
        Span::UNDEFINED,
    );

    module.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Fragment,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
        function: func,
    });

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let (resolved, _) = process_overrides(
        &module,
        &info,
        Some((ShaderStage::Fragment, "main")),
        &PipelineConstants::default(),
    )
    .unwrap();

    fn has_return_one(block: &Block, exprs: &Arena<Expression>) -> bool {
        block.iter().any(|s| match *s {
            Statement::Return { value: Some(h) } => {
                matches!(exprs[h], Expression::Literal(Literal::U32(1)))
            }
            Statement::Block(ref b) => has_return_one(b, exprs),
            _ => false,
        })
    }
    let ep_fn = &resolved.entry_points[0].function;
    assert!(
        has_return_one(&ep_fn.body, &ep_fn.expressions),
        "live branch must not be deleted by local emitted_bools collision; body={:#?}",
        ep_fn.body
    );
}

#[test]
fn process_overrides_switch_fallthrough_preserves_live_branch() {
    use crate::{
        AddressSpace, Block, EntryPoint, Expression, Function, GlobalVariable, Literal,
        LocalVariable, Module, ResourceBinding, Scalar, ShaderStage, Span, Statement, SwitchCase,
        SwitchValue, Type, TypeInner,
    };

    let mut module = Module::default();
    let bool_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::BOOL),
        },
        Span::UNDEFINED,
    );
    let u32_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        Span::UNDEFINED,
    );
    let out_var = module.global_variables.append(
        GlobalVariable {
            name: Some("out_buf".into()),
            space: AddressSpace::Storage {
                access: crate::StorageAccess::LOAD | crate::StorageAccess::STORE,
            },
            binding: Some(ResourceBinding {
                group: 0,
                binding: 0,
            }),
            ty: u32_ty,
            init: None,
            memory_decorations: crate::MemoryDecorations::empty(),
        },
        Span::UNDEFINED,
    );

    let mut func = Function::default();
    let flag = func.local_variables.append(
        LocalVariable {
            name: Some("flag".into()),
            ty: bool_ty,
            init: None,
        },
        Span::UNDEFINED,
    );
    let p_flag = func
        .expressions
        .append(Expression::LocalVariable(flag), Span::UNDEFINED);
    let e_false = func
        .expressions
        .append(Expression::Literal(Literal::Bool(false)), Span::UNDEFINED);
    let e_true = func
        .expressions
        .append(Expression::Literal(Literal::Bool(true)), Span::UNDEFINED);
    let e_load = func
        .expressions
        .append(Expression::Load { pointer: p_flag }, Span::UNDEFINED);
    let e_sel = func
        .expressions
        .append(Expression::Literal(Literal::I32(0)), Span::UNDEFINED);
    let g_val = module
        .global_expressions
        .append(Expression::Literal(Literal::U32(42)), Span::UNDEFINED);
    let ov_val = module.overrides.append(
        Override {
            name: Some("OUT_VAL".into()),
            id: None,
            ty: u32_ty,
            init: Some(g_val),
        },
        Span::UNDEFINED,
    );
    let p_out = func
        .expressions
        .append(Expression::GlobalVariable(out_var), Span::UNDEFINED);
    let e_val = func
        .expressions
        .append(Expression::Override(ov_val), Span::UNDEFINED);

    // flag = false; switch (0) { case 0: { flag = true; fallthrough } default: { if (flag) { out_buf = 42u; } } }
    func.body.push(
        Statement::Store {
            pointer: p_flag,
            value: e_false,
        },
        Span::UNDEFINED,
    );
    let mut case0 = Block::new();
    case0.push(
        Statement::Store {
            pointer: p_flag,
            value: e_true,
        },
        Span::UNDEFINED,
    );
    let mut case1 = Block::new();
    case1.push(
        Statement::Emit(Range::new_from_bounds(e_load, e_load)),
        Span::UNDEFINED,
    );
    let mut if_accept = Block::new();
    if_accept.push(
        Statement::Store {
            pointer: p_out,
            value: e_val,
        },
        Span::UNDEFINED,
    );
    case1.push(
        Statement::If {
            condition: e_load,
            accept: if_accept,
            reject: Block::new(),
        },
        Span::UNDEFINED,
    );
    func.body.push(
        Statement::Switch {
            selector: e_sel,
            cases: alloc::vec![
                SwitchCase {
                    value: SwitchValue::I32(0),
                    body: case0,
                    fall_through: true,
                },
                SwitchCase {
                    value: SwitchValue::Default,
                    body: case1,
                    fall_through: false,
                },
            ],
        },
        Span::UNDEFINED,
    );
    func.body
        .push(Statement::Return { value: None }, Span::UNDEFINED);

    module.entry_points.push(EntryPoint {
        name: "cs_main".into(),
        stage: ShaderStage::Compute,
        early_depth_test: None,
        workgroup_size: [1, 1, 1],
        workgroup_size_overrides: None,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
        function: func,
    });

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let (resolved, _) = process_overrides(
        &module,
        &info,
        Some((ShaderStage::Compute, "cs_main")),
        &PipelineConstants::from([("OUT_VAL".into(), 99.0)]),
    )
    .unwrap();

    // The storage write to `out_buf` in the fallthrough target must survive with the specialized value 99u!
    fn has_store_to_global(
        block: &Block,
        exprs: &Arena<Expression>,
        constants: &Arena<Constant>,
        global_exprs: &Arena<Expression>,
        val: u32,
    ) -> bool {
        block.iter().any(|s| match *s {
            Statement::Store { pointer, value } => {
                let is_val = match exprs[value] {
                    Expression::Literal(Literal::U32(v)) => v == val,
                    Expression::Constant(c) => matches!(
                        global_exprs[constants[c].init],
                        Expression::Literal(Literal::U32(v)) if v == val
                    ),
                    _ => false,
                };
                matches!(exprs[pointer], Expression::GlobalVariable(_)) && is_val
            }
            Statement::If {
                ref accept,
                ref reject,
                ..
            } => {
                has_store_to_global(accept, exprs, constants, global_exprs, val)
                    || has_store_to_global(reject, exprs, constants, global_exprs, val)
            }
            Statement::Switch { ref cases, .. } => cases
                .iter()
                .any(|c| has_store_to_global(&c.body, exprs, constants, global_exprs, val)),
            Statement::Block(ref b) => {
                has_store_to_global(b, exprs, constants, global_exprs, val)
            }
            _ => false,
        })
    }
    let ep_fn = &resolved.entry_points[0].function;
    assert!(
        has_store_to_global(
            &ep_fn.body,
            &ep_fn.expressions,
            &resolved.constants,
            &resolved.global_expressions,
            99
        ),
        "fallthrough storage write must not be pruned"
    );
}

#[test]
#[cfg(feature = "wgsl-in")]
fn process_overrides_clears_mesh_shader_override_handles_before_second_compaction() {
    let wgsl = r#"
enable wgpu_mesh_shader;

struct MeshOut {
    @builtin(position) pos: vec4<f32>,
}
struct PrimOut {
    @builtin(triangle_indices) idx: vec3<u32>,
}
struct Output {
    @builtin(vertices) verts: array<MeshOut, 3>,
    @builtin(primitives) prims: array<PrimOut, 1>,
    @builtin(vertex_count) vcount: u32,
    @builtin(primitive_count) pcount: u32,
}

var<workgroup> mesh_out: Output;
override MAX_V: u32 = 3u;
override MAX_P: u32 = 1u;

@mesh(mesh_out)
@workgroup_size(1)
fn ms_main() {
    mesh_out.vcount = MAX_V;
    mesh_out.pcount = MAX_P;
}
"#;
    let mut module = crate::front::wgsl::parse_str(wgsl).unwrap();
    let ov_v = module
        .overrides
        .iter()
        .find(|(_, o)| o.name.as_deref() == Some("MAX_V"))
        .unwrap()
        .0;
    let ov_p = module
        .overrides
        .iter()
        .find(|(_, o)| o.name.as_deref() == Some("MAX_P"))
        .unwrap()
        .0;
    let e_ov_v = module
        .global_expressions
        .append(Expression::Override(ov_v), Span::UNDEFINED);
    let e_ov_p = module
        .global_expressions
        .append(Expression::Override(ov_p), Span::UNDEFINED);
    let e_zero = module
        .global_expressions
        .append(Expression::Literal(Literal::U32(0)), Span::UNDEFINED);
    let g_v = module.global_expressions.append(
        Expression::Binary {
            op: crate::BinaryOperator::Add,
            left: e_ov_v,
            right: e_zero,
        },
        Span::UNDEFINED,
    );
    let g_p = module.global_expressions.append(
        Expression::Binary {
            op: crate::BinaryOperator::Add,
            left: e_ov_p,
            right: e_zero,
        },
        Span::UNDEFINED,
    );
    let mesh_info = module.entry_points[0].mesh_info.as_mut().unwrap();
    mesh_info.max_vertices_override = Some(g_v);
    mesh_info.max_primitives_override = Some(g_p);

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let constants = PipelineConstants::from([("MAX_V".into(), 3.0), ("MAX_P".into(), 1.0)]);
    let (resolved, _) = process_overrides(
        &module,
        &info,
        Some((crate::ShaderStage::Mesh, "ms_main")),
        &constants,
    )
    .unwrap();
    let resolved_mesh = resolved.entry_points[0].mesh_info.as_ref().unwrap();
    assert_eq!(resolved_mesh.max_vertices, 3);
    assert_eq!(resolved_mesh.max_primitives, 1);
    assert_eq!(resolved_mesh.max_vertices_override, None);
    assert_eq!(resolved_mesh.max_primitives_override, None);
}

#[test]
#[cfg(feature = "wgsl-in")]
fn process_overrides_specializes_both_orders_and_emits_all_backends() {
    let wgsl = r#"
@group(0) @binding(0) var tex_a: texture_2d<f32>;
@group(0) @binding(1) var tex_b: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var tex_side_and: texture_2d<f32>;
@group(0) @binding(4) var tex_side_or: texture_2d<f32>;
override USE_A: bool = true;
override USE_B: bool = false;

fn helper_a(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tex_a, samp, uv, 0.0);
}

fn helper_b(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tex_b, samp, uv, 0.0);
}

fn side_and(uv: vec2<f32>) -> bool {
    let s = textureSampleLevel(tex_side_and, samp, uv, 0.0);
    if s.x < 0.0 {
        discard;
    }
    return true;
}

fn side_or(uv: vec2<f32>) -> bool {
    let s = textureSampleLevel(tex_side_or, samp, uv, 0.0);
    if s.x < 0.0 {
        discard;
    }
    return true;
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    var col = vec4<f32>(0.0);
    if USE_A && side_and(uv) {
        col = col + helper_a(uv);
    }
    if USE_B || side_or(uv) {
        col = col + helper_b(uv);
    }
    return col;
}
"#;
    let module = crate::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();

    for (use_a, use_b) in [(1.0, 0.0), (0.0, 1.0)] {
        let constants = PipelineConstants::from([
            ("USE_A".into(), use_a),
            ("USE_B".into(), use_b),
        ]);
        let (resolved, resolved_info) = process_overrides(
            &module,
            &info,
            Some((crate::ShaderStage::Fragment, "fs_main")),
            &constants,
        )
        .unwrap();

        let has_fn = |name: &str| resolved.functions.iter().any(|(_, f)| f.name.as_deref() == Some(name));
        let has_gv = |name: &str| resolved.global_variables.iter().any(|(_, g)| g.name.as_deref() == Some(name));

        // `USE_A && side_and(uv)` keeps `helper_a`, `tex_a`, `side_and`, `tex_side_and` iff USE_A==true.
        assert_eq!(has_fn("helper_a"), use_a == 1.0);
        assert_eq!(has_gv("tex_a"), use_a == 1.0);
        assert_eq!(has_fn("side_and"), use_a == 1.0);
        assert_eq!(has_gv("tex_side_and"), use_a == 1.0);
        // `USE_B || side_or(uv)` always keeps `helper_b` & `tex_b`, and keeps `side_or` & `tex_side_or` iff USE_B==false.
        assert!(has_fn("helper_b"));
        assert!(has_gv("tex_b"));
        assert_eq!(has_fn("side_or"), use_b == 0.0);
        assert_eq!(has_gv("tex_side_or"), use_b == 0.0);

        #[cfg(feature = "glsl-out")]
        {
            let mut glsl = String::new();
            let options = crate::back::glsl::Options {
                version: crate::back::glsl::Version::Desktop(400),
                ..Default::default()
            };
            let pipeline_options = crate::back::glsl::PipelineOptions {
                shader_stage: crate::ShaderStage::Fragment,
                entry_point: "fs_main".into(),
                multiview: None,
            };
            crate::back::glsl::Writer::new(
                &mut glsl,
                &resolved,
                &resolved_info,
                &options,
                &pipeline_options,
                crate::proc::BoundsCheckPolicies::default(),
            )
            .unwrap()
            .write()
            .unwrap();
        }
        #[cfg(feature = "spv-out")]
        {
            let options = crate::back::spv::Options::default();
            let pipeline_options = crate::back::spv::PipelineOptions {
                shader_stage: crate::ShaderStage::Fragment,
                entry_point: "fs_main".into(),
            };
            let _spv = crate::back::spv::write_vec(
                &resolved,
                &resolved_info,
                &options,
                Some(&pipeline_options),
            )
            .unwrap();
        }
        #[cfg(feature = "hlsl-out")]
        {
            let mut hlsl = String::new();
            let options = crate::back::hlsl::Options::default();
            let pipeline_options = crate::back::hlsl::PipelineOptions::default();
            crate::back::hlsl::Writer::new(&mut hlsl, &options, &pipeline_options)
                .write(&resolved, &resolved_info, None)
                .unwrap();
        }
        #[cfg(feature = "msl-out")]
        {
            let options = crate::back::msl::Options::default();
            let pipeline_options = crate::back::msl::PipelineOptions::default();
            let (msl, _info) = crate::back::msl::write_string(
                &resolved,
                &resolved_info,
                &options,
                &pipeline_options,
            )
            .unwrap();
            assert!(msl.contains("fs_main"), "missing entry point in MSL:\n{msl}");
        }
    }
}

#[test]
#[cfg(feature = "wgsl-in")]
fn process_overrides_saved_bool_load_not_affected_by_later_store() {
    let wgsl = r#"
@group(0) @binding(0) var<storage, read_write> out_buf: u32;
override OUT_VALUE: u32 = 7u;

@compute @workgroup_size(1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    var flag = id.x == 0u;
    let snapshot = flag;
    flag = false;
    if !snapshot {
        out_buf = OUT_VALUE;
    }
}
"#;
    let module = crate::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let (resolved, _) = process_overrides(
        &module,
        &info,
        Some((crate::ShaderStage::Compute, "cs_main")),
        &PipelineConstants::default(),
    )
    .unwrap();
    let has_if = resolved.entry_points[0]
        .function
        .body
        .iter()
        .any(|s| matches!(s, Statement::If { .. }));
    assert!(
        has_if,
        "`if !snapshot` must not fold to true from later `flag = false`"
    );
}

#[test]
fn process_overrides_sibling_if_arms_reemitting_handle_stay_valid() {
    use crate::{
        Block, EntryPoint, Expression, Function, Literal, LocalVariable, Module, Override,
        Scalar, ShaderStage, Span, Statement, Type, TypeInner,
    };

    let mut module = Module::default();
    let bool_ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::BOOL),
        },
        Span::UNDEFINED,
    );
    let g_true = module
        .global_expressions
        .append(Expression::Literal(Literal::Bool(true)), Span::UNDEFINED);
    let ov_true = module.overrides.append(
        Override {
            name: Some("OV_TRUE".into()),
            id: None,
            ty: bool_ty,
            init: Some(g_true),
        },
        Span::UNDEFINED,
    );

    let mut func = Function::default();
    let lv = func.local_variables.append(
        LocalVariable {
            name: Some("flag".into()),
            ty: bool_ty,
            init: None,
        },
        Span::UNDEFINED,
    );
    let p_lv = func
        .expressions
        .append(Expression::LocalVariable(lv), Span::UNDEFINED);
    let e_load = func
        .expressions
        .append(Expression::Load { pointer: p_lv }, Span::UNDEFINED);
    let e_ov = func
        .expressions
        .append(Expression::Override(ov_true), Span::UNDEFINED);
    let e_true = func
        .expressions
        .append(Expression::Literal(Literal::Bool(true)), Span::UNDEFINED);

    func.body.push(
        Statement::Store {
            pointer: p_lv,
            value: e_true,
        },
        Span::UNDEFINED,
    );
    // First `If` folds to true, keeping `accept` wrapped in `Statement::Block` so `e_load`'s
    // `Emit` stays scoped and does not collide with the sibling `If` arm that also emits `e_load`.
    let mut accept1 = Block::new();
    accept1.push(
        Statement::Emit(Range::new_from_bounds(e_load, e_load)),
        Span::UNDEFINED,
    );
    func.body.push(
        Statement::If {
            condition: e_ov,
            accept: accept1,
            reject: Block::new(),
        },
        Span::UNDEFINED,
    );
    let mut accept2 = Block::new();
    accept2.push(
        Statement::Emit(Range::new_from_bounds(e_load, e_load)),
        Span::UNDEFINED,
    );
    func.body.push(
        Statement::If {
            condition: e_true,
            accept: accept2,
            reject: Block::new(),
        },
        Span::UNDEFINED,
    );
    func.body
        .push(Statement::Return { value: None }, Span::UNDEFINED);

    module.entry_points.push(EntryPoint {
        name: "cs_main".into(),
        stage: ShaderStage::Compute,
        early_depth_test: None,
        workgroup_size: [1, 1, 1],
        workgroup_size_overrides: None,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
        function: func,
    });

    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let (_resolved, _) = process_overrides(
        &module,
        &info,
        Some((ShaderStage::Compute, "cs_main")),
        &PipelineConstants::default(),
    )
    .expect("sibling Emit scopes must remain valid after folding constant If");
}
