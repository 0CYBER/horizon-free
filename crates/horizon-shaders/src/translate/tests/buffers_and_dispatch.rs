/// Outputs with `component` qualifiers share one location (GLSL 4.60, 4.4.2): one target
/// at that location. The shapes glslangValidator rejects stay errors.
#[test]
fn outputs_sharing_a_location_by_component_are_one_target() {
    let fsh = "#version 440\nlayout(location = 0, component = 0) out float r;\n\
                   layout(location = 0, component = 1) out vec3 gba;\n\
                   layout(location = 1, component = 1) out uvec3 words;\n\
                   void main() { r = 0.0; gba = vec3(1.0, 0.0, 1.0); words = uvec3(1u); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(p.interface.outputs, [0, 1]);
    let result = p.fragment.entry_points[0].function.result.as_ref().unwrap();
    let naga::TypeInner::Struct { members, .. } = &p.fragment.types[result.ty].inner else {
        panic!("two outputs are a struct");
    };
    let targets: Vec<_> = members
        .iter()
        .map(|m| (m.binding.clone(), p.fragment.types[m.ty].inner.clone()))
        .collect();
    assert_eq!(targets.len(), 2, "{targets:?}");
    for (location, scalar) in [(0, naga::Scalar::F32), (1, naga::Scalar::U32)] {
        assert!(
            targets.iter().any(|(binding, ty)| matches!(
                binding,
                Some(naga::Binding::Location { location: l, .. }) if *l == location
            ) && *ty
                == naga::TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar
                }),
            "{targets:?}"
        );
    }
    for (outputs, name) in [
        (
            "layout(location = 0) out vec2 a; layout(location = 0, component = 1) out float b;",
            "b",
        ),
        (
            "layout(location = 0) out uint a; layout(location = 0, component = 1) out vec3 b;",
            "b",
        ),
        ("layout(location = 0, component = 2) out vec3 a;", "a"),
    ] {
        let fsh = format!("#version 440\n{outputs}\nvoid main() {{}}\n");
        let errors = program(
            &[("composite.vsh", VSH_120), ("composite.fsh", &fsh)],
            Target::Buffers,
        )
        .err()
        .unwrap_or_else(|| panic!("{outputs} translated"));
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains(&format!("`{name}`"))),
            "{outputs}: {errors:?}"
        );
    }
}

#[test]
fn narrow_outputs_widen_and_inverse_is_ours() {
    let fsh = "#version 400\nlayout(location = 0) out vec3 color;\nlayout(location = 1) out float depth;\n\
                   uniform mat4 gbufferProjection;\nuniform mat3 m3;\n\
                   void main() { color = (inverse(gbufferProjection) * vec4(1.0)).xyz * inverse(m3)[0]; depth = 0.5; }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let outputs: Vec<_> = p.fragment.entry_points[0]
        .function
        .result
        .iter()
        .flat_map(|r| match &p.fragment.types[r.ty].inner {
            naga::TypeInner::Struct { members, .. } => {
                members.iter().map(|m| m.ty).collect::<Vec<_>>()
            }
            _ => vec![r.ty],
        })
        .map(|ty| p.fragment.types[ty].inner.clone())
        .collect();
    assert!(
        outputs.iter().all(|t| matches!(
            t,
            naga::TypeInner::Vector {
                size: naga::VectorSize::Quad,
                ..
            }
        )),
        "{outputs:?}"
    );
    assert!(p.fragment.functions.iter().all(|(_, f)| {
        f.expressions.iter().all(|(_, e)| {
            !matches!(
                e,
                naga::Expression::Math {
                    fun: naga::MathFunction::Inverse,
                    ..
                }
            )
        })
    }));
}

/// A `shared` variable whose struct type has no name (GLSL 4.60, 4.1.8), as compute
/// programs keep their work group's tiles.
#[test]
fn a_shared_struct_without_a_type_name_compiles() {
    let csh = "#version 460\nlayout(local_size_x = 8, local_size_y = 8) in;\n\
                   shared struct {\n    uint sum;\n    uint tile[gl_WorkGroupSize.x][gl_WorkGroupSize.y];\n} lds;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\nvoid main() {\n    \
                   lds.tile[gl_LocalInvocationID.x][gl_LocalInvocationID.y] = gl_LocalInvocationIndex;\n    \
                   barrier();\n    imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), uvec4(lds.tile[1][1]));\n}\n";
    checked_compute(csh);
}

#[test]
fn buffer_blocks_bind_at_their_binding() {
    let csh = "#version 430\nlayout(local_size_x = 1) in;\n\
                   layout(std430, binding = 2) readonly restrict buffer Lights { uint count; vec4 data[]; } lights;\n\
                   layout(std430, binding = 5) buffer Counts { uint n[]; };\n\
                   void main() { n[0] = 1u; }\n";
    let c = checked_compute(csh);
    assert_eq!(c.interface.buffers, [2, 5]);
    let missing = "#version 430\nlayout(local_size_x = 1) in;\nlayout(std430) buffer B { uint n; };\nvoid main() {}\n";
    let errors = deferred_compute(missing).err().unwrap();
    assert!(errors[0].message.contains("needs a binding"), "{errors:?}");
}

#[test]
fn atomics_on_shared_vector_components_compile() {
    let csh = "#version 430\nlayout(local_size_x = 4) in;\nshared ivec4 sums;\nshared uvec2 lights[8];\n\
                   layout(r32i) uniform iimage2D colorimg5;\nvoid main() {\n    \
                   if (gl_LocalInvocationIndex == 0u) sums = ivec4(0);\n    barrier();\n    \
                   atomicAdd(sums.y, 1);\n    atomicMax(lights[gl_LocalInvocationIndex].x, 2u);\n    \
                   sums += ivec4(1);\n    lights[gl_LocalInvocationIndex] += uvec2(1u);\n    \
                   uvec2 l = lights[gl_LocalInvocationIndex];\n    barrier();\n    \
                   imageStore(colorimg5, ivec2(0), ivec4(sums.y + int(lights[1].x + l.y)));\n}\n";
    checked_compute(csh);
}

/// The std430 offsets of the members of the buffer block at `binding`, by the names the
/// pack gave them (a split vector's `_hz` dropped, our padding left out), and its size.
fn buffer_layout(module: &naga::Module, binding: u32) -> (Vec<(String, u32)>, u32) {
    let (_, global) = module
        .global_variables
        .iter()
        .find(|(_, g)| g.binding.as_ref().is_some_and(|b| b.binding == binding))
        .expect("the block");
    let ty = &module.types[global.ty];
    let naga::TypeInner::Struct { members, span } = &ty.inner else {
        panic!("{ty:?}");
    };
    let members = members
        .iter()
        .filter_map(|m| {
            let name = m.name.as_deref()?;
            (!name.starts_with("hz_pad_"))
                .then(|| (name.trim_end_matches("_hz").to_owned(), m.offset))
        })
        .collect();
    (members, *span)
}

/// Atomic functions on a component of a buffer block's vector, which GLSL 4.60 8.11 allows
/// (our probe pack's shape, in a composite vertex stage): the program translates, and the
/// block keeps the std430 layout the fragment stage, which uses no atomics, gives it.
#[test]
fn atomics_on_buffer_vector_components_compile_and_keep_the_layout() {
    let block = "layout(std430, binding = 2) restrict buffer probeSums { uint n; uvec2 a; uvec3 c[2]; uint m; uvec2 b; } sums;\n";
    let vsh = format!(
        "#version 430 compatibility\n{block}out vec2 uv;\nvoid main() {{\n    \
             atomicAdd(sums.a.x, 1u);\n    atomicMax(sums.b.y, uint(gl_VertexID));\n    \
             atomicOr(sums.c[gl_VertexID & 1].z, 2u);\n    sums.a += uvec2(1u);\n    \
             uv = vec2(sums.a.y + sums.c[1].x, sums.c.length());\n    gl_Position = ftransform();\n}}\n"
    );
    let fsh = format!(
        "#version 430 compatibility\n{block}in vec2 uv;\nvoid main() {{\n    \
             gl_FragData[0] = vec4(vec2(sums.a), vec2(sums.b)) + uv.x + float(sums.m + sums.c[0].z);\n}}\n"
    );
    let p = program(
        &[("composite.vsh", &vsh), ("composite.fsh", &fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let expected: Vec<(String, u32)> = [("n", 0), ("a", 8), ("c", 16), ("m", 48), ("b", 56)]
        .map(|(n, o)| (n.to_owned(), o))
        .into();
    assert_eq!(buffer_layout(&p.fragment, 2), (expected.clone(), 64));
    assert_eq!(buffer_layout(&p.vertex, 2), (expected, 64));
}

/// `.length()` of a runtime-sized array in a named buffer block translates: naga's validator
/// refused the load its frontend makes there.
#[test]
fn the_length_of_a_named_blocks_runtime_array_translates() {
    let csh = "#version 430\nlayout(local_size_x = 1) in;\n\
                   struct Point { vec4 at; };\n\
                   layout(std430, binding = 1) buffer Points { int n; Point p[]; } points;\n\
                   layout(std430, binding = 2) buffer Counts { float f[]; } counts;\n\
                   void main() {\n    int n = points.p.length();\n    \
                   counts.f[0] = float(n + counts.f.length());\n}\n";
    checked_compute(csh);
}

/// A block without an instance name: its member is named alone.
#[test]
fn atomics_on_vector_components_of_an_unnamed_buffer_block_compile() {
    let csh = "#version 430\nlayout(local_size_x = 4) in;\n\
                   layout(std430, binding = 1) buffer Counts { ivec4 counts; };\n\
                   void main() {\n    atomicAdd(counts.w, 1);\n    ivec4 c = counts;\n    counts = c + 1;\n}\n";
    checked_compute(csh);
}

/// Atomic functions on a component of a shared vector, whatever its declaration: alone, in a
/// declaration of several names, a member of a shared struct (with whole-vector stores and
/// reads, or atomics only). The forms of #9085's probe; glslang accepts all of them.
#[test]
fn atomics_on_shared_vector_components_compile_in_lists_and_structs() {
    let forms = [
        (
            "shared ivec3 mn;\nshared ivec3 mx;\n",
            "atomicMin(mn.x, i);\n    atomicMax(mx.x, i);",
        ),
        (
            "shared ivec3 mn, mx;\n",
            "atomicMin(mn.x, i);\n    atomicMax(mx.x, i);",
        ),
        (
            "shared struct { ivec3 mn; uint other; } sh;\n",
            "if (i == 0) sh.mn = ivec3(1000);\n    barrier();\n    atomicMin(sh.mn.x, i);\n    \
                 barrier();\n    ivec3 r = sh.mn;\n    sh.other = uint(r.x);",
        ),
        (
            "shared struct { ivec3 mn; uint other; } sh;\n",
            "atomicMin(sh.mn.x, i);",
        ),
    ];
    for (decl, body) in forms {
        let csh = format!(
            "#version 460 core\nlayout(local_size_x = 8) in;\n{decl}void main() {{\n    \
                 int i = int(gl_LocalInvocationIndex);\n    {body}\n}}\n"
        );
        let p = deferred_compute(&csh).unwrap_or_else(|e| panic!("{csh}\n{e:?}"));
        // The struct keeps its other member; the vector's components are atomic.
        if decl.contains("struct") {
            let (_, sh) = p
                .module
                .global_variables
                .iter()
                .find(|(_, g)| g.space == naga::AddressSpace::WorkGroup)
                .expect("the shared struct");
            let naga::TypeInner::Struct { members, .. } = &p.module.types[sh.ty].inner else {
                panic!("{:?}", p.module.types[sh.ty]);
            };
            let inner = |m: &naga::StructMember| p.module.types[m.ty].inner.clone();
            let [mn, other] = &members[..] else {
                panic!("{members:?}")
            };
            let naga::TypeInner::Array { base, size, .. } = inner(mn) else {
                panic!("{mn:?}")
            };
            assert_eq!(size, naga::ArraySize::Constant(3.try_into().unwrap()));
            assert!(matches!(
                p.module.types[base].inner,
                naga::TypeInner::Atomic(naga::Scalar::I32)
            ));
            assert!(matches!(
                inner(other),
                naga::TypeInner::Scalar(naga::Scalar::U32)
            ));
        }
    }
}

/// A stage's `#version` may come from a header it includes: the program is that version
/// (`shared` is a keyword in GLSL 4.30, not a name to rename).
#[test]
fn the_version_may_come_from_an_included_header() {
    let csh = "#include \"/prelude/core.glsl\"\nlayout(local_size_x = 4) in;\n\
                   shared uint counts[4];\nlayout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() {\n    counts[gl_LocalInvocationIndex] = 1u;\n    barrier();\n    \
                   imageStore(colorimg4, ivec2(0), uvec4(counts[1]));\n}\n";
    let pack = Pack::from_zip_bytes(
        "P.zip",
        zip(&[
            ("shaders/deferred_a.csh", csh),
            ("shaders/prelude/core.glsl", "#version 460 core\n"),
        ]),
    )
    .unwrap();
    let pp = preprocess(&pack, "deferred_a.csh", &Macros::standard());
    assert_eq!(pp.version, Some((460, Some("core".into()))));
    translate_compute(&pp).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn work_group_size_is_its_layout() {
    let csh = "#version 430\nlayout(local_size_x = 8, local_size_y = 4) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\nvoid main() {\n    \
                   imageStore(colorimg4, ivec2(gl_WorkGroupSize.xy), uvec4(gl_WorkGroupSize.z));\n}\n";
    let c = checked_compute(csh);
    let main = &c
        .module
        .functions
        .iter()
        .find(|f| f.1.name.as_deref() == Some("hz_main"))
        .unwrap()
        .1;
    assert!(
        main.expressions
            .iter()
            .any(|(_, e)| matches!(e, naga::Expression::Literal(naga::Literal::U32(8))))
    );
    // A constant expression (GLSL 4.60, 4.4) is worked out, also where naga reads it.
    assert_eq!(
        work_group_size(
            "layout(local_size_x = min(gl_MaxComputeWorkGroupSize.x, 256 * 2), local_size_y = (3 + 1) / 2) in;\n\
                 uvec3 s = gl_WorkGroupSize;"
        )
        .as_deref(),
        Ok("layout(local_size_x = 512, local_size_y = 2) in;\nuvec3 s = uvec3(512u, 2u, 1u);")
    );
    assert_eq!(
        work_group_size("layout(local_size_x = SIZE) in;\nvoid main() {}"),
        Err("`local_size_x` is not a size Horizon can work out".into())
    );
    assert!(
        work_group_size("layout(local_size_x = 16) in;\nuvec3 s = gl_WorkGroupSize;")
            .is_ok_and(|c| c.contains("uvec3(16u, 1u, 1u)"))
    );
}

/// A work group size given as a constant expression (GLSL 4.60, 4.4 and 4.4.1), kept within
/// the implementation's: the program compiles with its value.
#[test]
fn quad_swaps_translate() {
    let csh = "#version 460\n#extension GL_KHR_shader_subgroup_quad : enable\n\
                   layout(local_size_x = 64) in;\n\
                   layout(rgba16f) writeonly uniform image2D colorimg4;\n\
                   void main() { vec4 v = vec4(gl_LocalInvocationID.x);\n\
                   v = subgroupQuadSwapHorizontal(v) + subgroupQuadSwapVertical(v) \
                   + subgroupQuadSwapDiagonal(v);\n\
                   imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), v); }\n";
    let c = checked_compute(csh);
    let mut swaps = Vec::new();
    let m = &c.module;
    let functions = m.functions.iter().map(|(_, f)| f);
    for f in functions.chain([&m.entry_points[0].function]) {
        for (statement, _) in f.body.span_iter() {
            if let naga::Statement::SubgroupGather {
                mode: naga::GatherMode::QuadSwap(direction),
                ..
            } = statement
            {
                swaps.push(*direction);
            }
        }
    }
    assert_eq!(
        swaps,
        [
            naga::Direction::X,
            naga::Direction::Y,
            naga::Direction::Diagonal
        ]
    );
}

#[test]
fn a_work_group_size_may_be_a_constant_expression() {
    let csh = "#version 460\nlayout(local_size_x = min(gl_MaxComputeWorkGroupSize.x, 256), \
                   local_size_y = 1, local_size_z = 1) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() { imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), uvec4(1u)); }\n";
    let c = checked_compute(csh);
    let entry = &c.module.entry_points[0];
    assert_eq!(entry.workgroup_size, [256, 1, 1]);
}

#[test]
fn a_work_group_size_may_reference_named_constants() {
    // Exact snippet from issue #25346.
    let csh = "#version 460\n\
                   const uint TILE = 8u;\n\
                   layout(local_size_x = TILE, local_size_y = TILE) in;\n\
                   layout(std430, binding = 0) buffer Out { uint total; };\n\
                   void main() {\n\
                       atomicAdd(total, gl_LocalInvocationIndex);\n\
                   }\n";
    let c = checked_compute(csh);
    assert_eq!(c.module.entry_points[0].workgroup_size, [8, 8, 1]);

    // Chained constants, bitwise/arithmetic expressions, hex/octal literals, and all three axes.
    let combined = "#version 460\n\
                        const uint BASE = 4u;\n\
                        const uint HALF_X = BASE * 2u, Z_LIM = 010u;\n\
                        layout(local_size_x = min(gl_MaxComputeWorkGroupSize.x, HALF_X << 1), \
                               local_size_y = (0x10 / BASE) | 0u, \
                               local_size_z = min(gl_MaxComputeWorkGroupSize.z, Z_LIM)) in;\n\
                        layout(std430, binding = 0) buffer Out { uint total; };\n\
                        void main() { total = gl_WorkGroupSize.x + gl_WorkGroupSize.y + gl_WorkGroupSize.z; }\n";
    let c = checked_compute(combined);
    assert_eq!(c.module.entry_points[0].workgroup_size, [16, 4, 8]);

    // Named constants referencing `gl_MaxComputeWorkGroupSize` fold cleanly before naga parses.
    let named_max = "#version 460\n\
                         const int MAX_X = gl_MaxComputeWorkGroupSize.x;\n\
                         const int TILE = min(MAX_X, 8);\n\
                         layout(local_size_x = TILE) in;\n\
                         layout(std430, binding = 0) buffer Out { uint total; };\n\
                         void main() { total = uint(TILE); }\n";
    let c = checked_compute(named_max);
    assert_eq!(c.module.entry_points[0].workgroup_size, [8, 1, 1]);

    // Assignments or arguments named `local_size_*` outside `layout(...) in;` are ignored.
    let shadowed = "layout(local_size_x = 1) in;\n\
                        void f(int local_size_x) {}\n\
                        void main() { f(local_size_x = 0x2); uvec3 s = gl_WorkGroupSize; }";
    assert_eq!(
        work_group_size(shadowed).as_deref(),
        Ok("layout(local_size_x = 1) in;\n\
                 void f(int local_size_x) {}\n\
                 void main() { f(local_size_x = 0x2); uvec3 s = uvec3(1u, 1u, 1u); }")
    );

    // 32-bit GLSL integer width and signedness are preserved during folding.
    assert_eq!(
        work_group_size("layout(local_size_x = (~0u >> 30)) in;\nvoid main() {}").as_deref(),
        Ok("layout(local_size_x = 3) in;\nvoid main() {}")
    );
    assert_eq!(
        work_group_size(
            "const uint MASK = ~0u;\nlayout(local_size_x = MASK >> 30) in;\nvoid main() {}"
        )
        .as_deref(),
        Ok("const uint MASK = ~0u;\nlayout(local_size_x = 3) in;\nvoid main() {}")
    );
    assert_eq!(
        work_group_size("layout(local_size_x = (uint(-1) >> 30)) in;\nvoid main() {}").as_deref(),
        Ok("layout(local_size_x = 3) in;\nvoid main() {}")
    );

    // Diamond constant DAG evaluates each named constant once instead of exponentially.
    let mut dag = String::from("const uint C0 = 1u;\n");
    for k in 1..=30 {
        writeln!(
            dag,
            "const uint C{k} = C{} + C{} - C{};",
            k - 1,
            k - 1,
            k - 1
        )
        .unwrap();
    }
    dag.push_str("layout(local_size_x = C30) in;\nvoid main() {}");
    assert!(work_group_size(&dag).is_ok_and(|out| out.contains("layout(local_size_x = 1) in;")));

    // Error cases: negative, zero, signed shift, shift >= 32, non-integer, cyclic, and forward-referenced constants.
    let bad_cases = [
        "const int NEG = -4;\nlayout(local_size_x = NEG) in;\nvoid main() {}",
        "const uint ZERO = 0u;\nlayout(local_size_x = ZERO) in;\nvoid main() {}",
        "const float F = 8.0;\nlayout(local_size_x = F) in;\nvoid main() {}",
        "const int A = B;\nconst int B = A;\nlayout(local_size_x = A) in;\nvoid main() {}",
        "layout(local_size_x = LATER) in;\nconst uint LATER = 8u;\nvoid main() {}",
        "void helper() { const int LOCAL = 8; }\nlayout(local_size_x = LOCAL) in;\nvoid main() {}",
        "layout(local_size_x = ((-1) >> 1)) in;\nvoid main() {}",
        "layout(local_size_x = (1u << 32)) in;\nvoid main() {}",
    ];
    for src in bad_cases {
        assert_eq!(
            work_group_size(src),
            Err("`local_size_x` is not a size Horizon can work out".into()),
            "case: {src}"
        );
    }
}

#[test]
fn forward_referenced_named_constants_in_layout_are_rejected() {
    let err = Err("`local_size_x` is not a size Horizon can work out".into());

    // A named constant whose initializer reads one declared later is a forward reference even
    // though both declarations precede the layout; it must not be folded.
    let via_max = "const int A = min(B, 8);\n\
                       const int B = gl_MaxComputeWorkGroupSize.x;\n\
                       layout(local_size_x = A) in;\n\
                       void main() {}";
    assert_eq!(work_group_size(via_max), err, "case: {via_max}");

    let plain = "const int A = min(B, 8);\n\
                     const int B = 4;\n\
                     layout(local_size_x = A) in;\n\
                     void main() {}";
    assert_eq!(work_group_size(plain), err, "case: {plain}");

    // Backward references between constants still resolve and fold.
    let backward = "const int B = gl_MaxComputeWorkGroupSize.x;\n\
                        const int A = min(B, 8);\n\
                        layout(local_size_x = A) in;\n\
                        void main() {}";
    assert_eq!(
        work_group_size(backward).as_deref(),
        Ok("const int B = 1024;\n\
                const int A = 8;\n\
                layout(local_size_x = 8) in;\n\
                void main() {}")
    );
}

#[test]
fn buffer_block_members_keep_explicit_layout_offsets() {
    // Exact snippet from issue #25346.
    let csh = "#version 460\n\
                   layout(local_size_x = 64) in;\n\
                   layout(std430, binding = 1) buffer Lists {\n\
                       uint count;\n\
                       layout(offset = 1024) uint items[];\n\
                   } lists;\n\
                   void main() {\n\
                       lists.items[gl_GlobalInvocationID.x] = atomicAdd(lists.count, 1u);\n\
                   }\n";
    let c = checked_compute(csh);
    let (members, _) = buffer_layout(&c.module, 1);
    assert_eq!(
        members,
        vec![("count".to_owned(), 0), ("items".to_owned(), 1024)]
    );

    // Multiple offset members, named const offset, combined qualifiers, structs, and no-op offset = cur.
    let complex = "#version 460\n\
                       layout(local_size_x = 1) in;\n\
                       const uint HEADER_END = 64u;\n\
                       struct Header { uint magic; vec3 dir; };\n\
                       layout(std430, binding = 2) buffer Data {\n\
                           layout(offset = 0) Header hdr;\n\
                           layout(offset = 32) uint tag;\n\
                           layout(offset = HEADER_END, align = 16) vec4 values[2];\n\
                           layout(offset = 96) uint tail;\n\
                       } data;\n\
                       void main() {\n\
                           data.tag = data.tail;\n\
                       }\n";
    let c = checked_compute(complex);
    let (members, _) = buffer_layout(&c.module, 2);
    assert_eq!(
        members,
        vec![
            ("hdr".to_owned(), 0),
            ("tag".to_owned(), 32),
            ("values".to_owned(), 64),
            ("tail".to_owned(), 96),
        ]
    );

    // Interoperates with atomic_vectors rewrite and preserves the explicit offset.
    let with_atomics = "#version 460\n\
                            layout(local_size_x = 1) in;\n\
                            layout(std430, binding = 2) buffer Atomics {\n\
                                uint count;\n\
                                layout(offset = 128) uvec2 atomic_pair;\n\
                            } data;\n\
                            void main() {\n\
                                atomicAdd(data.atomic_pair.x, 1u);\n\
                            }\n";
    let c = checked_compute(with_atomics);
    let (members, _) = buffer_layout(&c.module, 2);
    assert_eq!(
        members,
        vec![("count".to_owned(), 0), ("atomic_pair".to_owned(), 128)]
    );

    // std140 buffer block with explicit offsets, plus bool member rewritten after padding.
    let std140 = "#version 460\n\
                      layout(local_size_x = 1) in;\n\
                      layout(std140, binding = 3) buffer Config {\n\
                          uint count;\n\
                          layout(offset = 12) bool enabled;\n\
                          layout(offset = 1024) vec4 table[2];\n\
                      } cfg;\n\
                      void main() {\n\
                          if (cfg.enabled) { cfg.table[0] = vec4(float(cfg.count)); }\n\
                      }\n";
    let c = checked_compute(std140);
    let (members, _) = buffer_layout(&c.module, 3);
    assert_eq!(
        members,
        vec![
            ("count".to_owned(), 0),
            ("enabled".to_owned(), 12),
            ("table".to_owned(), 1024),
        ]
    );

    // std140 struct member without `offset` still gets aligned and padded to 16 bytes in naga.
    let std140_struct = "#version 460\n\
                             layout(local_size_x = 1) in;\n\
                             struct S { uint x; };\n\
                             layout(std140, binding = 4) buffer UniformStruct {\n\
                                 uint a;\n\
                                 S s;\n\
                                 layout(offset = 32) uint b;\n\
                             } us;\n\
                             layout(std140, binding = 5) buffer MultiStruct {\n\
                                 uint a;\n\
                                 S s1, s2;\n\
                                 layout(offset = 48) uint b;\n\
                             } ms;\n\
                             void main() {\n\
                                 ms.b = us.a + us.s.x + us.b + ms.s1.x + ms.s2.x;\n\
                             }\n";
    let c = checked_compute(std140_struct);
    let (members, _) = buffer_layout(&c.module, 4);
    assert_eq!(
        members,
        vec![
            ("a".to_owned(), 0),
            ("s".to_owned(), 16),
            ("b".to_owned(), 32),
        ]
    );
    let (members, _) = buffer_layout(&c.module, 5);
    assert_eq!(
        members,
        vec![
            ("a".to_owned(), 0),
            ("s1".to_owned(), 16),
            ("s2".to_owned(), 32),
            ("b".to_owned(), 48),
        ]
    );

    // Fragment/vertex program path (`translate`) also handles layout(offset = N).
    let vsh = "#version 460\nvoid main() { gl_Position = vec4(0.0); }\n";
    let fsh = "#version 460\n\
                   layout(std430, binding = 1) buffer Out {\n\
                       uint count;\n\
                       layout(offset = 1024) uint items[];\n\
                   } out_buf;\n\
                   layout(location = 0) out vec4 color;\n\
                   void main() { color = vec4(float(out_buf.items[0] + out_buf.count)); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let (members, _) = buffer_layout(&p.fragment, 1);
    assert_eq!(
        members,
        vec![("count".to_owned(), 0), ("items".to_owned(), 1024)]
    );
}

#[test]
fn subgroup_ids_in_a_two_dimensional_work_group() {
    let csh = "#version 460\n#extension GL_KHR_shader_subgroup_basic : enable\n\
                   layout(local_size_x = 32, local_size_y = 16) in;\n\
                   layout(r32ui) uniform uimage2D colorimg4;\n\
                   void main() { imageStore(colorimg4, ivec2(gl_GlobalInvocationID.xy), \
                   uvec4(gl_SubgroupID, gl_SubgroupInvocationID, 0u, 1u)); }\n";
    let c = checked_compute(csh);
    assert_eq!(c.module.entry_points[0].workgroup_size, [32, 16, 1]);
}

#[test]
fn compute_programs_translate() {
    let csh = "#version 430\nlayout(local_size_x = 64) in;\nconst ivec3 workGroups = ivec3(2, 1, 1);\n\
                   layout(rgba16f) writeonly uniform image2D colorimg4;\nuniform sampler2D colortex4;\n\
                   uniform float frameTimeCounter;\nshared vec3 sums[64];\nvoid main() {\n    \
                   uint i = gl_LocalInvocationID.x;\n    sums[i] = texelFetch(colortex4, ivec2(i, 0), 0).rgb * frameTimeCounter;\n    \
                   barrier();\n    if (i == 0u) imageStore(colorimg4, ivec2(0), vec4(sums[0] + subgroupAdd(sums[1]), 1.0));\n}\n";
    let c = checked_compute(csh);
    assert_eq!(c.work_groups, Some([2, 1, 1]));
    assert_eq!(c.work_groups_render, [1.0, 1.0]);
    let render = |decl: &str| {
        let csh = format!("#version 430\nlayout(local_size_x = 8) in;\n{decl}\nvoid main() {{}}\n");
        deferred_compute(&csh)
            .map(|c| c.work_groups_render)
            .map_err(|e| e[0].message.clone())
    };
    assert_eq!(
        render("const vec2 workGroupsRender = vec2(0.5, 0.25);"),
        Ok([0.5, 0.25])
    );
    assert_eq!(
        render("const vec3 workGroupsRender = vec3(0.5, 1.0, 1.0);"),
        Ok([0.5, 1.0])
    );
    assert!(render("const float workGroupsRender = 0.5;").is_err());
    assert_eq!(c.module.entry_points[0].workgroup_size, [64, 1, 1]);
    let i = &c.interface;
    assert_eq!(
        (i.samplers[0].binding, i.images[0].binding),
        (1, 3),
        "{:?}",
        i.images
    );
    assert_eq!(
        (i.images[0].format.as_str(), i.images[0].access.as_str()),
        ("rgba16f", "writeonly")
    );
}

#[test]
fn locals_may_hide_a_sampler() {
    let fsh = "#version 120\nuniform sampler2D specular;\nstruct M { float specular; };\n\
                   float f(float x) { float specular = x * 2.0; return specular; }\n\
                   void main() { M m = M(0.5); gl_FragColor = texture2D(specular, vec2(0.5)) * f(m.specular); }\n";
    program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn errors_point_at_the_pack_file_and_line() {
    let fsh =
        "#version 120\n#include \"/lib/bad.glsl\"\nvoid main() { gl_FragColor = vec4(f()); }\n";
    let bad = "// fine\nfloat f() {\n    return undefinedThing;\n}\n";
    let errors = program(
        &[
            ("composite.vsh", VSH_120),
            ("composite.fsh", fsh),
            ("lib/bad.glsl", bad),
        ],
        Target::Buffers,
    )
    .err()
    .unwrap();
    assert_eq!(
        (errors[0].file.as_str(), errors[0].line),
        ("lib/bad.glsl", 3),
        "{errors:?}"
    );
}

/// Swizzled scalars, GLSL 4.20's (Kappa's weather map: `noise(p).x`).
#[test]
fn scalar_swizzles_translate() {
    let fsh = "#version 430\nout vec4 color;\nfloat noise(vec2 p) { return fract(p.x * 3.1); }\n\
                   void main() {\n    float a = noise(gl_FragCoord.xy * 0.1).x;\n    float s = a.r * 2.0;\n    \
                   vec2 w = s.xx + noise(vec2(a)).ss;\n    color = vec4(w, a, s);\n}\n";
    assert_composite_translates(fsh);
}

/// A float literal with an `f` suffix and no decimal point or exponent (`1f`, `0F`) is taken
/// by GL drivers and shader packs; naga's lexer splits it into an integer and `f`, which
/// broke whole programs (path-tracing Iris packs).
#[test]
fn float_suffixes_without_a_point_translate() {
    let fsh = "#version 330\nout vec4 color;\nvoid main() {\n    \
                   float a = 1f;\n    \
                   vec3 b = vec3(0F, 2.f, 3e0f);\n    \
                   float c = clamp(a, 0f, 1.0f);\n    \
                   int h = 0x1f;\n    \
                   color = vec4(b, c + float(h));\n}\n";
    assert_composite_translates(fsh);
}

/// `x / 0.0` and `sqrt(-1.0)` are GL's infinity and NaN at run time; naga folds them into
/// constants and refuses them (Mellow, Bloop). `texelFetch2D` is GL_EXT_gpu_shader4's name
/// (Bliss).
#[test]
fn infinities_nans_and_old_fetches_translate() {
    let fsh = "#version 330\nuniform sampler2D noisetex;\nout vec4 color;\nvoid main() {\n    \
                   ivec2 t = ivec2(gl_FragCoord.xy);\n    \
                   color = texelFetch2D(noisetex, t, 0) + vec4(-1.0 / 0.0) + vec4(sqrt(-1.0));\n}\n";
    assert_composite_translates(fsh);
}

/// A matrix varying's column written by component, and `uint` with integer literals in
/// `max`, `min` and `clamp` (Kappa, Hysteria).
#[test]
fn matrix_columns_and_unsigned_overloads_translate() {
    let vsh = "#version 330 compatibility\nout mat2x2 uv;\nvoid main() {\n    \
                   uv = mat2x2(gl_MultiTexCoord0.xy, gl_MultiTexCoord1.xy);\n    \
                   uv[1].y = uv[1].y * 0.5;\n    gl_Position = ftransform();\n}\n";
    let fsh = "#version 330\nin mat2x2 uv;\nout vec4 color;\nvoid main() {\n    uint n = 3u;\n    \
                   uint s = max(n, 1);\n    s = min(s, 32) + uint(clamp(n, 0, 7));\n    \
                   color = vec4(uv[0], uv[1]) / float(s);\n}\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    );
    assert!(p.is_ok(), "{:?}", p.err());
}

/// `const`s that call a built-in naga's constant evaluator lacks (`mix`, `smoothstep`...)
/// are evaluated where the program runs: a global by our `main`, a local in place (Bliss).
#[test]
fn constants_naga_cannot_fold_are_evaluated_at_run_time() {
    let fsh = "#version 120\nvarying vec2 texcoord;\nconst vec3 tint = mix(vec3(0.2), vec3(1.0), 0.25);\n\
                   const float edge = smoothstep(0.0, 1.0, 0.5), mid = 0.5;\n\
                   float shade(float x) {\n    const float k = mix(0.5, 1.0, 0.3);\n    return x * k;\n}\n\
                   void main() { gl_FragColor = vec4(tint * shade(texcoord.x) * edge * mid, 1.0); }\n";
    assert_composite_translates(fsh);
}

/// `const` parameters (`const in float x`, which naga's parser refuses) translate.
#[test]
fn const_parameters_translate() {
    let fsh = "#version 120\nvarying vec2 texcoord;\n\
                   float lift(const in float x) { return x * 2.0; }\n\
                   vec2 both(const in vec2 a, const vec2 b, out float c) { c = a.x; return a + b; }\n\
                   float twice(const in float x);\n\
                   float twice(const in float x) { return lift(x); }\n\
                   void main() { float c; vec2 v = both(texcoord, vec2(lift(0.5)), c); \
                   gl_FragColor = vec4(v, twice(c), 1.0); }\n";
    assert_composite_translates(fsh);
}

/// Arrays of arrays nest as GL reads them in every spelling: naga's frontend reverses
/// `T x[A][B]`, `T[A][B]`, struct members and parameters, so `x[2][1]` of a `float[3][2]`
/// would index past the inner array.
#[test]
fn arrays_of_arrays_keep_their_order() {
    let fsh = "#version 330\nout vec4 color;\nfloat m[3][2];\nfloat[2] n[3];\n\
                   struct S { float a[4][2]; };\nfloat f(float x[3][2]) { return x[2][1]; }\n\
                   void main() {\n    float k[3][2];\n    k[2][1] = 1.0;\n    m[2][1] = f(k);\n    \
                   n[2][1] = float[3][2](float[2](1.0, 2.0), float[2](3.0, 4.0), float[2](5.0, 6.0))[2][1];\n    \
                   S s;\n    s.a[3][1] = 2.0;\n    color = vec4(m[2][1], n[2][1], s.a[3][1], 1.0);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap();
    let outer = |name: &str| {
        let (_, g) = (p.fragment.global_variables.iter())
            .find(|(_, g)| g.name.as_deref() == Some(name))
            .unwrap();
        match p.fragment.types[g.ty].inner {
            naga::TypeInner::Array { size, .. } => size,
            ref t => panic!("{t:?}"),
        }
    };
    let size = |n: u32| naga::ArraySize::Constant(std::num::NonZeroU32::new(n).unwrap());
    assert_eq!(outer("m"), size(3));
    assert_eq!(outer("n"), size(3));
}

/// A local named like the sampler parameter it reads in its own initializer (Potato's
/// depth-aware blur), and like a global sampler.
#[test]
fn locals_named_like_samplers_read_them_first() {
    let fsh = "#version 330\nuniform sampler2D colortex1;\nuniform sampler2D depthtex0;\n\
                   uniform sampler2D colortex2;\nin vec2 uv;\nout vec4 color;\n\
                   vec3 blur(sampler2D tex, sampler2D depth, vec2 c) {\n    vec3 s = vec3(0.0);\n    \
                   for (int i = 0; i < 2; i++) {\n        float depth = texture(depth, c).x;\n        \
                   s += texture(tex, c).rgb * depth;\n    }\n    return s;\n}\n\
                   void main() {\n    float colortex2 = texture(colortex2, uv).x;\n    \
                   color = vec4(blur(colortex1, depthtex0, uv) * colortex2, 1.0);\n}\n";
    assert_composite_translates(fsh);
}

/// A sampler named `texture`, called with the function of the same name (Bloop).
#[test]
fn samplers_named_like_functions_translate() {
    let fsh = "#version 330\nuniform sampler2D texture;\nin vec2 uv;\nout vec4 color;\n\
                   void main() {\n    color = texture(texture, uv) + texture(texture, uv, -1.0);\n}\n";
    assert_composite_translates(fsh);
}

/// Parameters and locals named like a bool uniform hide it (GLSL 4.60, 4.2): the uniform is
/// only rewritten where it is the name in scope, and a prototype's parameter ends with it.
#[test]
fn parameters_and_locals_named_like_bool_uniforms_hide_them() {
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   float f(in bool hideGUI) { return hideGUI ? 1.0 : 0.0; }\n\
                   float g() { bool hideGUI = gl_FragCoord.x > 0.5; return hideGUI ? 2.0 : 0.0; }\n\
                   float h(bool hideGUI);\n\
                   void main() { c = vec4(f(true), g(), h(false), hideGUI ? 1.0 : 0.0); }\n\
                   float h(bool hideGUI) { return hideGUI ? 3.0 : 0.0; }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let arg = |name: &str| {
        let (_, f) = (p.fragment.functions.iter())
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .unwrap();
        f.arguments[0].name.clone()
    };
    assert_eq!(arg("f").as_deref(), Some("hideGUI"));
    assert_eq!(arg("h").as_deref(), Some("hideGUI"));
    assert!(p.interface.uniforms.iter().any(|u| u.name == "hideGUI"));
    // `main` reads the uniform as an int compared with zero; `f`, `g` and `h` do not.
    assert!(reads_bool_uniform(&p));
    for name in ["f", "g", "h"] {
        let (_, func) = (p.fragment.functions.iter())
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .unwrap();
        let uses = func.expressions.iter().any(|(_, e)| {
            matches!(
                e,
                naga::Expression::Binary {
                    op: naga::BinaryOperator::NotEqual,
                    ..
                }
            )
        });
        assert!(!uses, "{name} read the uniform instead of its own hideGUI");
    }
}

/// A struct member and a member access named like a bool uniform stay plain.
#[test]
fn members_named_like_bool_uniforms_stay_plain() {
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   struct S { bool hideGUI; float x; };\n\
                   float f(S v) { return v.hideGUI ? 1.0 : 0.0; }\n\
                   void main() { S s = S(true, 1.0); c = vec4(f(s), hideGUI ? 1.0 : 0.0, 0.0, 1.0); }\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(reads_bool_uniform(&p));
}

/// Whether `hz_main` compares an int uniform with zero (a bool uniform read).
fn reads_bool_uniform(p: &Program) -> bool {
    let (_, main) = (p.fragment.functions.iter())
        .find(|(_, f)| f.name.as_deref() == Some("hz_main"))
        .unwrap();
    main.expressions.iter().any(|(_, e)| {
        matches!(
            e,
            naga::Expression::Binary {
                op: naga::BinaryOperator::NotEqual,
                ..
            }
        )
    })
}

/// A `for` header's variable (and a second declarator) hide the uniform to the loop's end.
#[test]
fn for_header_and_second_declarators_hide_bool_uniforms() {
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) { t += hideGUI ? 1.0 : 0.0; }\n    \
                   for (int i = 0, hideGUI = 3; i < 2; i++) { t += float(hideGUI); }\n    \
                   bool a = true, hideGUI = false, b = a;\n    t += hideGUI ? 1.0 : 0.0;\n    \
                   c = vec4(t, b ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!reads_bool_uniform(&p), "the local hides the uniform");
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) { t += hideGUI ? 1.0 : 0.0; }\n    \
                   for (int i = 0, k = 3; i < 2; i++) { t += float(k); }\n    \
                   c = vec4(t, hideGUI ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(reads_bool_uniform(&p), "the uniform is back after the loop");
}

/// A `for` loop with a single-statement body: its variable hides the uniform to the `;`.
#[test]
fn unbraced_for_body_ends_the_hiding_at_its_statement() {
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    float t = 0.0;\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) t += hideGUI ? 1.0 : 0.0;\n    \
                   c = vec4(t, hideGUI ? 1.0 : 0.0, 0.0, 1.0);\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(reads_bool_uniform(&p));
    // The body is a `return`, which the translator rewrites on its own.
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   float f(float t) {\n    \
                   for (bool hideGUI = false; t < 2.0; t += 1.0) return hideGUI ? 1.0 : t;\n    \
                   return hideGUI ? 1.0 : 0.0;\n}\n\
                   void main() { c = vec4(f(0.0)); }\n";
    assert_composite_translates(fsh);
}

/// A sampler parameter's name reused as a local of an inner block, then read again.
#[test]
fn sampler_parameter_is_back_after_the_block_of_a_local() {
    let fsh = "#version 330\nuniform sampler2D colortex1;\nin vec2 uv;\nout vec4 color;\n\
                   vec4 f(sampler2D tex, vec2 c) {\n    vec4 r = vec4(0.0);\n    \
                   if (c.x > 0.5) { float tex = 2.0; r += vec4(tex); }\n    \
                   return r + texture(tex, c);\n}\n\
                   void main() { color = f(colortex1, uv); }\n";
    assert_composite_translates(fsh);
}

/// A local in an inner block hides the uniform only to the block's end.
#[test]
fn bool_uniform_is_back_after_the_block_of_a_local() {
    let fsh = "#version 330\nuniform bool hideGUI;\nout vec4 c;\n\
                   void main() {\n    c = vec4(0.0);\n    \
                   if (gl_FragCoord.x > 0.5) { bool hideGUI = true; c.r = hideGUI ? 1.0 : 0.0; }\n    \
                   c.a = hideGUI ? 1.0 : 0.0;\n}\n";
    let p = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fsh)],
        Target::Buffers,
    );
    let p = p.unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        reads_bool_uniform(&p),
        "the uniform is back after the block"
    );
}

#[test]
fn storage_buffer_extension_keeps_the_legacy_buffer_keyword() {
    let fragment = "#version 130\n#extension GL_ARB_shader_storage_buffer_object : enable\nlayout(std430,binding=0) readonly buffer Data{uvec4 cells[4];}data;void main(){gl_FragColor=vec4(data.cells[0]);}";
    let result = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fragment)],
        Target::Window,
    );
    assert!(result.is_ok(), "{:?}", result.err());
}
#[test]
fn ordinary_legacy_buffer_identifiers_still_translate() {
    let fragment = "#version 120\nvoid main(){float buffer=0.5;gl_FragColor=vec4(buffer);}";
    let result = program(
        &[("composite.vsh", VSH_120), ("composite.fsh", fragment)],
        Target::Window,
    );
    assert!(result.is_ok(), "{:?}", result.err());
}
