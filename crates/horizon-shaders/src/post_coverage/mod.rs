//! Conservative static proof that a post-processing pass's vertex and fragment stages
//! unconditionally cover and overwrite full-screen `@location(k)` colour outputs.
//!
//! When proven (and paired with `viewport.is_none()`, `blend.is_none()`, and either
//! `write_mask == ColorWrites::ALL` or a non-storage float/normalized 3-channel RGB target
//! with `write_mask == ColorWrites::COLOR` cleared to `Color::BLACK`), the pass can clear
//! instead of loading stale tile contents from memory on tiled GPUs without altering a pixel.

use naga::{
    AddressSpace, BinaryOperator, Binding, Block, BuiltIn, Expression, Function, GlobalVariable,
    Handle, Literal, LocalVariable, Module, Scalar, ScalarKind, ShaderStage, Statement,
    SwizzleComponent, TypeInner, UnaryOperator, VectorSize,
};
use std::collections::{BTreeSet, HashMap, HashSet};

mod exact;
use exact::{Ef32, eval_ef32_op};

/// Fragment output `@location(k)` bindings that a post-processing pass unconditionally overwrites
/// across the full clip-space viewport `[-1, 1] x [-1, 1]` when drawn as `0..6` vertices.
///
/// Soundness conditions verified here:
/// 1. The vertex stage declares no `ClipDistance`/`CullDistance` output and, when concretely
///    evaluated for each `gl_VertexIndex` in `0..6` under Naga's `Statement::Emit` rules, produces
///    finite clip-space positions with normal `w > 0` and exact `0 <= z <= w` whose triangles
///    provably cover `[-1, 1] x [-1, 1]` with zero tolerance (either a single bounded covering
///    triangle with uniform `w` verified in exact integer arithmetic, or two triangles sharing
///    exact unit-square corners and identical diagonal endpoints).
/// 2. The fragment stage declares no `SampleMask` output and neither it nor any reachable function
///    executes `Statement::Kill`.
/// 3. Each returned `@location(k)` is a 4-component vector output of the fragment entry point
///    (not a secondary dual-source blend output). Combined with `blend.is_none()`,
///    `write_mask == ColorWrites::ALL`, and no depth/stencil attachment on the render pass, the
///    hardware output merger overwrites all 4 channels of every pixel without reading prior contents.
pub fn post_overwrite_locations(vertex: &Module, fragment: &Module) -> BTreeSet<u32> {
    if !vertex_covers_fullscreen(vertex) {
        return BTreeSet::new();
    }
    fragment_overwrite_locations(fragment)
}

fn fragment_overwrite_locations(module: &Module) -> BTreeSet<u32> {
    let Some(ep) = module
        .entry_points
        .iter()
        .find(|ep| ep.stage == ShaderStage::Fragment && ep.name == "main")
    else {
        return BTreeSet::new();
    };
    let mut visited = HashSet::new();
    if block_has_kill(module, &ep.function.body, &mut visited) {
        return BTreeSet::new();
    }
    let Some(res) = &ep.function.result else {
        return BTreeSet::new();
    };
    if matches!(res.binding, Some(Binding::BuiltIn(BuiltIn::SampleMask))) {
        return BTreeSet::new();
    }
    if let TypeInner::Struct { members, .. } = &module.types[res.ty].inner
        && members
            .iter()
            .any(|m| matches!(m.binding, Some(Binding::BuiltIn(BuiltIn::SampleMask))))
    {
        return BTreeSet::new();
    }
    let mut out = BTreeSet::new();
    let mut push_if_quad = |binding: Option<&Binding>, ty: Handle<naga::Type>| {
        if let Some(Binding::Location {
            location,
            blend_src,
            ..
        }) = binding
            && blend_src.is_none_or(|b| b == 0)
            && matches!(
                module.types[ty].inner,
                TypeInner::Vector {
                    size: VectorSize::Quad,
                    ..
                }
            )
        {
            out.insert(*location);
        }
    };
    push_if_quad(res.binding.as_ref(), res.ty);
    if let TypeInner::Struct { members, .. } = &module.types[res.ty].inner {
        for member in members {
            push_if_quad(member.binding.as_ref(), member.ty);
        }
    }
    out
}

fn block_has_kill(module: &Module, block: &Block, visited: &mut HashSet<Handle<Function>>) -> bool {
    for stmt in block.iter() {
        match stmt {
            Statement::Kill => return true,
            Statement::Block(b) => {
                if block_has_kill(module, b, visited) {
                    return true;
                }
            }
            Statement::If { accept, reject, .. } => {
                if block_has_kill(module, accept, visited)
                    || block_has_kill(module, reject, visited)
                {
                    return true;
                }
            }
            Statement::Switch { cases, .. } => {
                if cases
                    .iter()
                    .any(|c| block_has_kill(module, &c.body, visited))
                {
                    return true;
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                if block_has_kill(module, body, visited)
                    || block_has_kill(module, continuing, visited)
                {
                    return true;
                }
            }
            Statement::Call { function, .. }
                if visited.insert(*function)
                    && block_has_kill(module, &module.functions[*function].body, visited) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

#[derive(Clone, Debug)]
enum Val {
    Unknown,
    Bool(bool),
    F32(Ef32),
    I32(i32),
    U32(u32),
    Vec2([Ef32; 2]),
    Vec3([Ef32; 3]),
    Vec4([Ef32; 4]),
    Mat4([[Ef32; 4]; 4]),
    ArrayVec2(Vec<[Ef32; 2]>),
    Struct(Vec<Val>),
    Ptr(Ptr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum VarRef {
    Global(Handle<GlobalVariable>),
    Local {
        frame: usize,
        local: Handle<LocalVariable>,
    },
}

#[derive(Clone, Debug)]
struct Ptr {
    root: VarRef,
    /// Path of field/element indices from `root` (`None` element = dynamic index, so stores
    /// invalidate the container at that level or the whole root variable).
    path: Vec<Option<usize>>,
}

impl Ptr {
    fn whole(root: VarRef) -> Self {
        Self {
            root,
            path: Vec::new(),
        }
    }

    fn sub(mut self, index: Option<usize>) -> Self {
        self.path.push(index);
        self
    }
}

fn vertex_covers_fullscreen(module: &Module) -> bool {
    let Some(ep) = module
        .entry_points
        .iter()
        .find(|ep| ep.stage == ShaderStage::Vertex && ep.name == "main")
    else {
        return false;
    };
    let Some(res) = &ep.function.result else {
        return false;
    };
    let pos_member = match &module.types[res.ty].inner {
        _ if matches!(
            res.binding,
            Some(Binding::BuiltIn(BuiltIn::Position { .. }))
        ) =>
        {
            None
        }
        TypeInner::Struct { members, .. } => {
            if members.iter().any(|m| {
                matches!(
                    m.binding,
                    Some(Binding::BuiltIn(
                        BuiltIn::ClipDistances | BuiltIn::CullDistance
                    ))
                )
            }) {
                return false;
            }
            let Some(idx) = members.iter().position(|m| {
                matches!(m.binding, Some(Binding::BuiltIn(BuiltIn::Position { .. })))
            }) else {
                return false;
            };
            Some(idx)
        }
        _ => return false,
    };

    let mut clip = [[0.0f32; 4]; 6];
    for vid in 0u32..6 {
        let Ok(pos) = eval_vertex_position(module, &ep.function, pos_member, vid) else {
            return false;
        };
        if !pos.iter().all(|c| c.is_finite())
            || !(pos[3] > 0.0 && pos[3].is_normal())
            || !(pos[2] >= 0.0 && pos[2] <= pos[3])
        {
            return false;
        }
        clip[vid as usize] = pos;
    }
    triangles_cover_unit_square(&clip)
}

fn triangles_cover_unit_square(clip: &[[f32; 4]; 6]) -> bool {
    single_triangle_covers_unit_square(&clip[0..3])
        || single_triangle_covers_unit_square(&clip[3..6])
        || two_triangles_partition_unit_square(clip)
}

/// Exact integer-arithmetic containment proof for a single bounded full-screen triangle
/// (for example `(-1, -1), (3, -1), (-1, 3)`). Requires uniform `w > 0`, exact perspective
/// division, and binary-exact NDC coordinates in `[-16, 16]` quantized to `1 / 65536` so
/// cross products stay within `±2^43` with zero rounding, overflow, or `NaN`.
fn single_triangle_covers_unit_square(tri: &[[f32; 4]]) -> bool {
    const SCALE: i64 = 65_536;
    const SCALE_F64: f64 = SCALE as f64;
    let w = tri[0][3];
    if tri[1][3] != w || tri[2][3] != w {
        return false;
    }
    let mut pts = [[0i64; 2]; 3];
    for (dst, v) in pts.iter_mut().zip(tri.iter()) {
        let nx = v[0] / w;
        let ny = v[1] / w;
        if !nx.is_finite()
            || !ny.is_finite()
            || nx.abs() > 16.0
            || ny.abs() > 16.0
            || f64::from(nx) * f64::from(w) != f64::from(v[0])
            || f64::from(ny) * f64::from(w) != f64::from(v[1])
        {
            return false;
        }
        let sx = f64::from(nx) * SCALE_F64;
        let sy = f64::from(ny) * SCALE_F64;
        if !sx.is_finite() || !sy.is_finite() || sx.fract() != 0.0 || sy.fract() != 0.0 {
            return false;
        }
        *dst = [sx as i64, sy as i64];
    }
    let cross = |a: [i64; 2], b: [i64; 2], c: [i64; 2]| -> i64 {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let area2 = cross(pts[0], pts[1], pts[2]);
    if area2 == 0 {
        return false;
    }
    let corners = [
        [-SCALE, -SCALE],
        [SCALE, -SCALE],
        [SCALE, SCALE],
        [-SCALE, SCALE],
    ];
    corners.iter().all(|&c| {
        (0..3).all(|i| {
            let edge = cross(pts[i], pts[(i + 1) % 3], c);
            if area2 > 0 { edge >= 0 } else { edge <= 0 }
        })
    })
}

/// Zero-tolerance proof that two triangles partition the exact unit square `[-1, 1] x [-1, 1]`
/// across an opposite diagonal, with bit-identical clip-space `(x, y, w)` at both shared
/// diagonal endpoints so rasterization has no seam or diagonal gap.
fn two_triangles_partition_unit_square(clip: &[[f32; 4]; 6]) -> bool {
    let corner_id = |v: [f32; 4]| -> Option<usize> {
        let [x, y, _, w] = v;
        if x == -w && y == -w {
            Some(0)
        } else if x == w && y == -w {
            Some(1)
        } else if x == w && y == w {
            Some(2)
        } else if x == -w && y == w {
            Some(3)
        } else {
            None
        }
    };
    let mut t0 = [0usize; 3];
    let mut t1 = [0usize; 3];
    for i in 0..3 {
        let (Some(c0), Some(c1)) = (corner_id(clip[i]), corner_id(clip[i + 3])) else {
            return false;
        };
        t0[i] = c0;
        t1[i] = c1;
    }
    let distinct = |t: [usize; 3]| t[0] != t[1] && t[1] != t[2] && t[0] != t[2];
    if !distinct(t0) || !distinct(t1) {
        return false;
    }
    let mask = |t: [usize; 3]| (1u8 << t[0]) | (1u8 << t[1]) | (1u8 << t[2]);
    let (m0, m1) = (mask(t0), mask(t1));
    if (m0 | m1) != 0b1111 {
        return false;
    }
    // Shared edge must be an opposite diagonal (`0-2` = 0b0101 or `1-3` = 0b1010).
    let shared = m0 & m1;
    if shared != 0b0101 && shared != 0b1010 {
        return false;
    }
    for corner in 0..4 {
        if shared & (1u8 << corner) != 0 {
            let i0 = t0.iter().position(|&c| c == corner).unwrap();
            let i1 = t1.iter().position(|&c| c == corner).unwrap();
            let a = clip[i0];
            let b = clip[3 + i1];
            if a[0] != b[0] || a[1] != b[1] || a[3] != b[3] {
                return false;
            }
        }
    }
    true
}

struct ExecCtx<'f> {
    func: &'f Function,
    frame: usize,
    args: &'f [Val],
    depth: usize,
}

struct VertexEval<'a> {
    module: &'a Module,
    vars: HashMap<VarRef, Val>,
    next_frame: usize,
    call_stack: Vec<Handle<Function>>,
}

impl<'a> VertexEval<'a> {
    fn new(module: &'a Module) -> Self {
        let mut vars = HashMap::new();
        for (handle, gv) in module.global_variables.iter() {
            let val = match gv.space {
                AddressSpace::Private => match gv.init {
                    Some(init) => eval_global_expr(module, init),
                    None => zero_val(module, gv.ty),
                },
                _ => Val::Unknown,
            };
            vars.insert(VarRef::Global(handle), val);
        }
        Self {
            module,
            vars,
            next_frame: 0,
            call_stack: Vec::new(),
        }
    }

    fn exec_function(
        &mut self,
        func: &Function,
        args: &[Val],
        depth: usize,
    ) -> Result<Option<Val>, ()> {
        let frame = self.next_frame;
        self.next_frame += 1;
        let mut env = vec![None; func.expressions.len()];
        for (handle, lv) in func.local_variables.iter() {
            let val = match lv.init {
                Some(init) => self.read_expr(func, frame, args, &env, init),
                None => zero_val(self.module, lv.ty),
            };
            self.vars.insert(
                VarRef::Local {
                    frame,
                    local: handle,
                },
                val,
            );
        }
        let ctx = ExecCtx {
            func,
            frame,
            args,
            depth,
        };
        let ret = self.exec_block(&ctx, &func.body, &mut env);
        for (handle, _) in func.local_variables.iter() {
            self.vars.remove(&VarRef::Local {
                frame,
                local: handle,
            });
        }
        ret
    }

    fn exec_block(
        &mut self,
        ctx: &ExecCtx<'_>,
        block: &Block,
        env: &mut [Option<Val>],
    ) -> Result<Option<Val>, ()> {
        let ExecCtx {
            func,
            frame,
            args,
            depth,
        } = *ctx;
        for stmt in block.iter() {
            match stmt {
                Statement::Emit(range) => {
                    for h in range.clone() {
                        let v = self.eval_expr(func, frame, args, env, h);
                        env[h.index()] = Some(v);
                    }
                }
                Statement::Block(b) => {
                    if let Some(ret) = self.exec_block(ctx, b, env)? {
                        return Ok(Some(ret));
                    }
                }
                Statement::Store { pointer, value } => {
                    let val = self.read_expr(func, frame, args, env, *value);
                    let Val::Ptr(ptr) = self.read_expr(func, frame, args, env, *pointer) else {
                        return Err(());
                    };
                    self.store_ptr(ptr, val);
                }
                Statement::If {
                    condition,
                    accept,
                    reject,
                } => match self.read_expr(func, frame, args, env, *condition) {
                    Val::Bool(true) => {
                        if let Some(ret) = self.exec_block(ctx, accept, env)? {
                            return Ok(Some(ret));
                        }
                    }
                    Val::Bool(false) => {
                        if let Some(ret) = self.exec_block(ctx, reject, env)? {
                            return Ok(Some(ret));
                        }
                    }
                    _ => {
                        if block_contains_return(accept) || block_contains_return(reject) {
                            return Err(());
                        }
                        self.invalidate_block(func, Some(frame), args, accept)?;
                        self.invalidate_block(func, Some(frame), args, reject)?;
                    }
                },
                Statement::Switch { cases, .. } => {
                    for case in cases {
                        if block_contains_return(&case.body) {
                            return Err(());
                        }
                        self.invalidate_block(func, Some(frame), args, &case.body)?;
                    }
                }
                Statement::Loop {
                    body, continuing, ..
                } => {
                    if block_contains_return(body) || block_contains_return(continuing) {
                        return Err(());
                    }
                    self.invalidate_block(func, Some(frame), args, body)?;
                    self.invalidate_block(func, Some(frame), args, continuing)?;
                }
                Statement::Call {
                    function,
                    arguments,
                    result,
                } => {
                    let arg_vals: Vec<Val> = arguments
                        .iter()
                        .map(|&a| self.read_expr(func, frame, args, env, a))
                        .collect();
                    if depth < 4 && !self.call_stack.contains(function) {
                        self.call_stack.push(*function);
                        let res = self.exec_function(
                            &self.module.functions[*function],
                            &arg_vals,
                            depth + 1,
                        );
                        self.call_stack.pop();
                        match res {
                            Ok(val) => {
                                if let Some(r) = result {
                                    env[r.index()] = Some(val.unwrap_or(Val::Unknown));
                                }
                            }
                            Err(()) => {
                                self.invalidate_call(*function, &arg_vals)?;
                                if let Some(r) = result {
                                    env[r.index()] = Some(Val::Unknown);
                                }
                            }
                        }
                    } else {
                        self.invalidate_call(*function, &arg_vals)?;
                        if let Some(r) = result {
                            env[r.index()] = Some(Val::Unknown);
                        }
                    }
                }
                Statement::Return { value } => {
                    let ret = value
                        .map(|v| self.read_expr(func, frame, args, env, v))
                        .unwrap_or(Val::Unknown);
                    return Ok(Some(ret));
                }
                Statement::Atomic {
                    pointer, result, ..
                } => {
                    let WriteTarget::Var(root) =
                        resolve_write_target(func, Some(frame), args, *pointer)
                    else {
                        return Err(());
                    };
                    self.vars.insert(root, Val::Unknown);
                    if let Some(r) = result {
                        env[r.index()] = Some(Val::Unknown);
                    }
                }
                Statement::ImageStore { .. }
                | Statement::ControlBarrier(_)
                | Statement::MemoryBarrier(_)
                | Statement::DebugPrintf { .. } => {}
                Statement::WorkGroupUniformLoad { result, .. } => {
                    env[result.index()] = Some(Val::Unknown);
                }
                _ => return Err(()),
            }
        }
        Ok(None)
    }

    fn store_ptr(&mut self, ptr: Ptr, val: Val) {
        if ptr.path.is_empty() {
            self.vars.insert(ptr.root, val);
            return;
        }
        let Some(root_val) = self.vars.get_mut(&ptr.root) else {
            self.vars.insert(ptr.root, Val::Unknown);
            return;
        };
        if !store_path(root_val, &ptr.path, val) {
            self.vars.insert(ptr.root, Val::Unknown);
        }
    }

    fn read_expr(
        &self,
        func: &Function,
        frame: usize,
        args: &[Val],
        env: &[Option<Val>],
        h: Handle<Expression>,
    ) -> Val {
        match &func.expressions[h] {
            Expression::Literal(lit) => eval_literal(*lit),
            Expression::Constant(c) => {
                eval_global_expr(self.module, self.module.constants[*c].init)
            }
            Expression::ZeroValue(ty) => zero_val(self.module, *ty),
            Expression::Override(_) => Val::Unknown,
            Expression::FunctionArgument(i) => {
                args.get(*i as usize).cloned().unwrap_or(Val::Unknown)
            }
            Expression::GlobalVariable(g) => Val::Ptr(Ptr::whole(VarRef::Global(*g))),
            Expression::LocalVariable(l) => {
                Val::Ptr(Ptr::whole(VarRef::Local { frame, local: *l }))
            }
            _ => env[h.index()].clone().unwrap_or(Val::Unknown),
        }
    }

    fn eval_expr(
        &self,
        func: &Function,
        frame: usize,
        args: &[Val],
        env: &[Option<Val>],
        h: Handle<Expression>,
    ) -> Val {
        let get = |sub| self.read_expr(func, frame, args, env, sub);
        match &func.expressions[h] {
            Expression::Literal(_)
            | Expression::Constant(_)
            | Expression::ZeroValue(_)
            | Expression::Override(_)
            | Expression::FunctionArgument(_)
            | Expression::GlobalVariable(_)
            | Expression::LocalVariable(_) => get(h),
            Expression::Load { pointer } => match get(*pointer) {
                Val::Ptr(ptr) => self.load_ptr(ptr),
                _ => Val::Unknown,
            },
            Expression::AccessIndex { base, index } => match get(*base) {
                Val::Ptr(ptr) => Val::Ptr(ptr.sub(Some(*index as usize))),
                v => index_val(&v, *index as usize),
            },
            Expression::Access { base, index } => {
                let idx = match get(*index) {
                    Val::U32(u) => Some(u as usize),
                    Val::I32(i) if i >= 0 => Some(i as usize),
                    _ => None,
                };
                match get(*base) {
                    Val::Ptr(ptr) => Val::Ptr(ptr.sub(idx)),
                    v => idx.map_or(Val::Unknown, |i| index_val(&v, i)),
                }
            }
            Expression::Splat { size, value } => match get(*value) {
                Val::F32(s) => match size {
                    VectorSize::Bi => Val::Vec2([s; 2]),
                    VectorSize::Tri => Val::Vec3([s; 3]),
                    VectorSize::Quad => Val::Vec4([s; 4]),
                },
                _ => Val::Unknown,
            },
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => eval_swizzle(&get(*vector), *size, *pattern),
            Expression::Compose { ty, components } => {
                let vals: Vec<Val> = components.iter().map(|&c| get(c)).collect();
                eval_compose(self.module, *ty, &vals)
            }
            Expression::Unary { op, expr } => eval_unary(*op, &get(*expr)),
            Expression::Binary { op, left, right } => eval_binary(*op, &get(*left), &get(*right)),
            Expression::As { expr, target } => eval_as(&get(*expr), *target),
            Expression::Select {
                condition,
                accept,
                reject,
            } => match get(*condition) {
                Val::Bool(true) => get(*accept),
                Val::Bool(false) => get(*reject),
                _ => Val::Unknown,
            },
            _ => Val::Unknown,
        }
    }

    fn load_ptr(&self, ptr: Ptr) -> Val {
        let Some(mut cur) = self.vars.get(&ptr.root).cloned() else {
            return Val::Unknown;
        };
        for step in ptr.path {
            let Some(idx) = step else {
                return Val::Unknown;
            };
            cur = index_val(&cur, idx);
        }
        cur
    }

    fn invalidate_block(
        &mut self,
        func: &Function,
        frame: Option<usize>,
        args: &[Val],
        block: &Block,
    ) -> Result<(), ()> {
        let mut visited_fns = HashSet::new();
        self.invalidate_writes(func, frame, args, block, &mut visited_fns)
    }

    fn invalidate_call(&mut self, callee: Handle<Function>, arg_vals: &[Val]) -> Result<(), ()> {
        let f = &self.module.functions[callee];
        for (param, val) in f.arguments.iter().zip(arg_vals.iter()) {
            let is_ptr = matches!(
                self.module.types[param.ty].inner,
                TypeInner::Pointer { .. } | TypeInner::ValuePointer { .. }
            );
            match val {
                Val::Ptr(ptr) => {
                    self.vars.insert(ptr.root, Val::Unknown);
                }
                _ if is_ptr => return Err(()),
                _ => {}
            }
        }
        let mut visited_fns = HashSet::new();
        visited_fns.insert(callee);
        self.invalidate_writes(f, None, &[], &f.body, &mut visited_fns)
    }

    fn invalidate_writes(
        &mut self,
        func: &Function,
        frame: Option<usize>,
        args: &[Val],
        block: &Block,
        visited_fns: &mut HashSet<Handle<Function>>,
    ) -> Result<(), ()> {
        for stmt in block.iter() {
            match stmt {
                Statement::Store { pointer, .. } | Statement::Atomic { pointer, .. } => {
                    match resolve_write_target(func, frame, args, *pointer) {
                        WriteTarget::Var(root) => {
                            self.vars.insert(root, Val::Unknown);
                        }
                        WriteTarget::CalleeLocalOrArg => {}
                        WriteTarget::Unknown => return Err(()),
                    }
                }
                Statement::Block(b) => {
                    self.invalidate_writes(func, frame, args, b, visited_fns)?;
                }
                Statement::If { accept, reject, .. } => {
                    self.invalidate_writes(func, frame, args, accept, visited_fns)?;
                    self.invalidate_writes(func, frame, args, reject, visited_fns)?;
                }
                Statement::Switch { cases, .. } => {
                    for case in cases {
                        self.invalidate_writes(func, frame, args, &case.body, visited_fns)?;
                    }
                }
                Statement::Loop {
                    body, continuing, ..
                } => {
                    self.invalidate_writes(func, frame, args, body, visited_fns)?;
                    self.invalidate_writes(func, frame, args, continuing, visited_fns)?;
                }
                Statement::Call {
                    function,
                    arguments,
                    ..
                } => {
                    let callee = &self.module.functions[*function];
                    for (param, &arg) in callee.arguments.iter().zip(arguments.iter()) {
                        let is_ptr = matches!(
                            self.module.types[param.ty].inner,
                            TypeInner::Pointer { .. } | TypeInner::ValuePointer { .. }
                        );
                        match resolve_write_target(func, frame, args, arg) {
                            WriteTarget::Var(root) => {
                                self.vars.insert(root, Val::Unknown);
                            }
                            WriteTarget::CalleeLocalOrArg => {}
                            WriteTarget::Unknown if is_ptr => return Err(()),
                            WriteTarget::Unknown => {}
                        }
                    }
                    if visited_fns.insert(*function) {
                        self.invalidate_writes(callee, None, &[], &callee.body, visited_fns)?;
                    }
                }
                Statement::Emit(_)
                | Statement::ImageStore { .. }
                | Statement::ControlBarrier(_)
                | Statement::MemoryBarrier(_)
                | Statement::WorkGroupUniformLoad { .. }
                | Statement::Return { .. }
                | Statement::Break
                | Statement::Continue
                | Statement::DebugPrintf { .. } => {}
                _ => return Err(()),
            }
        }
        Ok(())
    }
}

enum WriteTarget {
    Var(VarRef),
    /// A callee's own local or pointer arg (already invalidated at call entry).
    CalleeLocalOrArg,
    Unknown,
}

fn resolve_write_target(
    func: &Function,
    frame: Option<usize>,
    args: &[Val],
    mut h: Handle<Expression>,
) -> WriteTarget {
    loop {
        match &func.expressions[h] {
            Expression::GlobalVariable(g) => return WriteTarget::Var(VarRef::Global(*g)),
            Expression::LocalVariable(l) => match frame {
                Some(f) => {
                    return WriteTarget::Var(VarRef::Local {
                        frame: f,
                        local: *l,
                    });
                }
                None => return WriteTarget::CalleeLocalOrArg,
            },
            Expression::FunctionArgument(i) => match frame {
                Some(_) => match args.get(*i as usize) {
                    Some(Val::Ptr(p)) => return WriteTarget::Var(p.root),
                    _ => return WriteTarget::Unknown,
                },
                None => return WriteTarget::CalleeLocalOrArg,
            },
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => h = *base,
            _ => return WriteTarget::Unknown,
        }
    }
}

fn block_contains_return(block: &Block) -> bool {
    for stmt in block.iter() {
        match stmt {
            Statement::Return { .. } => return true,
            Statement::Block(b) => {
                if block_contains_return(b) {
                    return true;
                }
            }
            Statement::If { accept, reject, .. } => {
                if block_contains_return(accept) || block_contains_return(reject) {
                    return true;
                }
            }
            Statement::Switch { cases, .. } => {
                if cases.iter().any(|c| block_contains_return(&c.body)) {
                    return true;
                }
            }
            Statement::Loop {
                body, continuing, ..
            } if block_contains_return(body) || block_contains_return(continuing) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn eval_vertex_position(
    module: &Module,
    func: &Function,
    pos_member: Option<usize>,
    vertex_index: u32,
) -> Result<[f32; 4], ()> {
    let mut eval = VertexEval::new(module);
    let args: Vec<Val> = func
        .arguments
        .iter()
        .map(|arg| match arg.binding {
            Some(Binding::BuiltIn(BuiltIn::VertexIndex)) => Val::U32(vertex_index),
            _ => Val::Unknown,
        })
        .collect();
    let ret = eval.exec_function(func, &args, 0)?.ok_or(())?;
    match (pos_member, ret) {
        (None, Val::Vec4(v)) => Ok([v[0].val, v[1].val, v[2].val, v[3].val]),
        (Some(i), Val::Struct(members)) => match members.get(i) {
            Some(Val::Vec4(v)) => Ok([v[0].val, v[1].val, v[2].val, v[3].val]),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

fn eval_global_expr(module: &Module, h: Handle<Expression>) -> Val {
    match &module.global_expressions[h] {
        Expression::Literal(lit) => eval_literal(*lit),
        Expression::Constant(c) => eval_global_expr(module, module.constants[*c].init),
        Expression::ZeroValue(ty) => zero_val(module, *ty),
        Expression::Compose { ty, components } => {
            let vals: Vec<Val> = components
                .iter()
                .map(|&c| eval_global_expr(module, c))
                .collect();
            eval_compose(module, *ty, &vals)
        }
        Expression::Splat { size, value } => match eval_global_expr(module, *value) {
            Val::F32(s) => match size {
                VectorSize::Bi => Val::Vec2([s; 2]),
                VectorSize::Tri => Val::Vec3([s; 3]),
                VectorSize::Quad => Val::Vec4([s; 4]),
            },
            _ => Val::Unknown,
        },
        Expression::Unary { op, expr } => eval_unary(*op, &eval_global_expr(module, *expr)),
        Expression::Binary { op, left, right } => eval_binary(
            *op,
            &eval_global_expr(module, *left),
            &eval_global_expr(module, *right),
        ),
        Expression::As { expr, target } => eval_as(&eval_global_expr(module, *expr), *target),
        _ => Val::Unknown,
    }
}

fn eval_literal(lit: Literal) -> Val {
    match lit {
        Literal::F32(v) => Ef32::from_f32(v).map_or(Val::Unknown, Val::F32),
        Literal::I32(v) => Val::I32(v),
        Literal::U32(v) => Val::U32(v),
        Literal::Bool(v) => Val::Bool(v),
        Literal::AbstractFloat(v) => {
            let f = v as f32;
            if f64::from(f) == v {
                Ef32::from_f32(f).map_or(Val::Unknown, Val::F32)
            } else {
                Val::Unknown
            }
        }
        Literal::AbstractInt(v) => i32::try_from(v).map_or(Val::Unknown, Val::I32),
        _ => Val::Unknown,
    }
}

fn zero_val(module: &Module, ty: Handle<naga::Type>) -> Val {
    match &module.types[ty].inner {
        TypeInner::Scalar(s) => match s.kind {
            ScalarKind::Float => Val::F32(Ef32::ZERO),
            ScalarKind::Sint => Val::I32(0),
            ScalarKind::Uint => Val::U32(0),
            ScalarKind::Bool => Val::Bool(false),
            _ => Val::Unknown,
        },
        TypeInner::Vector { size, scalar } if scalar.kind == ScalarKind::Float => match size {
            VectorSize::Bi => Val::Vec2([Ef32::ZERO; 2]),
            VectorSize::Tri => Val::Vec3([Ef32::ZERO; 3]),
            VectorSize::Quad => Val::Vec4([Ef32::ZERO; 4]),
        },
        TypeInner::Matrix {
            columns: VectorSize::Quad,
            rows: VectorSize::Quad,
            scalar,
        } if scalar.kind == ScalarKind::Float => Val::Mat4([[Ef32::ZERO; 4]; 4]),
        TypeInner::Struct { members, .. } => {
            Val::Struct(members.iter().map(|m| zero_val(module, m.ty)).collect())
        }
        _ => Val::Unknown,
    }
}

fn store_path(target: &mut Val, path: &[Option<usize>], val: Val) -> bool {
    let Some((&first, rest)) = path.split_first() else {
        *target = val;
        return true;
    };
    let Some(idx) = first else {
        // Dynamic index write: invalidate the entire container conservatively.
        *target = Val::Unknown;
        return true;
    };
    if rest.is_empty() {
        match (target, val) {
            (Val::Vec2(v), Val::F32(s)) if idx < 2 => v[idx] = s,
            (Val::Vec3(v), Val::F32(s)) if idx < 3 => v[idx] = s,
            (Val::Vec4(v), Val::F32(s)) if idx < 4 => v[idx] = s,
            (Val::Mat4(m), Val::Vec4(col)) if idx < 4 => m[idx] = col,
            (Val::ArrayVec2(a), Val::Vec2(pair)) if idx < a.len() => a[idx] = pair,
            (Val::Struct(fields), v) if idx < fields.len() => fields[idx] = v,
            _ => return false,
        }
        return true;
    }
    match target {
        Val::Struct(fields) if idx < fields.len() => store_path(&mut fields[idx], rest, val),
        _ => false,
    }
}

fn index_val(val: &Val, index: usize) -> Val {
    match val {
        Val::Vec2(v) => v.get(index).copied().map_or(Val::Unknown, Val::F32),
        Val::Vec3(v) => v.get(index).copied().map_or(Val::Unknown, Val::F32),
        Val::Vec4(v) => v.get(index).copied().map_or(Val::Unknown, Val::F32),
        Val::Mat4(m) => m.get(index).copied().map_or(Val::Unknown, Val::Vec4),
        Val::ArrayVec2(a) => a.get(index).copied().map_or(Val::Unknown, Val::Vec2),
        Val::Struct(s) => s.get(index).cloned().unwrap_or(Val::Unknown),
        _ => Val::Unknown,
    }
}

fn eval_swizzle(vec: &Val, size: VectorSize, pattern: [SwizzleComponent; 4]) -> Val {
    let comp = |c: SwizzleComponent| {
        let idx = match c {
            SwizzleComponent::X => 0,
            SwizzleComponent::Y => 1,
            SwizzleComponent::Z => 2,
            SwizzleComponent::W => 3,
        };
        match index_val(vec, idx) {
            Val::F32(v) => Some(v),
            _ => None,
        }
    };
    let (Some(x), Some(y)) = (comp(pattern[0]), comp(pattern[1])) else {
        return Val::Unknown;
    };
    match size {
        VectorSize::Bi => Val::Vec2([x, y]),
        VectorSize::Tri => comp(pattern[2]).map_or(Val::Unknown, |z| Val::Vec3([x, y, z])),
        VectorSize::Quad => match (comp(pattern[2]), comp(pattern[3])) {
            (Some(z), Some(w)) => Val::Vec4([x, y, z, w]),
            _ => Val::Unknown,
        },
    }
}

fn eval_compose(module: &Module, ty: Handle<naga::Type>, vals: &[Val]) -> Val {
    match &module.types[ty].inner {
        TypeInner::Vector { size, scalar } if scalar.kind == ScalarKind::Float => {
            let mut flat = Vec::with_capacity(4);
            for v in vals {
                match v {
                    Val::F32(s) => flat.push(*s),
                    Val::Vec2(a) => flat.extend_from_slice(a),
                    Val::Vec3(a) => flat.extend_from_slice(a),
                    Val::Vec4(a) => flat.extend_from_slice(a),
                    _ => return Val::Unknown,
                }
            }
            match (size, flat.as_slice()) {
                (VectorSize::Bi, &[x, y]) => Val::Vec2([x, y]),
                (VectorSize::Tri, &[x, y, z]) => Val::Vec3([x, y, z]),
                (VectorSize::Quad, &[x, y, z, w]) => Val::Vec4([x, y, z, w]),
                _ => Val::Unknown,
            }
        }
        TypeInner::Matrix {
            columns: VectorSize::Quad,
            rows: VectorSize::Quad,
            scalar,
        } if scalar.kind == ScalarKind::Float => {
            if vals.len() != 4 {
                return Val::Unknown;
            }
            let mut cols = [[Ef32::ZERO; 4]; 4];
            for (c, v) in vals.iter().enumerate() {
                let Val::Vec4(col) = v else {
                    return Val::Unknown;
                };
                cols[c] = *col;
            }
            Val::Mat4(cols)
        }
        TypeInner::Array { base, .. }
            if matches!(
                module.types[*base].inner,
                TypeInner::Vector {
                    size: VectorSize::Bi,
                    scalar
                } if scalar.kind == ScalarKind::Float
            ) =>
        {
            let mut items = Vec::with_capacity(vals.len());
            for v in vals {
                let Val::Vec2(pair) = v else {
                    return Val::Unknown;
                };
                items.push(*pair);
            }
            Val::ArrayVec2(items)
        }
        TypeInner::Struct { .. } => Val::Struct(vals.to_vec()),
        _ => Val::Unknown,
    }
}

fn eval_unary(op: UnaryOperator, val: &Val) -> Val {
    match (op, val) {
        (UnaryOperator::Negate, Val::F32(v)) => Val::F32(v.neg()),
        (UnaryOperator::Negate, Val::I32(v)) => v.checked_neg().map_or(Val::Unknown, Val::I32),
        (UnaryOperator::Negate, Val::Vec2(v)) => Val::Vec2([v[0].neg(), v[1].neg()]),
        (UnaryOperator::Negate, Val::Vec3(v)) => Val::Vec3([v[0].neg(), v[1].neg(), v[2].neg()]),
        (UnaryOperator::Negate, Val::Vec4(v)) => {
            Val::Vec4([v[0].neg(), v[1].neg(), v[2].neg(), v[3].neg()])
        }
        (UnaryOperator::LogicalNot, Val::Bool(b)) => Val::Bool(!b),
        _ => Val::Unknown,
    }
}

fn eval_binary(op: BinaryOperator, left: &Val, right: &Val) -> Val {
    match (left, right) {
        (Val::F32(a), Val::F32(b)) => match op {
            BinaryOperator::Equal => Val::Bool(a.val == b.val),
            BinaryOperator::NotEqual => Val::Bool(a.val != b.val),
            BinaryOperator::Less => Val::Bool(a.val < b.val),
            BinaryOperator::LessEqual => Val::Bool(a.val <= b.val),
            BinaryOperator::Greater => Val::Bool(a.val > b.val),
            BinaryOperator::GreaterEqual => Val::Bool(a.val >= b.val),
            _ => eval_ef32_op(op, *a, *b).map_or(Val::Unknown, Val::F32),
        },
        (Val::I32(a), Val::I32(b)) => match op {
            BinaryOperator::Add => a.checked_add(*b).map_or(Val::Unknown, Val::I32),
            BinaryOperator::Subtract => a.checked_sub(*b).map_or(Val::Unknown, Val::I32),
            BinaryOperator::Multiply => a.checked_mul(*b).map_or(Val::Unknown, Val::I32),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            BinaryOperator::Less => Val::Bool(a < b),
            BinaryOperator::LessEqual => Val::Bool(a <= b),
            BinaryOperator::Greater => Val::Bool(a > b),
            BinaryOperator::GreaterEqual => Val::Bool(a >= b),
            _ => Val::Unknown,
        },
        (Val::U32(a), Val::U32(b)) => match op {
            BinaryOperator::Add => a.checked_add(*b).map_or(Val::Unknown, Val::U32),
            BinaryOperator::Subtract => a.checked_sub(*b).map_or(Val::Unknown, Val::U32),
            BinaryOperator::Multiply => a.checked_mul(*b).map_or(Val::Unknown, Val::U32),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            BinaryOperator::Less => Val::Bool(a < b),
            BinaryOperator::LessEqual => Val::Bool(a <= b),
            BinaryOperator::Greater => Val::Bool(a > b),
            BinaryOperator::GreaterEqual => Val::Bool(a >= b),
            _ => Val::Unknown,
        },
        (Val::Bool(a), Val::Bool(b)) => match op {
            BinaryOperator::LogicalAnd => Val::Bool(*a && *b),
            BinaryOperator::LogicalOr => Val::Bool(*a || *b),
            BinaryOperator::Equal => Val::Bool(a == b),
            BinaryOperator::NotEqual => Val::Bool(a != b),
            _ => Val::Unknown,
        },
        (Val::Vec2(a), Val::Vec2(b)) => {
            match (eval_ef32_op(op, a[0], b[0]), eval_ef32_op(op, a[1], b[1])) {
                (Some(x), Some(y)) => Val::Vec2([x, y]),
                _ => Val::Unknown,
            }
        }
        (Val::Vec2(v), Val::F32(s)) => {
            match (eval_ef32_op(op, v[0], *s), eval_ef32_op(op, v[1], *s)) {
                (Some(x), Some(y)) => Val::Vec2([x, y]),
                _ => Val::Unknown,
            }
        }
        (Val::F32(s), Val::Vec2(v)) => {
            match (eval_ef32_op(op, *s, v[0]), eval_ef32_op(op, *s, v[1])) {
                (Some(x), Some(y)) => Val::Vec2([x, y]),
                _ => Val::Unknown,
            }
        }
        (Val::Vec3(a), Val::Vec3(b)) => match (
            eval_ef32_op(op, a[0], b[0]),
            eval_ef32_op(op, a[1], b[1]),
            eval_ef32_op(op, a[2], b[2]),
        ) {
            (Some(x), Some(y), Some(z)) => Val::Vec3([x, y, z]),
            _ => Val::Unknown,
        },
        (Val::Vec3(v), Val::F32(s)) => match (
            eval_ef32_op(op, v[0], *s),
            eval_ef32_op(op, v[1], *s),
            eval_ef32_op(op, v[2], *s),
        ) {
            (Some(x), Some(y), Some(z)) => Val::Vec3([x, y, z]),
            _ => Val::Unknown,
        },
        (Val::Vec4(a), Val::Vec4(b)) => match (
            eval_ef32_op(op, a[0], b[0]),
            eval_ef32_op(op, a[1], b[1]),
            eval_ef32_op(op, a[2], b[2]),
            eval_ef32_op(op, a[3], b[3]),
        ) {
            (Some(x), Some(y), Some(z), Some(w)) => Val::Vec4([x, y, z, w]),
            _ => Val::Unknown,
        },
        (Val::Vec4(v), Val::F32(s)) => match (
            eval_ef32_op(op, v[0], *s),
            eval_ef32_op(op, v[1], *s),
            eval_ef32_op(op, v[2], *s),
            eval_ef32_op(op, v[3], *s),
        ) {
            (Some(x), Some(y), Some(z), Some(w)) => Val::Vec4([x, y, z, w]),
            _ => Val::Unknown,
        },
        (Val::F32(s), Val::Vec4(v)) => match (
            eval_ef32_op(op, *s, v[0]),
            eval_ef32_op(op, *s, v[1]),
            eval_ef32_op(op, *s, v[2]),
            eval_ef32_op(op, *s, v[3]),
        ) {
            (Some(x), Some(y), Some(z), Some(w)) => Val::Vec4([x, y, z, w]),
            _ => Val::Unknown,
        },
        (Val::Mat4(m), Val::Vec4(v)) if op == BinaryOperator::Multiply => {
            let mut out = [Ef32::ZERO; 4];
            for row in 0..4 {
                let (Some(t0), Some(t1), Some(t2), Some(t3)) = (
                    m[0][row].mul(v[0]),
                    m[1][row].mul(v[1]),
                    m[2][row].mul(v[2]),
                    m[3][row].mul(v[3]),
                ) else {
                    return Val::Unknown;
                };
                let Some(sum) = t0.add(t1).and_then(|a| a.add(t2)).and_then(|a| a.add(t3)) else {
                    return Val::Unknown;
                };
                out[row] = sum;
            }
            Val::Vec4(out)
        }
        (Val::Mat4(a), Val::Mat4(b)) if op == BinaryOperator::Multiply => {
            let mut out = [[Ef32::ZERO; 4]; 4];
            for col in 0..4 {
                for row in 0..4 {
                    let (Some(t0), Some(t1), Some(t2), Some(t3)) = (
                        a[0][row].mul(b[col][0]),
                        a[1][row].mul(b[col][1]),
                        a[2][row].mul(b[col][2]),
                        a[3][row].mul(b[col][3]),
                    ) else {
                        return Val::Unknown;
                    };
                    let Some(sum) = t0.add(t1).and_then(|s| s.add(t2)).and_then(|s| s.add(t3))
                    else {
                        return Val::Unknown;
                    };
                    out[col][row] = sum;
                }
            }
            Val::Mat4(out)
        }
        _ => Val::Unknown,
    }
}

fn eval_as(val: &Val, target: Scalar) -> Val {
    match (val, target) {
        (Val::F32(v), Scalar::F32) => Val::F32(*v),
        (Val::I32(v), Scalar::F32) => {
            let f = *v as f32;
            if f64::from(f) == f64::from(*v) {
                Ef32::from_f32(f).map_or(Val::Unknown, Val::F32)
            } else {
                Val::Unknown
            }
        }
        (Val::U32(v), Scalar::F32) => {
            let f = *v as f32;
            if f64::from(f) == f64::from(*v) {
                Ef32::from_f32(f).map_or(Val::Unknown, Val::F32)
            } else {
                Val::Unknown
            }
        }
        (Val::F32(v), Scalar::I32) if (-2_147_483_648.0..2_147_483_648.0).contains(&v.val) => {
            Val::I32(v.val as i32)
        }
        (Val::I32(v), Scalar::I32) => Val::I32(*v),
        (Val::U32(v), Scalar::I32) => i32::try_from(*v).map_or(Val::Unknown, Val::I32),
        (Val::F32(v), Scalar::U32) if (0.0..4_294_967_296.0).contains(&v.val) => {
            Val::U32(v.val as u32)
        }
        (Val::I32(v), Scalar::U32) => u32::try_from(*v).map_or(Val::Unknown, Val::U32),
        (Val::U32(v), Scalar::U32) => Val::U32(*v),
        (Val::Bool(b), Scalar::BOOL) => Val::Bool(*b),
        _ => Val::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_coverage_rejects_overflow_and_accepts_oversized_triangle() {
        let offscreen_overflow = [
            [3e20, 2e20, 0.5, 1.0],
            [2e20, 5e20, 0.5, 1.0],
            [1e20, 1e20, 0.5, 1.0],
            [3e20, 2e20, 0.5, 1.0],
            [2e20, 5e20, 0.5, 1.0],
            [1e20, 1e20, 0.5, 1.0],
        ];
        assert!(!triangles_cover_unit_square(&offscreen_overflow));

        let oversized = [
            [-1.0, -1.0, 0.5, 1.0],
            [3.0, -1.0, 0.5, 1.0],
            [-1.0, 3.0, 0.5, 1.0],
            [0.0, 0.0, 0.5, 1.0],
            [0.0, 0.0, 0.5, 1.0],
            [0.0, 0.0, 0.5, 1.0],
        ];
        assert!(triangles_cover_unit_square(&oversized));
    }
}
