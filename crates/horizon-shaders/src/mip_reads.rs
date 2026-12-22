//! Static analysis of which sampled-texture bindings in a naga module can observe mip levels
//! beyond level 0 (or query `NumLevels`).
//!
//! Used by `PackPost` to avoid allocating and regenerating mipmap chains that a shader pack
//! declares (`colortex<n>MipmapEnabled = true`) when no reachable pass reads past mip level 0
//! before the buffer is overwritten or the frame ends.

use std::collections::{BTreeSet, HashSet};

use naga::{
    AddressSpace, Block, Expression, Function, GlobalVariable, Handle, ImageQuery, Literal, Module,
    RayQueryFunction, SampleLevel, ScalarKind, Statement, TypeInner, UnaryOperator,
};

/// Upper bound on `(function, image-argument-bindings)` specializations walked per module before
/// falling back conservatively to marking every sampled-texture global as mip-read.
const MAX_SPECIALIZATIONS: usize = 4096;

/// Module-wide work budget across statements, expressions, arguments, and specialization entries
/// before falling back conservatively to marking every sampled-texture global as mip-read.
const MAX_STEPS: usize = 500_000;

/// Upper bound on constant-expression evaluation recursion depth.
const MAX_CONST_DEPTH: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ImageOrigin {
    Global(Handle<GlobalVariable>),
    Unknown,
}

#[derive(Clone, Copy)]
enum FuncTarget {
    Entry(usize),
    Helper(Handle<Function>),
}

/// Returns the `(group, binding)` pairs of texture globals in `module` that any reachable
/// operation may read beyond mip level 0 or observe via `ImageQuery::NumLevels`.
///
/// Operations that only touch level 0 (`SampleLevel::Zero`, `SampleLevel::Exact(<= 0.0)`,
/// `gather: Some(_)`, `ImageLoad` with `level: None | Some(0)`, `ImageQuery::Size` with
/// `level: None | Some(0)`, `NumLayers`, `NumSamples`) do not mark the binding.
/// Any unresolved image expression or analysis-budget overflow conservatively marks
/// every sampled-texture global (including image binding arrays) in `module`.
pub fn module_mip_read_bindings(module: &Module) -> BTreeSet<(u32, u32)> {
    module_mip_read_bindings_with_budget(module, MAX_SPECIALIZATIONS, MAX_STEPS)
}

fn module_mip_read_bindings_with_budget(
    module: &Module,
    max_specializations: usize,
    max_steps: usize,
) -> BTreeSet<(u32, u32)> {
    let mut analyzer = Analyzer {
        module,
        mip_reads: BTreeSet::new(),
        visited: HashSet::new(),
        func_queue: (0..module.entry_points.len())
            .rev()
            .map(|i| (FuncTarget::Entry(i), Vec::new()))
            .collect(),
        steps: 0,
        max_specializations,
        max_steps,
        conservative_all: false,
    };

    analyzer.run();

    if analyzer.conservative_all {
        all_texture_bindings(module)
    } else {
        analyzer.mip_reads
    }
}

fn is_image_or_image_array_type(module: &Module, ty: Handle<naga::Type>) -> bool {
    match module.types[ty].inner {
        TypeInner::Image { .. } => true,
        TypeInner::BindingArray { base, .. } => {
            matches!(module.types[base].inner, TypeInner::Image { .. })
        }
        _ => false,
    }
}

fn all_texture_bindings(module: &Module) -> BTreeSet<(u32, u32)> {
    let mut out = BTreeSet::new();
    for (_, gv) in module.global_variables.iter() {
        if gv.space == AddressSpace::Handle
            && is_image_or_image_array_type(module, gv.ty)
            && let Some(binding) = &gv.binding
        {
            out.insert((binding.group, binding.binding));
        }
    }
    out
}

struct Analyzer<'a> {
    module: &'a Module,
    mip_reads: BTreeSet<(u32, u32)>,
    visited: HashSet<(Handle<Function>, Vec<(u32, ImageOrigin)>)>,
    func_queue: Vec<(FuncTarget, Vec<(u32, ImageOrigin)>)>,
    steps: usize,
    max_specializations: usize,
    max_steps: usize,
    conservative_all: bool,
}

impl<'a> Analyzer<'a> {
    fn charge(&mut self, cost: usize) -> bool {
        self.steps = self.steps.saturating_add(cost);
        if self.steps > self.max_steps {
            self.conservative_all = true;
            return false;
        }
        true
    }

    fn run(&mut self) {
        while let Some((target, arg_origins)) = self.func_queue.pop() {
            if self.conservative_all {
                break;
            }
            let func = match target {
                FuncTarget::Entry(i) => &self.module.entry_points[i].function,
                FuncTarget::Helper(fh) => &self.module.functions[fh],
            };
            self.walk_function(func, &arg_origins);
        }
    }

    fn walk_function(&mut self, func: &'a Function, arg_origins: &[(u32, ImageOrigin)]) {
        // Charge for per-specialization allocations (`seen_exprs` and `arg_lookup`) before
        // allocating so repeated specializations of a large function stay strictly within budget.
        let entry_cost = 1usize
            .saturating_add(func.expressions.len())
            .saturating_add(func.arguments.len());
        if !self.charge(entry_cost) {
            return;
        }

        let mut arg_lookup = vec![None; func.arguments.len()];
        for &(idx, origin) in arg_origins {
            if let Some(slot) = arg_lookup.get_mut(idx as usize) {
                *slot = Some(origin);
            }
        }

        let mut seen_exprs = vec![false; func.expressions.len()];
        let mut block_stack: Vec<&'a Block> = vec![&func.body];
        let mut expr_stack: Vec<Handle<Expression>> = Vec::new();

        while let Some(block) = block_stack.pop() {
            for stmt in block {
                if self.conservative_all || !self.charge(1) {
                    return;
                }
                match stmt {
                    Statement::Emit(range) => {
                        for expr in range.clone() {
                            if !self.charge(1) {
                                return;
                            }
                            self.push_expr(expr, &mut seen_exprs, &mut expr_stack);
                        }
                    }
                    Statement::Block(inner) => block_stack.push(inner),
                    Statement::If {
                        condition,
                        accept,
                        reject,
                    } => {
                        self.push_expr(*condition, &mut seen_exprs, &mut expr_stack);
                        block_stack.push(reject);
                        block_stack.push(accept);
                    }
                    Statement::Switch { selector, cases } => {
                        if !self.charge(cases.len()) {
                            return;
                        }
                        self.push_expr(*selector, &mut seen_exprs, &mut expr_stack);
                        for case in cases.iter().rev() {
                            block_stack.push(&case.body);
                        }
                    }
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    } => {
                        if let Some(cond) = break_if {
                            self.push_expr(*cond, &mut seen_exprs, &mut expr_stack);
                        }
                        block_stack.push(continuing);
                        block_stack.push(body);
                    }
                    Statement::Store { pointer, value } => {
                        self.push_expr(*pointer, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*value, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::ImageStore {
                        image,
                        coordinate,
                        array_index,
                        value,
                    } => {
                        self.push_expr(*image, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*coordinate, &mut seen_exprs, &mut expr_stack);
                        if let Some(ai) = array_index {
                            self.push_expr(*ai, &mut seen_exprs, &mut expr_stack);
                        }
                        self.push_expr(*value, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::ImageAtomic {
                        image,
                        coordinate,
                        array_index,
                        value,
                        ..
                    } => {
                        self.push_expr(*image, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*coordinate, &mut seen_exprs, &mut expr_stack);
                        if let Some(ai) = array_index {
                            self.push_expr(*ai, &mut seen_exprs, &mut expr_stack);
                        }
                        self.push_expr(*value, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::Atomic {
                        pointer,
                        value,
                        result,
                        ..
                    } => {
                        self.push_expr(*pointer, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*value, &mut seen_exprs, &mut expr_stack);
                        if let Some(r) = result {
                            self.push_expr(*r, &mut seen_exprs, &mut expr_stack);
                        }
                    }
                    Statement::WorkGroupUniformLoad { pointer, result } => {
                        self.push_expr(*pointer, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*result, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::Call {
                        function,
                        arguments,
                        result,
                    } => {
                        // Charge argument mapping and key hashing before allocating or probing
                        // `visited`, including duplicate specializations.
                        if !self.charge(1usize.saturating_add(arguments.len())) {
                            return;
                        }
                        for &arg in arguments {
                            self.push_expr(arg, &mut seen_exprs, &mut expr_stack);
                        }
                        if let Some(r) = result {
                            self.push_expr(*r, &mut seen_exprs, &mut expr_stack);
                        }
                        let callee = &self.module.functions[*function];
                        let mapped: Vec<(u32, ImageOrigin)> = arguments
                            .iter()
                            .enumerate()
                            .filter_map(|(i, &arg)| {
                                let is_img = callee
                                    .arguments
                                    .get(i)
                                    .is_some_and(|a| is_image_type(self.module, a.ty));
                                is_img.then(|| {
                                    (
                                        i as u32,
                                        resolve_image_origin(self.module, func, arg, &arg_lookup),
                                    )
                                })
                            })
                            .collect();
                        let key = (*function, mapped);
                        if !self.visited.contains(&key) {
                            if self.visited.len() >= self.max_specializations {
                                self.conservative_all = true;
                                return;
                            }
                            self.func_queue
                                .push((FuncTarget::Helper(*function), key.1.clone()));
                            self.visited.insert(key);
                        }
                    }
                    Statement::Return { value } => {
                        if let Some(v) = value {
                            self.push_expr(*v, &mut seen_exprs, &mut expr_stack);
                        }
                    }
                    Statement::SubgroupBallot { predicate, result } => {
                        if let Some(p) = predicate {
                            self.push_expr(*p, &mut seen_exprs, &mut expr_stack);
                        }
                        self.push_expr(*result, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::SubgroupCollectiveOperation {
                        argument, result, ..
                    }
                    | Statement::SubgroupGather {
                        argument, result, ..
                    }
                    | Statement::SubgroupBallotFindBit {
                        argument, result, ..
                    } => {
                        self.push_expr(*argument, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(*result, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::DebugPrintf { arguments, .. } => {
                        if !self.charge(arguments.len()) {
                            return;
                        }
                        for &arg in arguments {
                            self.push_expr(arg, &mut seen_exprs, &mut expr_stack);
                        }
                    }
                    Statement::RayQuery { query, fun } => {
                        self.push_expr(*query, &mut seen_exprs, &mut expr_stack);
                        match fun {
                            RayQueryFunction::Initialize {
                                acceleration_structure,
                                descriptor,
                            } => {
                                self.push_expr(
                                    *acceleration_structure,
                                    &mut seen_exprs,
                                    &mut expr_stack,
                                );
                                self.push_expr(*descriptor, &mut seen_exprs, &mut expr_stack);
                            }
                            RayQueryFunction::Proceed { result } => {
                                self.push_expr(*result, &mut seen_exprs, &mut expr_stack);
                            }
                            RayQueryFunction::GenerateIntersection { hit_t } => {
                                self.push_expr(*hit_t, &mut seen_exprs, &mut expr_stack);
                            }
                            RayQueryFunction::ConfirmIntersection
                            | RayQueryFunction::Terminate
                            | RayQueryFunction::Begin => {}
                        }
                    }
                    Statement::CooperativeStore { target, data } => {
                        self.push_expr(*target, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(data.pointer, &mut seen_exprs, &mut expr_stack);
                        self.push_expr(data.stride, &mut seen_exprs, &mut expr_stack);
                    }
                    Statement::Break
                    | Statement::Continue
                    | Statement::Kill
                    | Statement::ControlBarrier(_)
                    | Statement::MemoryBarrier(_)
                    | Statement::RayPipelineFunction(_)
                    | Statement::HitObject { .. } => {}
                }
                self.drain_exprs(func, &arg_lookup, &mut seen_exprs, &mut expr_stack);
                if self.conservative_all {
                    return;
                }
            }
        }
    }

    fn push_expr(
        &self,
        expr: Handle<Expression>,
        seen: &mut [bool],
        stack: &mut Vec<Handle<Expression>>,
    ) {
        let idx = expr.index();
        if idx < seen.len() && !seen[idx] {
            seen[idx] = true;
            stack.push(expr);
        }
    }

    fn drain_exprs(
        &mut self,
        func: &'a Function,
        arg_lookup: &[Option<ImageOrigin>],
        seen: &mut [bool],
        stack: &mut Vec<Handle<Expression>>,
    ) {
        while let Some(expr) = stack.pop() {
            if self.conservative_all || !self.charge(1) {
                return;
            }
            match &func.expressions[expr] {
                Expression::ImageSample {
                    image,
                    gather,
                    level,
                    coordinate,
                    array_index,
                    offset,
                    depth_ref,
                    ..
                } => {
                    self.push_expr(*coordinate, seen, stack);
                    if let Some(ai) = array_index {
                        self.push_expr(*ai, seen, stack);
                    }
                    if let Some(off) = offset {
                        self.push_expr(*off, seen, stack);
                    }
                    if let Some(dr) = depth_ref {
                        self.push_expr(*dr, seen, stack);
                    }
                    let needs_mips = if gather.is_some() {
                        false
                    } else {
                        match *level {
                            SampleLevel::Zero => false,
                            SampleLevel::Exact(lod) => {
                                self.push_expr(lod, seen, stack);
                                !is_const_non_positive_float(self.module, func, lod)
                            }
                            SampleLevel::Bias(b) => {
                                self.push_expr(b, seen, stack);
                                true
                            }
                            SampleLevel::Gradient { x, y } => {
                                self.push_expr(x, seen, stack);
                                self.push_expr(y, seen, stack);
                                true
                            }
                            SampleLevel::Auto => true,
                        }
                    };
                    if needs_mips {
                        self.mark_image(func, *image, arg_lookup);
                    }
                }
                Expression::ImageLoad {
                    image,
                    coordinate,
                    array_index,
                    sample,
                    level,
                } => {
                    self.push_expr(*coordinate, seen, stack);
                    if let Some(ai) = array_index {
                        self.push_expr(*ai, seen, stack);
                    }
                    if let Some(s) = sample {
                        self.push_expr(*s, seen, stack);
                    }
                    let needs_mips = match *level {
                        None => false,
                        Some(lod) => {
                            self.push_expr(lod, seen, stack);
                            !is_const_zero_int(self.module, &func.expressions, lod, 0)
                        }
                    };
                    if needs_mips {
                        self.mark_image(func, *image, arg_lookup);
                    }
                }
                Expression::ImageQuery { image, query } => {
                    let needs_mips = match *query {
                        ImageQuery::NumLevels => true,
                        ImageQuery::NumLayers | ImageQuery::NumSamples => false,
                        ImageQuery::Size { level: None } => false,
                        ImageQuery::Size { level: Some(lod) } => {
                            self.push_expr(lod, seen, stack);
                            !is_const_zero_int(self.module, &func.expressions, lod, 0)
                        }
                    };
                    if needs_mips {
                        self.mark_image(func, *image, arg_lookup);
                    }
                }
                Expression::Compose { components, .. } => {
                    if !self.charge(components.len()) {
                        return;
                    }
                    for &c in components {
                        self.push_expr(c, seen, stack);
                    }
                }
                Expression::Access { base, index } => {
                    self.push_expr(*base, seen, stack);
                    self.push_expr(*index, seen, stack);
                }
                Expression::AccessIndex { base, .. }
                | Expression::Splat { value: base, .. }
                | Expression::Swizzle { vector: base, .. }
                | Expression::Load { pointer: base }
                | Expression::Unary { expr: base, .. }
                | Expression::As { expr: base, .. }
                | Expression::Bitcast { expr: base, .. }
                | Expression::Derivative { expr: base, .. }
                | Expression::Relational { argument: base, .. }
                | Expression::ArrayLength(base)
                | Expression::RayQueryVertexPositions { query: base, .. }
                | Expression::RayQueryGetIntersection { query: base, .. }
                | Expression::HitObjectQuery {
                    hit_object: base, ..
                } => {
                    self.push_expr(*base, seen, stack);
                }
                Expression::Binary { left, right, .. } => {
                    self.push_expr(*left, seen, stack);
                    self.push_expr(*right, seen, stack);
                }
                Expression::Select {
                    condition,
                    accept,
                    reject,
                } => {
                    self.push_expr(*condition, seen, stack);
                    self.push_expr(*accept, seen, stack);
                    self.push_expr(*reject, seen, stack);
                }
                Expression::Math {
                    arg,
                    arg1,
                    arg2,
                    arg3,
                    ..
                } => {
                    self.push_expr(*arg, seen, stack);
                    if let Some(a) = arg1 {
                        self.push_expr(*a, seen, stack);
                    }
                    if let Some(a) = arg2 {
                        self.push_expr(*a, seen, stack);
                    }
                    if let Some(a) = arg3 {
                        self.push_expr(*a, seen, stack);
                    }
                }
                Expression::CooperativeLoad { data, .. } => {
                    self.push_expr(data.pointer, seen, stack);
                    self.push_expr(data.stride, seen, stack);
                }
                Expression::CooperativeMultiplyAdd { a, b, c } => {
                    self.push_expr(*a, seen, stack);
                    self.push_expr(*b, seen, stack);
                    self.push_expr(*c, seen, stack);
                }
                Expression::Literal(_)
                | Expression::Constant(_)
                | Expression::Override(_)
                | Expression::ZeroValue(_)
                | Expression::FunctionArgument(_)
                | Expression::GlobalVariable(_)
                | Expression::LocalVariable(_)
                | Expression::CallResult(_)
                | Expression::AtomicResult { .. }
                | Expression::WorkGroupUniformLoadResult { .. }
                | Expression::RayQueryProceedResult
                | Expression::SubgroupBallotResult
                | Expression::SubgroupOperationResult { .. } => {}
            }
        }
    }

    fn mark_image(
        &mut self,
        func: &Function,
        image: Handle<Expression>,
        arg_lookup: &[Option<ImageOrigin>],
    ) {
        match resolve_image_origin(self.module, func, image, arg_lookup) {
            ImageOrigin::Global(gv) => {
                if let Some(binding) = &self.module.global_variables[gv].binding {
                    self.mip_reads.insert((binding.group, binding.binding));
                }
            }
            ImageOrigin::Unknown => {
                self.conservative_all = true;
            }
        }
    }
}

fn is_image_type(module: &Module, ty: Handle<naga::Type>) -> bool {
    match module.types[ty].inner {
        TypeInner::Image { .. } => true,
        TypeInner::Pointer { base, .. } => {
            matches!(module.types[base].inner, TypeInner::Image { .. })
        }
        _ => false,
    }
}

fn resolve_image_origin(
    module: &Module,
    func: &Function,
    expr: Handle<Expression>,
    arg_lookup: &[Option<ImageOrigin>],
) -> ImageOrigin {
    let mut cur = expr;
    for _ in 0..8 {
        match func.expressions[cur] {
            Expression::GlobalVariable(gv) => {
                if matches!(
                    module.types[module.global_variables[gv].ty].inner,
                    TypeInner::Image { .. }
                ) {
                    return ImageOrigin::Global(gv);
                }
                return ImageOrigin::Unknown;
            }
            Expression::Load { pointer } => cur = pointer,
            Expression::FunctionArgument(idx) => {
                return arg_lookup
                    .get(idx as usize)
                    .copied()
                    .flatten()
                    .unwrap_or(ImageOrigin::Unknown);
            }
            _ => return ImageOrigin::Unknown,
        }
    }
    ImageOrigin::Unknown
}

fn is_const_non_positive_float(module: &Module, func: &Function, expr: Handle<Expression>) -> bool {
    eval_float(module, &func.expressions, expr, 0).is_some_and(|v| v.is_finite() && v <= 0.0)
}

/// Returns `true` only when `expr` is provably the constant integer `0` (preserving exactness
/// across signed/unsigned conversions and negation of `0`).
fn is_const_zero_int(
    module: &Module,
    arena: &naga::Arena<Expression>,
    expr: Handle<Expression>,
    depth: u32,
) -> bool {
    if depth >= MAX_CONST_DEPTH {
        return false;
    }
    match arena[expr] {
        Expression::Literal(
            Literal::I32(0)
            | Literal::U32(0)
            | Literal::I64(0)
            | Literal::U64(0)
            | Literal::AbstractInt(0),
        )
        | Expression::ZeroValue(_) => true,
        Expression::Constant(c) => is_const_zero_int(
            module,
            &module.global_expressions,
            module.constants[c].init,
            depth + 1,
        ),
        Expression::Unary {
            op: UnaryOperator::Negate,
            expr,
        } => is_const_zero_int(module, arena, expr, depth + 1),
        Expression::As { expr, target }
            if matches!(target.kind, ScalarKind::Sint | ScalarKind::Uint) =>
        {
            is_const_zero_int(module, arena, expr, depth + 1)
        }
        _ => false,
    }
}

fn eval_float(
    module: &Module,
    arena: &naga::Arena<Expression>,
    expr: Handle<Expression>,
    depth: u32,
) -> Option<f64> {
    if depth >= MAX_CONST_DEPTH {
        return None;
    }
    match arena[expr] {
        Expression::Literal(Literal::F32(v)) => v.is_finite().then_some(f64::from(v)),
        Expression::Literal(Literal::F64(v)) => v.is_finite().then_some(v),
        Expression::Literal(Literal::F16(v)) => {
            let f = f32::from(v);
            f.is_finite().then_some(f64::from(f))
        }
        Expression::Literal(Literal::AbstractFloat(v)) => v.is_finite().then_some(v),
        Expression::ZeroValue(_) => Some(0.0),
        Expression::Constant(c) => eval_float(
            module,
            &module.global_expressions,
            module.constants[c].init,
            depth + 1,
        ),
        Expression::Unary {
            op: UnaryOperator::Negate,
            expr,
        } => eval_float(module, arena, expr, depth + 1).map(|v| -v),
        Expression::As { expr, target } if target.kind == ScalarKind::Float => {
            if let Some(v) = eval_float(module, arena, expr, depth + 1) {
                match target.width {
                    4 => {
                        let f = v as f32;
                        f.is_finite().then_some(f64::from(f))
                    }
                    8 => v.is_finite().then_some(v),
                    _ => (v == 0.0).then_some(0.0),
                }
            } else if is_const_zero_int(module, arena, expr, depth + 1) {
                Some(0.0)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;
    use naga::{
        ArraySize, EntryPoint, FunctionArgument, ImageClass, ImageDimension, ResourceBinding,
        ShaderStage, Span, Type,
    };

    fn base_image_types(module: &mut Module) -> (Handle<Type>, Handle<Type>) {
        let img_ty = module.types.insert(
            Type {
                name: None,
                inner: TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class: ImageClass::Sampled {
                        kind: ScalarKind::Float,
                        multi: false,
                    },
                },
            },
            Span::UNDEFINED,
        );
        let samp_ty = module.types.insert(
            Type {
                name: None,
                inner: TypeInner::Sampler { comparison: false },
            },
            Span::UNDEFINED,
        );
        (img_ty, samp_ty)
    }

    fn add_global(
        module: &mut Module,
        name: &str,
        binding: u32,
        ty: Handle<Type>,
    ) -> Handle<GlobalVariable> {
        module.global_variables.append(
            GlobalVariable {
                name: Some(name.into()),
                space: AddressSpace::Handle,
                binding: Some(ResourceBinding { group: 0, binding }),
                ty,
                init: None,
                memory_decorations: naga::MemoryDecorations::empty(),
            },
            Span::UNDEFINED,
        )
    }

    fn push_entry(module: &mut Module, func: Function) {
        module.entry_points.push(EntryPoint {
            name: "main".into(),
            stage: ShaderStage::Fragment,
            function: func,
            early_depth_test: None,
            workgroup_size: [0; 3],
            workgroup_size_overrides: None,
            mesh_info: None,
            task_payload: None,
            incoming_ray_payload: None,
        });
    }

    #[test]
    fn budget_overflow_falls_back_to_all_texture_bindings() {
        let mut module = Module::default();
        let (img_ty, samp_ty) = base_image_types(&mut module);
        let gv0 = add_global(&mut module, "t0", 2, img_ty);
        let _gv1 = add_global(&mut module, "t1", 4, img_ty);
        let samp = add_global(&mut module, "s0", 3, samp_ty);
        let mut func = Function::default();
        let coord = func
            .expressions
            .append(Expression::Literal(Literal::F32(0.5)), Span::UNDEFINED);
        let img = func
            .expressions
            .append(Expression::GlobalVariable(gv0), Span::UNDEFINED);
        let s = func
            .expressions
            .append(Expression::GlobalVariable(samp), Span::UNDEFINED);
        let sample = func.expressions.append(
            Expression::ImageSample {
                image: img,
                sampler: s,
                gather: None,
                coordinate: coord,
                array_index: None,
                offset: None,
                level: SampleLevel::Zero,
                depth_ref: None,
                clamp_to_edge: false,
            },
            Span::UNDEFINED,
        );
        func.body.push(
            Statement::Emit(naga::Range::new_from_bounds(sample, sample)),
            Span::UNDEFINED,
        );
        push_entry(&mut module, func);

        // Normal budget sees only SampleLevel::Zero -> empty set.
        assert!(module_mip_read_bindings(&module).is_empty());
        // Exhausted step budget falls back conservatively to both texture globals.
        assert_eq!(
            module_mip_read_bindings_with_budget(&module, MAX_SPECIALIZATIONS, 1),
            BTreeSet::from([(0, 2), (0, 4)])
        );
    }

    #[test]
    fn binding_array_image_access_falls_back_and_retains_array_binding() {
        let mut module = Module::default();
        let (img_ty, samp_ty) = base_image_types(&mut module);
        let arr_ty = module.types.insert(
            Type {
                name: None,
                inner: TypeInner::BindingArray {
                    base: img_ty,
                    size: ArraySize::Constant(NonZeroU32::new(2).unwrap()),
                },
            },
            Span::UNDEFINED,
        );
        let _scalar = add_global(&mut module, "t0", 2, img_ty);
        let arr_gv = add_global(&mut module, "arr", 6, arr_ty);
        let samp = add_global(&mut module, "s0", 3, samp_ty);

        let mut func = Function::default();
        let idx = func
            .expressions
            .append(Expression::Literal(Literal::U32(0)), Span::UNDEFINED);
        let base = func
            .expressions
            .append(Expression::GlobalVariable(arr_gv), Span::UNDEFINED);
        let indexed = func
            .expressions
            .append(Expression::Access { base, index: idx }, Span::UNDEFINED);
        let s = func
            .expressions
            .append(Expression::GlobalVariable(samp), Span::UNDEFINED);
        let sample = func.expressions.append(
            Expression::ImageSample {
                image: indexed,
                sampler: s,
                gather: None,
                coordinate: idx,
                array_index: None,
                offset: None,
                level: SampleLevel::Auto,
                depth_ref: None,
                clamp_to_edge: false,
            },
            Span::UNDEFINED,
        );
        func.body.push(
            Statement::Emit(naga::Range::new_from_bounds(sample, sample)),
            Span::UNDEFINED,
        );
        push_entry(&mut module, func);

        assert_eq!(
            module_mip_read_bindings(&module),
            BTreeSet::from([(0, 2), (0, 6)])
        );
    }

    #[test]
    fn deep_call_and_block_nesting_does_not_overflow_stack() {
        // 2,000 chained helpers each wrapped in 50 nested blocks = 100,000 nested blocks.
        let mut module = Module::default();
        let (img_ty, samp_ty) = base_image_types(&mut module);
        let gv = add_global(&mut module, "t0", 2, img_ty);
        let _unused = add_global(&mut module, "t1", 4, img_ty);
        let samp = add_global(&mut module, "s0", 3, samp_ty);

        let wrap_blocks = |mut body: Block, depth: usize| -> Block {
            for _ in 0..depth {
                let mut outer = Block::new();
                outer.push(Statement::Block(body), Span::UNDEFINED);
                body = outer;
            }
            body
        };

        // Leaf helper samples `t0` with `SampleLevel::Auto`.
        let mut leaf = Function::default();
        let coord = leaf
            .expressions
            .append(Expression::Literal(Literal::F32(0.5)), Span::UNDEFINED);
        let img = leaf
            .expressions
            .append(Expression::GlobalVariable(gv), Span::UNDEFINED);
        let s = leaf
            .expressions
            .append(Expression::GlobalVariable(samp), Span::UNDEFINED);
        let sample = leaf.expressions.append(
            Expression::ImageSample {
                image: img,
                sampler: s,
                gather: None,
                coordinate: coord,
                array_index: None,
                offset: None,
                level: SampleLevel::Auto,
                depth_ref: None,
                clamp_to_edge: false,
            },
            Span::UNDEFINED,
        );
        let mut leaf_body = Block::new();
        leaf_body.push(
            Statement::Emit(naga::Range::new_from_bounds(sample, sample)),
            Span::UNDEFINED,
        );
        leaf.body = wrap_blocks(leaf_body, 50);
        let mut prev = module.functions.append(leaf, Span::UNDEFINED);

        for _ in 0..1999 {
            let mut f = Function::default();
            let mut b = Block::new();
            b.push(
                Statement::Call {
                    function: prev,
                    arguments: Vec::new(),
                    result: None,
                },
                Span::UNDEFINED,
            );
            f.body = wrap_blocks(b, 50);
            prev = module.functions.append(f, Span::UNDEFINED);
        }

        let mut main = Function::default();
        main.body.push(
            Statement::Call {
                function: prev,
                arguments: Vec::new(),
                result: None,
            },
            Span::UNDEFINED,
        );
        push_entry(&mut module, main);

        // Run on a deliberately small 512 KiB stack to prove zero recursive stack growth.
        let handle = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || module_mip_read_bindings(&module))
            .unwrap();
        assert_eq!(handle.join().unwrap(), BTreeSet::from([(0, 2)]));
    }

    #[test]
    fn wide_sampler_forwarding_and_duplicate_calls_stay_within_budget() {
        const N: usize = 2048;
        let mut module = Module::default();
        let (img_ty, samp_ty) = base_image_types(&mut module);
        let gv0 = add_global(&mut module, "t0", 2, img_ty);
        let _gv1 = add_global(&mut module, "t1", 4, img_ty);
        let samp = add_global(&mut module, "s0", 3, samp_ty);

        // Inner helper receives N image params and reads the last one with Auto LOD.
        let mut inner = Function::default();
        for _ in 0..N {
            inner.arguments.push(FunctionArgument {
                name: None,
                ty: img_ty,
                binding: None,
            });
        }
        let last_arg = inner.expressions.append(
            Expression::FunctionArgument((N - 1) as u32),
            Span::UNDEFINED,
        );
        let coord = inner
            .expressions
            .append(Expression::Literal(Literal::F32(0.5)), Span::UNDEFINED);
        let s = inner
            .expressions
            .append(Expression::GlobalVariable(samp), Span::UNDEFINED);
        let sample = inner.expressions.append(
            Expression::ImageSample {
                image: last_arg,
                sampler: s,
                gather: None,
                coordinate: coord,
                array_index: None,
                offset: None,
                level: SampleLevel::Auto,
                depth_ref: None,
                clamp_to_edge: false,
            },
            Span::UNDEFINED,
        );
        inner.body.push(
            Statement::Emit(naga::Range::new_from_bounds(sample, sample)),
            Span::UNDEFINED,
        );
        let inner_h = module.functions.append(inner, Span::UNDEFINED);

        // Outer helper receives N image params and forwards its last param N times to inner.
        let mut outer = Function::default();
        for _ in 0..N {
            outer.arguments.push(FunctionArgument {
                name: None,
                ty: img_ty,
                binding: None,
            });
        }
        let fwd_arg = outer.expressions.append(
            Expression::FunctionArgument((N - 1) as u32),
            Span::UNDEFINED,
        );
        outer.body.push(
            Statement::Call {
                function: inner_h,
                arguments: vec![fwd_arg; N],
                result: None,
            },
            Span::UNDEFINED,
        );
        let outer_h = module.functions.append(outer, Span::UNDEFINED);

        let mut main = Function::default();
        let g = main
            .expressions
            .append(Expression::GlobalVariable(gv0), Span::UNDEFINED);
        main.body.push(
            Statement::Call {
                function: outer_h,
                arguments: vec![g; N],
                result: None,
            },
            Span::UNDEFINED,
        );
        push_entry(&mut module, main);

        // Single forwarded call resolves in O(N) and identifies only `(0, 2)`.
        assert_eq!(module_mip_read_bindings(&module), BTreeSet::from([(0, 2)]));

        // Repeating the identical N-arg call many times still charges argument processing and
        // trips the step budget conservatively instead of bypassing it on cache hits.
        let g = module.entry_points[0]
            .function
            .expressions
            .iter()
            .next()
            .map(|(h, _)| h)
            .unwrap();
        let main_body = &mut module.entry_points[0].function.body;
        for _ in 0..400 {
            main_body.push(
                Statement::Call {
                    function: outer_h,
                    arguments: vec![g; N],
                    result: None,
                },
                Span::UNDEFINED,
            );
        }
        assert_eq!(
            module_mip_read_bindings(&module),
            BTreeSet::from([(0, 2), (0, 4)])
        );
    }
}
