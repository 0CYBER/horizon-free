//! Raw Naga IR soundness and budget regression tests for `horizon_shaders::build_depth_prepass`.

use horizon_shaders::build_depth_prepass;

fn emit_msl(module: &naga::Module, lang_version: (u8, u8)) -> Result<String, String> {
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    let info = validator.validate(module).map_err(|e| format!("{e:?}"))?;
    let opts = naga::back::msl::Options {
        lang_version,
        ..Default::default()
    };
    let mut out = String::new();
    let mut writer = naga::back::msl::Writer::new(&mut out);
    writer
        .write(
            module,
            &info,
            &opts,
            &naga::back::msl::PipelineOptions::default(),
        )
        .map_err(|e| format!("{e:?}"))?;
    Ok(out)
}

#[test]
fn pre_loop_snapshot_load_is_not_treated_as_finite_loop() {
    // Raw Naga IR: `snapshot = Load(i)` emitted BEFORE the loop, then `i = snapshot + 1` inside
    // `continuing` — `i` stays at 1 forever and never reaches 2, so the loop must stay live.
    use naga::{
        BinaryOperator, Binding, Block, BuiltIn, EntryPoint, Expression, Function, FunctionResult,
        Literal, LocalVariable, Module, Range, Scalar, ShaderStage, Span, Statement, Type,
        TypeInner, UnaryOperator, VectorSize,
    };
    let mut frag = Module::default();
    let i32_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::I32),
        },
        Span::default(),
    );
    let vec4_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );
    let mut f = Function::default();
    let i_var = f.local_variables.append(
        LocalVariable {
            name: Some("i".into()),
            ty: i32_ty,
            init: None,
        },
        Span::default(),
    );
    let ptr_i = f
        .expressions
        .append(Expression::LocalVariable(i_var), Span::default());
    let zero = f
        .expressions
        .append(Expression::Literal(Literal::I32(0)), Span::default());
    let one = f
        .expressions
        .append(Expression::Literal(Literal::I32(1)), Span::default());
    let two = f
        .expressions
        .append(Expression::Literal(Literal::I32(2)), Span::default());
    let snap = f
        .expressions
        .append(Expression::Load { pointer: ptr_i }, Span::default());
    let cur = f
        .expressions
        .append(Expression::Load { pointer: ptr_i }, Span::default());
    let cond = f.expressions.append(
        Expression::Binary {
            op: BinaryOperator::Less,
            left: cur,
            right: two,
        },
        Span::default(),
    );
    let not_cond = f.expressions.append(
        Expression::Unary {
            op: UnaryOperator::LogicalNot,
            expr: cond,
        },
        Span::default(),
    );
    let next = f.expressions.append(
        Expression::Binary {
            op: BinaryOperator::Add,
            left: snap,
            right: one,
        },
        Span::default(),
    );
    let fzero = f
        .expressions
        .append(Expression::ZeroValue(vec4_ty), Span::default());
    let btrue = f
        .expressions
        .append(Expression::Literal(Literal::Bool(true)), Span::default());
    f.result = Some(FunctionResult {
        ty: vec4_ty,
        binding: Some(Binding::Location {
            location: 0,
            interpolation: None,
            sampling: None,
            blend_src: None,
            per_primitive: false,
        }),
    });
    f.body = Block::from_vec(vec![
        Statement::Store {
            pointer: ptr_i,
            value: zero,
        },
        Statement::Emit(Range::new_from_bounds(snap, snap)),
        Statement::Loop {
            body: Block::from_vec(vec![
                Statement::Emit(Range::new_from_bounds(cur, not_cond)),
                Statement::If {
                    condition: not_cond,
                    accept: Block::from_vec(vec![Statement::Break]),
                    reject: Block::new(),
                },
            ]),
            continuing: Block::from_vec(vec![
                Statement::Emit(Range::new_from_bounds(next, next)),
                Statement::Store {
                    pointer: ptr_i,
                    value: next,
                },
            ]),
            break_if: None,
        },
        Statement::If {
            condition: btrue,
            accept: Block::from_vec(vec![Statement::Kill]),
            reject: Block::new(),
        },
        Statement::Return { value: Some(fzero) },
    ]);
    frag.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Fragment,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: f,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });

    let mut vert = Module::default();
    let v_vec4 = vert.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );
    let mut vf = Function::default();
    let vzero = vf
        .expressions
        .append(Expression::ZeroValue(v_vec4), Span::default());
    vf.result = Some(FunctionResult {
        ty: v_vec4,
        binding: Some(Binding::BuiltIn(BuiltIn::Position { invariant: false })),
    });
    vf.body = Block::from_vec(vec![Statement::Return { value: Some(vzero) }]);
    vert.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Vertex,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: vf,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });

    assert_valid_ir(&vert);
    assert_valid_ir(&frag);
    let built = build_depth_prepass(&vert, &frag).expect("valid");
    let has_loop = built.prepass_fragment.entry_points[0]
        .function
        .body
        .iter()
        .any(|s| matches!(s, Statement::Loop { .. }));
    assert!(
        has_loop,
        "pre-loop snapshot load loop must not be proven finite"
    );
}

fn minimal_vertex_module() -> naga::Module {
    use naga::{
        Binding, Block, BuiltIn, EntryPoint, Expression, Function, FunctionResult, Module, Scalar,
        ShaderStage, Span, Statement, Type, TypeInner, VectorSize,
    };
    let mut vert = Module::default();
    let vec4_ty = vert.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );
    let mut vf = Function::default();
    let vzero = vf
        .expressions
        .append(Expression::ZeroValue(vec4_ty), Span::default());
    vf.result = Some(FunctionResult {
        ty: vec4_ty,
        binding: Some(Binding::BuiltIn(BuiltIn::Position { invariant: false })),
    });
    vf.body = Block::from_vec(vec![Statement::Return { value: Some(vzero) }]);
    vert.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Vertex,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: vf,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });
    vert
}

#[test]
fn vec2_overwritten_swizzled_call_drops_call_without_compaction_panic() {
    // Round 2 regression: direct Naga entry point `vec2 v = foo().yx; v.x = a; v.y = b;
    // if (dot(v, v) < 0.5) discard;` must clamp `v`'s mask to 2 lanes (`0x03`), drop both the
    // initial store and `foo()`, and compact cleanly without panicking on an orphaned `CallResult`.
    use naga::{
        BinaryOperator, Binding, Block, EntryPoint, Expression, Function, FunctionResult, Literal,
        LocalVariable, MathFunction, Module, Range, Scalar, ShaderStage, Span, Statement,
        SwizzleComponent, Type, TypeInner, VectorSize,
    };
    let mut frag = Module::default();
    let f32_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::F32),
        },
        Span::default(),
    );
    let vec2_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Bi,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );
    let vec4_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );

    let mut foo = Function {
        name: Some("foo".into()),
        result: Some(FunctionResult {
            ty: vec2_ty,
            binding: None,
        }),
        ..Default::default()
    };
    let foo_zero = foo
        .expressions
        .append(Expression::ZeroValue(vec2_ty), Span::default());
    foo.body = Block::from_vec(vec![Statement::Return {
        value: Some(foo_zero),
    }]);
    let foo_h = frag.functions.append(foo, Span::default());

    let mut f = Function::default();
    let v = f.local_variables.append(
        LocalVariable {
            name: Some("v".into()),
            ty: vec2_ty,
            init: None,
        },
        Span::default(),
    );
    let ptr_v = f
        .expressions
        .append(Expression::LocalVariable(v), Span::default());
    let ptr_vx = f.expressions.append(
        Expression::AccessIndex {
            base: ptr_v,
            index: 0,
        },
        Span::default(),
    );
    let ptr_vy = f.expressions.append(
        Expression::AccessIndex {
            base: ptr_v,
            index: 1,
        },
        Span::default(),
    );
    let call_res = f
        .expressions
        .append(Expression::CallResult(foo_h), Span::default());
    let swiz = f.expressions.append(
        Expression::Swizzle {
            size: VectorSize::Bi,
            vector: call_res,
            pattern: [
                SwizzleComponent::Y,
                SwizzleComponent::X,
                SwizzleComponent::X,
                SwizzleComponent::X,
            ],
        },
        Span::default(),
    );
    let one = f
        .expressions
        .append(Expression::Literal(Literal::F32(1.0)), Span::default());
    let half = f
        .expressions
        .append(Expression::Literal(Literal::F32(0.5)), Span::default());
    let load_v = f
        .expressions
        .append(Expression::Load { pointer: ptr_v }, Span::default());
    let dot_v = f.expressions.append(
        Expression::Math {
            fun: MathFunction::Dot,
            arg: load_v,
            arg1: Some(load_v),
            arg2: None,
            arg3: None,
        },
        Span::default(),
    );
    let cond = f.expressions.append(
        Expression::Binary {
            op: BinaryOperator::Less,
            left: dot_v,
            right: half,
        },
        Span::default(),
    );
    let fzero = f
        .expressions
        .append(Expression::ZeroValue(vec4_ty), Span::default());
    let _ = f32_ty;
    f.result = Some(FunctionResult {
        ty: vec4_ty,
        binding: Some(Binding::Location {
            location: 0,
            interpolation: None,
            sampling: None,
            blend_src: None,
            per_primitive: false,
        }),
    });
    f.body = Block::from_vec(vec![
        Statement::Emit(Range::new_from_bounds(ptr_vx, ptr_vy)),
        Statement::Call {
            function: foo_h,
            arguments: vec![],
            result: Some(call_res),
        },
        Statement::Emit(Range::new_from_bounds(swiz, swiz)),
        Statement::Store {
            pointer: ptr_v,
            value: swiz,
        },
        Statement::Store {
            pointer: ptr_vx,
            value: one,
        },
        Statement::Store {
            pointer: ptr_vy,
            value: one,
        },
        Statement::Emit(Range::new_from_bounds(load_v, cond)),
        Statement::If {
            condition: cond,
            accept: Block::from_vec(vec![Statement::Kill]),
            reject: Block::new(),
        },
        Statement::Return { value: Some(fzero) },
    ]);
    frag.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Fragment,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: f,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });

    assert_valid_ir(&frag);
    let built = build_depth_prepass(&minimal_vertex_module(), &frag)
        .expect("vec2 overwritten swizzled call must slice and compact cleanly");
    assert!(
        built.prepass_fragment.functions.is_empty(),
        "dead foo() call should be dropped and compacted out"
    );
    emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
}

#[test]
fn value_pointer_helper_param_preserves_kill_write() {
    // Round 2 regression: helper taking a Naga `TypeInner::ValuePointer` scalar argument that
    // writes `alpha = 1.0` before `if (alpha < 0.5) discard;` must be kept in the slice.
    use naga::{
        AddressSpace, BinaryOperator, Binding, Block, EntryPoint, Expression, Function,
        FunctionArgument, FunctionResult, Literal, LocalVariable, Module, Range, Scalar,
        ShaderStage, Span, Statement, Type, TypeInner, VectorSize,
    };
    let mut frag = Module::default();
    let f32_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::F32),
        },
        Span::default(),
    );
    let vptr_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::ValuePointer {
                size: None,
                scalar: Scalar::F32,
                space: AddressSpace::Function,
            },
        },
        Span::default(),
    );
    let vec4_ty = frag.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        Span::default(),
    );

    let mut helper = Function {
        name: Some("set_alpha".into()),
        arguments: vec![FunctionArgument {
            name: Some("p".into()),
            ty: vptr_ty,
            binding: None,
        }],
        ..Default::default()
    };
    let arg_p = helper
        .expressions
        .append(Expression::FunctionArgument(0), Span::default());
    let one = helper
        .expressions
        .append(Expression::Literal(Literal::F32(1.0)), Span::default());
    helper.body = Block::from_vec(vec![Statement::Store {
        pointer: arg_p,
        value: one,
    }]);
    let helper_h = frag.functions.append(helper, Span::default());

    let mut f = Function::default();
    let alpha = f.local_variables.append(
        LocalVariable {
            name: Some("alpha".into()),
            ty: f32_ty,
            init: None,
        },
        Span::default(),
    );
    let ptr_a = f
        .expressions
        .append(Expression::LocalVariable(alpha), Span::default());
    let zero = f
        .expressions
        .append(Expression::Literal(Literal::F32(0.0)), Span::default());
    let half = f
        .expressions
        .append(Expression::Literal(Literal::F32(0.5)), Span::default());
    let load_a = f
        .expressions
        .append(Expression::Load { pointer: ptr_a }, Span::default());
    let cond = f.expressions.append(
        Expression::Binary {
            op: BinaryOperator::Less,
            left: load_a,
            right: half,
        },
        Span::default(),
    );
    let fzero = f
        .expressions
        .append(Expression::ZeroValue(vec4_ty), Span::default());
    f.result = Some(FunctionResult {
        ty: vec4_ty,
        binding: Some(Binding::Location {
            location: 0,
            interpolation: None,
            sampling: None,
            blend_src: None,
            per_primitive: false,
        }),
    });
    f.body = Block::from_vec(vec![
        Statement::Store {
            pointer: ptr_a,
            value: zero,
        },
        Statement::Call {
            function: helper_h,
            arguments: vec![ptr_a],
            result: None,
        },
        Statement::Emit(Range::new_from_bounds(load_a, cond)),
        Statement::If {
            condition: cond,
            accept: Block::from_vec(vec![Statement::Kill]),
            reject: Block::new(),
        },
        Statement::Return { value: Some(fzero) },
    ]);
    frag.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Fragment,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: f,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });

    assert_valid_ir(&frag);
    let built = build_depth_prepass(&minimal_vertex_module(), &frag).expect("valid");
    assert_eq!(
        built.prepass_fragment.functions.len(),
        1,
        "ValuePointer helper writing kill-checked alpha must be preserved"
    );
    emit_msl(&built.prepass_fragment, (2, 4)).expect("prepass MSL");
}

fn assert_valid_ir(module: &naga::Module) {
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(module)
        .expect("raw Naga test fixture must be valid IR");
}

fn push_frag_ep(frag: &mut naga::Module, mut f: naga::Function, vec4_ty: naga::Handle<naga::Type>) {
    use naga::{Binding, EntryPoint, FunctionResult, ShaderStage};
    f.result = Some(FunctionResult {
        ty: vec4_ty,
        binding: Some(Binding::Location {
            location: 0,
            interpolation: None,
            sampling: None,
            blend_src: None,
            per_primitive: false,
        }),
    });
    frag.entry_points.push(EntryPoint {
        name: "main".into(),
        stage: ShaderStage::Fragment,
        early_depth_test: None,
        workgroup_size: [0; 3],
        workgroup_size_overrides: None,
        function: f,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });
}

#[test]
fn large_empty_switch_and_deep_helper_chain_respect_budget() {
    // Round 2 & 3 regressions: valid Naga IR fixtures proving budget/depth caps fail closed on
    // (1) large empty switches with many live locals, (2) leaf-to-root deep helper call chains,
    // (3) summary map blowup across many callers, and (4) many global stores with many live locals.
    use naga::{
        AddressSpace, ArraySize, BinaryOperator, Block, Expression, Function, GlobalVariable,
        Literal, LocalVariable, Module, Range, Scalar, Span, Statement, SwitchCase, SwitchValue,
        Type, TypeInner, VectorSize,
    };
    let vert = minimal_vertex_module();
    assert_valid_ir(&vert);

    let add_types = |m: &mut Module| {
        let i32_ty = m.types.insert(
            Type {
                name: None,
                inner: TypeInner::Scalar(Scalar::I32),
            },
            Span::default(),
        );
        let vec4_ty = m.types.insert(
            Type {
                name: None,
                inner: TypeInner::Vector {
                    size: VectorSize::Quad,
                    scalar: Scalar::F32,
                },
            },
            Span::default(),
        );
        (i32_ty, vec4_ty)
    };

    // 1. Large empty switch with 256 live locals (valid IR: pointers created before Emit range).
    let make_switch_mod = |num_cases: i32| {
        let mut frag = Module::default();
        let (i32_ty, vec4_ty) = add_types(&mut frag);
        let mut f = Function::default();
        let zero_i = f
            .expressions
            .append(Expression::Literal(Literal::I32(0)), Span::default());
        let mut stmts = Vec::new();
        let mut ptrs = Vec::with_capacity(256);
        for idx in 0..256 {
            let lv = f.local_variables.append(
                LocalVariable {
                    name: Some(format!("v{idx}")),
                    ty: i32_ty,
                    init: None,
                },
                Span::default(),
            );
            let ptr = f
                .expressions
                .append(Expression::LocalVariable(lv), Span::default());
            stmts.push(Statement::Store {
                pointer: ptr,
                value: zero_i,
            });
            ptrs.push(ptr);
        }
        let mut sum = zero_i;
        let mut emit_start = None;
        for ptr in ptrs {
            let ld = f
                .expressions
                .append(Expression::Load { pointer: ptr }, Span::default());
            let add = f.expressions.append(
                Expression::Binary {
                    op: BinaryOperator::Add,
                    left: sum,
                    right: ld,
                },
                Span::default(),
            );
            emit_start.get_or_insert(ld);
            sum = add;
        }
        let cond = f.expressions.append(
            Expression::Binary {
                op: BinaryOperator::Less,
                left: sum,
                right: zero_i,
            },
            Span::default(),
        );
        let mut cases: Vec<SwitchCase> = (0..num_cases)
            .map(|c| SwitchCase {
                value: SwitchValue::I32(c),
                body: Block::new(),
                fall_through: false,
            })
            .collect();
        cases.push(SwitchCase {
            value: SwitchValue::Default,
            body: Block::new(),
            fall_through: false,
        });
        stmts.push(Statement::Switch {
            selector: zero_i,
            cases,
        });
        stmts.push(Statement::Emit(Range::new_from_bounds(
            emit_start.unwrap(),
            cond,
        )));
        stmts.push(Statement::If {
            condition: cond,
            accept: Block::from_vec(vec![Statement::Kill]),
            reject: Block::new(),
        });
        let fzero = f
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        stmts.push(Statement::Return { value: Some(fzero) });
        f.body = Block::from_vec(stmts);
        push_frag_ep(&mut frag, f, vec4_ty);
        assert_valid_ir(&frag);
        frag
    };
    assert!(build_depth_prepass(&vert, &make_switch_mod(2)).is_some());
    let start = std::time::Instant::now();
    assert!(
        build_depth_prepass(&vert, &make_switch_mod(2_000)).is_none(),
        "large empty switch with 256 live roots must fail closed via budget"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(2));

    // 2. 160-deep helper chain called leaf-to-root from `main` (bypasses naive DFS depth).
    {
        let mut frag = Module::default();
        let (_, vec4_ty) = add_types(&mut frag);
        let mut leaf = Function {
            name: Some("leaf".into()),
            ..Default::default()
        };
        leaf.body = Block::from_vec(vec![Statement::Kill]);
        let mut chain = vec![frag.functions.append(leaf, Span::default())];
        for i in 0..160 {
            let mut h = Function {
                name: Some(format!("h{i}")),
                ..Default::default()
            };
            h.body = Block::from_vec(vec![Statement::Call {
                function: *chain.last().unwrap(),
                arguments: vec![],
                result: None,
            }]);
            chain.push(frag.functions.append(h, Span::default()));
        }
        let mut f = Function::default();
        let fzero = f
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        let mut stmts: Vec<Statement> = chain
            .iter()
            .map(|&fh| Statement::Call {
                function: fh,
                arguments: vec![],
                result: None,
            })
            .collect();
        stmts.push(Statement::Return { value: Some(fzero) });
        f.body = Block::from_vec(stmts);
        push_frag_ep(&mut frag, f, vec4_ty);
        assert_valid_ir(&frag);
        assert!(
            build_depth_prepass(&vert, &frag).is_none(),
            "leaf-to-root deep call chain must fail closed via bottom-up height check"
        );
    }

    // 3. Summary map blowup independent of `slice_function` budget: binary helper tree whose root
    // takes a dummy value argument so `main` never recursively slices tree nodes (`main` itself
    // uses only ~265 analysis steps, isolating `MAX_SUMMARY_BUDGET`).
    let make_summary_mod = |levels: usize| {
        let mut frag = Module::default();
        let (i32_ty, vec4_ty) = add_types(&mut frag);
        let arr_ty = frag.types.insert(
            Type {
                name: None,
                inner: TypeInner::Array {
                    base: i32_ty,
                    size: ArraySize::Constant(std::num::NonZeroU32::new(256).unwrap()),
                    stride: 4,
                },
            },
            Span::default(),
        );
        let gv = frag.global_variables.append(
            GlobalVariable {
                name: Some("arr".into()),
                space: AddressSpace::Private,
                binding: None,
                ty: arr_ty,
                init: None,
                memory_decorations: naga::MemoryDecorations::empty(),
            },
            Span::default(),
        );
        let mut reader = Function {
            name: Some("reader".into()),
            ..Default::default()
        };
        let gp = reader
            .expressions
            .append(Expression::GlobalVariable(gv), Span::default());
        let zero_i = reader
            .expressions
            .append(Expression::Literal(Literal::I32(0)), Span::default());
        let mut sum = zero_i;
        let mut e0 = None;
        for idx in 0..256u32 {
            let elem = reader.expressions.append(
                Expression::AccessIndex {
                    base: gp,
                    index: idx,
                },
                Span::default(),
            );
            let ld = reader
                .expressions
                .append(Expression::Load { pointer: elem }, Span::default());
            let add = reader.expressions.append(
                Expression::Binary {
                    op: BinaryOperator::Add,
                    left: sum,
                    right: ld,
                },
                Span::default(),
            );
            e0.get_or_insert(elem);
            sum = add;
        }
        let cond = reader.expressions.append(
            Expression::Binary {
                op: BinaryOperator::Less,
                left: sum,
                right: zero_i,
            },
            Span::default(),
        );
        reader.body = Block::from_vec(vec![
            Statement::Emit(Range::new_from_bounds(e0.unwrap(), cond)),
            Statement::If {
                condition: cond,
                accept: Block::from_vec(vec![Statement::Kill]),
                reject: Block::new(),
            },
        ]);
        let reader_h = frag.functions.append(reader, Span::default());
        let mut layer: Vec<_> = (0..(1usize << levels))
            .map(|c| {
                let mut w = Function {
                    name: Some(format!("leaf_{c}")),
                    ..Default::default()
                };
                w.body = Block::from_vec(vec![Statement::Call {
                    function: reader_h,
                    arguments: vec![],
                    result: None,
                }]);
                frag.functions.append(w, Span::default())
            })
            .collect();
        for lvl in 0..levels {
            let mut next = Vec::with_capacity(layer.len() / 2);
            for (i, pair) in layer.as_chunks::<2>().0.iter().enumerate() {
                let mut p = Function {
                    name: Some(format!("node_{lvl}_{i}")),
                    ..Default::default()
                };
                p.body = Block::from_vec(vec![
                    Statement::Call {
                        function: pair[0],
                        arguments: vec![],
                        result: None,
                    },
                    Statement::Call {
                        function: pair[1],
                        arguments: vec![],
                        result: None,
                    },
                ]);
                next.push(frag.functions.append(p, Span::default()));
            }
            layer = next;
        }
        let mut root_wrap = Function {
            name: Some("tree_root".into()),
            arguments: vec![naga::FunctionArgument {
                name: Some("tag".into()),
                ty: i32_ty,
                binding: None,
            }],
            ..Default::default()
        };
        root_wrap.body = Block::from_vec(vec![Statement::Call {
            function: layer[0],
            arguments: vec![],
            result: None,
        }]);
        let root_h = frag.functions.append(root_wrap, Span::default());
        let mut f = Function::default();
        let zero_arg = f
            .expressions
            .append(Expression::Literal(Literal::I32(0)), Span::default());
        let fzero = f
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        f.body = Block::from_vec(vec![
            Statement::Call {
                function: root_h,
                arguments: vec![zero_arg],
                result: None,
            },
            Statement::Return { value: Some(fzero) },
        ]);
        push_frag_ep(&mut frag, f, vec4_ty);
        assert_valid_ir(&frag);
        frag
    };
    assert!(build_depth_prepass(&vert, &make_summary_mod(6)).is_some());
    assert!(
        build_depth_prepass(&vert, &make_summary_mod(9)).is_none(),
        "binary-tree summary map blowup must fail closed via summary budget"
    );

    // 4. Quadratic global-store scan: 256 live locals + 1,000 irrelevant global stores.
    let make_gstore_mod = |stores: usize| {
        let mut frag = Module::default();
        let (i32_ty, vec4_ty) = add_types(&mut frag);
        let gv = frag.global_variables.append(
            GlobalVariable {
                name: Some("g".into()),
                space: AddressSpace::Private,
                binding: None,
                ty: i32_ty,
                init: None,
                memory_decorations: naga::MemoryDecorations::empty(),
            },
            Span::default(),
        );
        let mut f = Function::default();
        let zero_i = f
            .expressions
            .append(Expression::Literal(Literal::I32(0)), Span::default());
        let gp = f
            .expressions
            .append(Expression::GlobalVariable(gv), Span::default());
        let mut stmts = Vec::new();
        let mut ptrs = Vec::with_capacity(256);
        for idx in 0..256 {
            let lv = f.local_variables.append(
                LocalVariable {
                    name: Some(format!("l{idx}")),
                    ty: i32_ty,
                    init: None,
                },
                Span::default(),
            );
            let ptr = f
                .expressions
                .append(Expression::LocalVariable(lv), Span::default());
            stmts.push(Statement::Store {
                pointer: ptr,
                value: zero_i,
            });
            ptrs.push(ptr);
        }
        for _ in 0..stores {
            stmts.push(Statement::Store {
                pointer: gp,
                value: zero_i,
            });
        }
        let mut sum = zero_i;
        let mut e0 = None;
        for ptr in ptrs {
            let ld = f
                .expressions
                .append(Expression::Load { pointer: ptr }, Span::default());
            let add = f.expressions.append(
                Expression::Binary {
                    op: BinaryOperator::Add,
                    left: sum,
                    right: ld,
                },
                Span::default(),
            );
            e0.get_or_insert(ld);
            sum = add;
        }
        let cond = f.expressions.append(
            Expression::Binary {
                op: BinaryOperator::Less,
                left: sum,
                right: zero_i,
            },
            Span::default(),
        );
        stmts.push(Statement::Emit(Range::new_from_bounds(e0.unwrap(), cond)));
        stmts.push(Statement::If {
            condition: cond,
            accept: Block::from_vec(vec![Statement::Kill]),
            reject: Block::new(),
        });
        let fzero = f
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        stmts.push(Statement::Return { value: Some(fzero) });
        f.body = Block::from_vec(stmts);
        push_frag_ep(&mut frag, f, vec4_ty);
        assert_valid_ir(&frag);
        frag
    };
    assert!(build_depth_prepass(&vert, &make_gstore_mod(2)).is_some());
    assert!(
        build_depth_prepass(&vert, &make_gstore_mod(1_000)).is_none(),
        "many irrelevant global stores with 256 live locals must fail closed via budget"
    );

    // 5. Module-wide shared analysis budget across many helpers each containing nested switches
    // (each individual helper is well under `MAX_ANALYSIS_STEPS`, but 20 helpers together exceed it).
    let make_multi_helper_mod = |helpers: usize| {
        let mut frag = Module::default();
        let (_, vec4_ty) = add_types(&mut frag);
        let mut calls = Vec::with_capacity(helpers + 1);
        for h in 0..helpers {
            let mut f = Function {
                name: Some(format!("sw{h}")),
                ..Default::default()
            };
            let zero_i = f
                .expressions
                .append(Expression::Literal(Literal::I32(0)), Span::default());
            let mut body = Block::from_vec(vec![Statement::Kill]);
            for _ in 0..12 {
                body = Block::from_vec(vec![Statement::Switch {
                    selector: zero_i,
                    cases: vec![
                        SwitchCase {
                            value: SwitchValue::I32(0),
                            body,
                            fall_through: false,
                        },
                        SwitchCase {
                            value: SwitchValue::Default,
                            body: Block::new(),
                            fall_through: false,
                        },
                    ],
                }]);
            }
            f.body = body;
            let fh = frag.functions.append(f, Span::default());
            calls.push(Statement::Call {
                function: fh,
                arguments: vec![],
                result: None,
            });
        }
        let mut ep = Function::default();
        let fzero = ep
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        calls.push(Statement::Return { value: Some(fzero) });
        ep.body = Block::from_vec(calls);
        push_frag_ep(&mut frag, ep, vec4_ty);
        assert_valid_ir(&frag);
        frag
    };
    assert!(build_depth_prepass(&vert, &make_multi_helper_mod(1)).is_some());
    assert!(
        build_depth_prepass(&vert, &make_multi_helper_mod(20)).is_none(),
        "many single-caller helpers with nested switches must share one module analysis budget"
    );
}

#[test]
fn rejects_subgroup_builtin_fragment_inputs() {
    // Round 6 regression: `BuiltIn::SubgroupInvocationId` (direct argument or struct member)
    // can assign different lanes between pre-pass and shaded draws, so it must be rejected.
    use naga::{
        BinaryOperator, Binding, Block, BuiltIn, Expression, Function, FunctionArgument, Literal,
        Module, Range, Scalar, Span, Statement, StructMember, Type, TypeInner, VectorSize,
    };
    let vert = minimal_vertex_module();
    assert_valid_ir(&vert);

    for in_struct in [false, true] {
        let mut frag = Module::default();
        let u32_ty = frag.types.insert(
            Type {
                name: None,
                inner: TypeInner::Scalar(Scalar::U32),
            },
            Span::default(),
        );
        let vec4_ty = frag.types.insert(
            Type {
                name: None,
                inner: TypeInner::Vector {
                    size: VectorSize::Quad,
                    scalar: Scalar::F32,
                },
            },
            Span::default(),
        );
        let (arg_ty, arg_binding) = if in_struct {
            let st_ty = frag.types.insert(
                Type {
                    name: Some("SgIn".into()),
                    inner: TypeInner::Struct {
                        members: vec![StructMember {
                            name: Some("lane".into()),
                            ty: u32_ty,
                            binding: Some(Binding::BuiltIn(BuiltIn::SubgroupInvocationId)),
                            offset: 0,
                        }],
                        span: 4,
                    },
                },
                Span::default(),
            );
            (st_ty, None)
        } else {
            (
                u32_ty,
                Some(Binding::BuiltIn(BuiltIn::SubgroupInvocationId)),
            )
        };
        let mut f = Function {
            arguments: vec![FunctionArgument {
                name: Some("sg".into()),
                ty: arg_ty,
                binding: arg_binding,
            }],
            ..Default::default()
        };
        let arg = f
            .expressions
            .append(Expression::FunctionArgument(0), Span::default());
        let four = f
            .expressions
            .append(Expression::Literal(Literal::U32(4)), Span::default());
        let zero_u = f
            .expressions
            .append(Expression::Literal(Literal::U32(0)), Span::default());
        let lane = if in_struct {
            f.expressions.append(
                Expression::AccessIndex {
                    base: arg,
                    index: 0,
                },
                Span::default(),
            )
        } else {
            arg
        };
        let masked = f.expressions.append(
            Expression::Binary {
                op: BinaryOperator::And,
                left: lane,
                right: four,
            },
            Span::default(),
        );
        let cond = f.expressions.append(
            Expression::Binary {
                op: BinaryOperator::NotEqual,
                left: masked,
                right: zero_u,
            },
            Span::default(),
        );
        let fzero = f
            .expressions
            .append(Expression::ZeroValue(vec4_ty), Span::default());
        let emit_start = if in_struct { lane } else { masked };
        f.body = Block::from_vec(vec![
            Statement::Emit(Range::new_from_bounds(emit_start, cond)),
            Statement::If {
                condition: cond,
                accept: Block::from_vec(vec![Statement::Kill]),
                reject: Block::new(),
            },
            Statement::Return { value: Some(fzero) },
        ]);
        push_frag_ep(&mut frag, f, vec4_ty);
        assert_valid_ir(&frag);
        assert!(
            build_depth_prepass(&vert, &frag).is_none(),
            "subgroup input built-in must be rejected (in_struct={in_struct})"
        );
    }
}
