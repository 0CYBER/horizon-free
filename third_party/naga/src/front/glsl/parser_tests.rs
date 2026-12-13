use alloc::{borrow::ToOwned, format, vec, vec::Vec};

use pp_rs::token::PreprocessorError;

use super::{
    ast::Profile,
    error::ExpectedToken,
    error::{Error, ErrorKind, ParseErrors},
    token::TokenValue,
    Frontend, Options, Span,
};
use crate::ShaderStage;

#[cfg(test)]
use std::println;

#[test]
fn nesting_limit_reports_source_and_frontend_is_reusable() {
    let options = Options::from(ShaderStage::Vertex);
    let mut frontend = Frontend::default();
    let cases = [
        // Macro replacement tokens, rather than the invocation's delimiters.
        (
            2,
            "#version 450\n#define DOUBLE(x) ((x) * 2)\nvoid main() { int n = DOUBLE(4); }",
            ("(", 2),
        ),
        (
            1,
            "#version 450\nvoid main() { bool visible = !false; }",
            ("!", 2),
        ),
        (
            2,
            "#version 450\nvoid main() { int x; int y; x = y = 1; }",
            ("=", 2),
        ),
        (
            1,
            "#version 450\nvoid main() { int n = true ? 1 : 0; }",
            ("?", 2),
        ),
        (
            2,
            "#version 450\nvoid main() { int n = 1 + 2 * 3; }",
            ("*", 2),
        ),
        (
            2,
            "#version 450\nvoid main() { if (true) { int n = 1; } }",
            ("int", 2),
        ),
        (
            2,
            "#version 450\nint values[2][2] = {{1, 2}, {3, 4}};\nvoid main() {}",
            ("1", 2),
        ),
        // The grammar parses this chain in a loop, but the HIR is left-deep.
        (
            3,
            "#version 450\nvoid main() { int n = 1 + 2 + 3; }",
            ("1", 2),
        ),
        // Ordinary named types can accumulate nesting without nested declarations.
        (
            3,
            "\
#version 450
struct Sample { int value; };
struct Point { Sample position; };
struct Line { Point start; };
struct Shape { Line edge; };
void main() {}
",
            ("Line edge", 5),
        ),
    ];

    for (limit, source, (highlighted, line)) in cases {
        let errors = frontend
            .parse_with_nesting_limit(&options, source, limit)
            .unwrap_err();
        let [error] = errors.errors.as_slice() else {
            panic!("{errors:?}");
        };
        assert_eq!(error.kind, ErrorKind::NestingLimitExceeded, "{source}");
        let range = error.meta.to_range().unwrap();
        assert_eq!(source.get(range), Some(highlighted), "{source}");
        assert_eq!(
            error.location(source).unwrap().line_number,
            line,
            "{source}"
        );
        frontend.parse(&options, source).unwrap();
    }

    // Sibling statements and subsequent shaders do not consume a global quota.
    frontend
        .parse_with_nesting_limit(
            &options,
            "#version 450\nvoid main() { int a = 1; int b = 2; int c = 3; }",
            2,
        )
        .unwrap();
}

#[test]
fn each_array_dimension_is_a_nesting_step() {
    let options = Options::from(ShaderStage::Vertex);
    let mut frontend = Frontend::default();
    // A global declaration starts with the whole budget.
    let source = |rank: usize| {
        format!(
            "#version 450\nfloat values{};\nvoid main() {{}}",
            "[1]".repeat(rank)
        )
    };
    frontend
        .parse_with_nesting_limit(&options, &source(3), 3)
        .unwrap();
    let errors = frontend
        .parse_with_nesting_limit(&options, &source(4), 3)
        .unwrap_err();
    assert!(
        errors
            .errors
            .iter()
            .any(|e| e.kind == ErrorKind::NestingLimitExceeded),
        "{errors:?}"
    );
    // The declarator's dimensions add to those of its type.
    let split = |on_type: usize, on_name: usize| {
        format!(
            "#version 450\nfloat{} values{};\nvoid main() {{}}",
            "[1]".repeat(on_type),
            "[1]".repeat(on_name)
        )
    };
    frontend
        .parse_with_nesting_limit(&options, &split(2, 1), 3)
        .unwrap();
    let errors = frontend
        .parse_with_nesting_limit(&options, &split(2, 2), 3)
        .unwrap_err();
    assert!(
        errors
            .errors
            .iter()
            .any(|e| e.kind == ErrorKind::NestingLimitExceeded),
        "{errors:?}"
    );
}

#[test]
fn oversized_array_declaration_is_an_error_not_a_panic() {
    let options = Options::from(ShaderStage::Vertex);
    // 536_870_912 floats at a 4-byte stride is 2^31 bytes, past Naga's
    // `i32::MAX` type-size limit.
    let oversized = [
        "#version 450\nfloat values[536870912];\nvoid main() {}",
        // A second dimension (or a following declaration) used to trip the
        // layouter `unwrap()` on the pending oversized type.
        "#version 450\nfloat values[536870912][1];\nvoid main() {}",
        "#version 450\nfloat first[536870912];\nfloat second[1];\nvoid main() {}",
        "#version 450\nstruct Big { float values[536870912]; };\nvoid main() {}",
        // Each member fits, the struct as a whole does not.
        "#version 450\nstruct Big { float a[536870911]; float b[536870911]; };\nvoid main() {}",
        // std140 rounds the stride to 16, past the limit in the block layout.
        "#version 450\nlayout(std140) uniform Block { float values[134217729]; };\nvoid main() {}",
        // An oversized interface array is refused at its declaration too.
        "#version 450\nlayout(location = 0) out float values[536870912];\nvoid main() {}",
    ];
    for source in oversized {
        let errors = Frontend::default().parse(&options, source).unwrap_err();
        assert!(
            errors
                .errors
                .iter()
                .any(|e| e.kind == ErrorKind::TypeTooLarge),
            "{source}: {errors:?}"
        );
    }

    // The error is reported at the oversized declaration itself.
    let source = oversized[0];
    let errors = Frontend::default().parse(&options, source).unwrap_err();
    assert_eq!(errors.errors.len(), 1, "{errors:?}");
    let error = &errors.errors[0];
    assert_eq!(error.kind, ErrorKind::TypeTooLarge);
    let range = error.meta.to_range().unwrap();
    assert!(
        source.get(range).is_some_and(|d| d.contains("536870912")),
        "{source}: {error:?}"
    );

    // An array just under the limit still parses, and a frontend that
    // refused an oversized array still parses the next shader.
    let mut frontend = Frontend::default();
    frontend.parse(&options, oversized[0]).unwrap_err();
    frontend
        .parse(
            &options,
            "#version 450\nfloat values[536870911];\nvoid main() {}",
        )
        .unwrap();

    // Interface locations past `u32::MAX` are a clean error, not an overflow.
    let source =
        "#version 450\nlayout(location = 4294967295u) out float values[2];\nvoid main() {}";
    let errors = frontend.parse(&options, source).unwrap_err();
    assert!(
        errors.errors.iter().any(|e| matches!(
            &e.kind,
            ErrorKind::SemanticError(m) if m.contains("Interface location")
        )),
        "{errors:?}"
    );
}

#[test]
fn out_of_range_interface_locations_are_errors() {
    let vertex = Options::from(ShaderStage::Vertex);
    // Each of these needs slots past `u32::MAX`: the slot count is the whole
    // flattened size (array lengths multiply, struct members add), not one
    // step per nesting level.
    let oversized = [
        "#version 450\nlayout(location = 4294967295u) out float values[2];\nvoid main() {}",
        // Multi-dimensional array: 4 slots starting at `u32::MAX - 1`.
        "#version 450\nlayout(location = 4294967294u) out float values[2][2];\nvoid main() {}",
        // Array of structs: 2 structs of 2 members from `u32::MAX - 1`.
        "#version 450\nstruct Pair { float a; float b; };\nlayout(location = 4294967294u) out Pair values[2];\nvoid main() {}",
        // Struct varying: 2 members at `u32::MAX`.
        "#version 450\nstruct Pair { float a; float b; };\nlayout(location = 4294967295u) out Pair value;\nvoid main() {}",
        // Struct member that is a multi-dimensional array at `u32::MAX - 1`.
        "#version 450\nstruct Block { float values[2][2]; };\nlayout(location = 4294967294u) out Block value;\nvoid main() {}",
        // Array member plus a trailing member: `a` takes the last two
        // locations from `u32::MAX - 1`, leaving none for `b`.
        "#version 450\nstruct Block { float a[2]; float b; };\nlayout(location = 4294967294u) out Block value;\nvoid main() {}",
        // A matrix occupies one location per column.
        "#version 450\nlayout(location = 4294967294u) out mat4 value;\nvoid main() {}",
        "#version 450\nlayout(location = 4294967294u) out mat4 values[2];\nvoid main() {}",
        // Matrix columns end at `u32::MAX`, leaving none for the next member.
        "#version 450\nstruct Block { mat4 m; float f; };\nlayout(location = 4294967292u) out Block value;\nvoid main() {}",
    ];
    for source in oversized {
        let errors = Frontend::default().parse(&vertex, source).unwrap_err();
        assert!(
            errors.errors.iter().any(|e| matches!(
                &e.kind,
                ErrorKind::SemanticError(m) if m.contains("Interface location")
            )),
            "{source}: {errors:?}"
        );
    }

    // Fragment inputs take the same entry-point walk.
    let fragment = Options::from(ShaderStage::Fragment);
    let source =
        "#version 450\nlayout(location = 4294967294u) in float values[2][2];\nvoid main() {}";
    let errors = Frontend::default().parse(&fragment, source).unwrap_err();
    assert!(
        errors.errors.iter().any(|e| matches!(
            &e.kind,
            ErrorKind::SemanticError(m) if m.contains("Interface location")
        )),
        "{source}: {errors:?}"
    );

    // Locations whose flattened slots end exactly at `u32::MAX` fit, as do
    // ordinary locations.
    let valid = [
        "#version 450\nlayout(location = 4294967295u) out float value;\nvoid main() {}",
        "#version 450\nlayout(location = 4294967295u) out float values[1];\nvoid main() {}",
        "#version 450\nlayout(location = 4294967294u) out float values[2];\nvoid main() {}",
        "#version 450\nstruct Pair { float a; float b; };\nlayout(location = 4294967294u) out Pair value;\nvoid main() {}",
        // Matrix columns ending exactly at `u32::MAX`.
        "#version 450\nlayout(location = 4294967292u) out mat4 value;\nvoid main() {}",
        "#version 450\nlayout(location = 3) out float values[2][2];\nvoid main() {}",
        "#version 450\nlayout(location = 0) out vec4 color;\nvoid main() {}",
    ];
    for source in valid {
        Frontend::default().parse(&vertex, source).unwrap();
    }

    // Flattened slots are assigned sequentially by slot count, not by one
    // step per nesting level: the member after an array or a matrix starts
    // after every slot the composite occupies.
    let locations = |source: &str| {
        let module = Frontend::default().parse(&vertex, source).unwrap();
        let result = module.entry_points[0].function.result.as_ref().unwrap();
        let crate::TypeInner::Struct { ref members, .. } = module.types[result.ty].inner else {
            panic!("{source}");
        };
        members
            .iter()
            .map(|member| match member.binding {
                Some(crate::Binding::Location { location, .. }) => location,
                _ => panic!("{source}: {member:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations(
            "#version 450\nstruct Block { float a[2]; float b; };\nlayout(location = 3) out Block value;\nvoid main() {}"
        ),
        [3, 4, 5]
    );
    assert_eq!(
        locations(
            "#version 450\nstruct Block { mat4 m; float f; };\nlayout(location = 0) out Block value;\nvoid main() {}"
        ),
        [0, 4]
    );
    assert_eq!(
        locations("#version 450\nlayout(location = 3) out float values[2][2];\nvoid main() {}"),
        [3, 4, 5, 6]
    );

    // The blend-source `index` qualifier only has values 0 and 1.
    let source =
        "#version 450\nlayout(location = 0, index = 4294967295u) out vec4 color;\nvoid main() {}";
    let errors = Frontend::default().parse(&fragment, source).unwrap_err();
    assert!(
        errors.errors.iter().any(|e| matches!(
            &e.kind,
            ErrorKind::SemanticError(m) if m.contains("index")
        )),
        "{source}: {errors:?}"
    );
    let source = "#version 450\nlayout(location = 0, index = 1) out vec4 color;\nvoid main() {}";
    Frontend::default().parse(&fragment, source).unwrap();
}

#[test]
fn version() {
    let mut frontend = Frontend::default();

    // invalid versions
    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                "#version 99000\n void main(){}",
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::InvalidVersion(99000),
                meta: Span::new(9, 14)
            }],
        },
    );

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                "#version 449\n void main(){}",
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::InvalidVersion(449),
                meta: Span::new(9, 12)
            }]
        },
    );

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                "#version 450 smart\n void main(){}",
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::InvalidProfile("smart".into()),
                meta: Span::new(13, 18),
            }]
        },
    );

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                "#version 450\nvoid main(){} #version 450",
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![
                Error {
                    kind: ErrorKind::PreprocessorError(PreprocessorError::UnexpectedHash,),
                    meta: Span::new(27, 28),
                },
                Error {
                    kind: ErrorKind::InvalidToken(
                        TokenValue::Identifier("version".into()),
                        vec![TokenValue::Semicolon.into(), ExpectedToken::Eof]
                    ),
                    meta: Span::new(28, 35)
                }
            ]
        },
    );

    // valid versions
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            "  #  version 450\nvoid main() {}",
        )
        .unwrap();
    assert_eq!(
        (frontend.metadata().version, frontend.metadata().profile),
        (450, Profile::Core)
    );

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            "#version 450\nvoid main() {}",
        )
        .unwrap();
    assert_eq!(
        (frontend.metadata().version, frontend.metadata().profile),
        (450, Profile::Core)
    );

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            "#version 450 core\nvoid main(void) {}",
        )
        .unwrap();
    assert_eq!(
        (frontend.metadata().version, frontend.metadata().profile),
        (450, Profile::Core)
    );
}

#[test]
fn control_flow() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            if (true) {
                return 1;
            } else {
                return 2;
            }
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            if (true) {
                return 1;
            }
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            int x;
            int y = 3;
            switch (5) {
                case 2:
                    x = 2;
                case 5:
                    x = 5;
                    y = 2;
                    break;
                default:
                    x = 0;
            }
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            int x = 0;
            while(x < 5) {
                x = x + 1;
            }
            do {
                x = x - 1;
            } while(x >= 4)
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            int x = 0;
            for(int i = 0; i < 10;) {
                x = x + 2;
            }
            for(;;);
            return x;
        }
        "#,
        )
        .unwrap();
}

#[test]
fn declarations() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(location = 0) in vec2 v_uv;
        layout(location = 0) out vec4 o_color;
        layout(set = 1, binding = 1) uniform texture2D tex;
        layout(set = 1, binding = 2) uniform sampler tex_sampler;

        layout(early_fragment_tests) in;

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(std140, set = 2, binding = 0)
        uniform u_locals {
            vec3 model_offs;
            float load_time;
            ivec4 atlas_offs;
        };

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(push_constant)
        uniform u_locals {
            vec3 model_offs;
            float load_time;
            ivec4 atlas_offs;
        };

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(std430, set = 2, binding = 0)
        uniform u_locals {
            vec3 model_offs;
            float load_time;
            ivec4 atlas_offs;
        };

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(std140, set = 2, binding = 0)
        uniform u_locals {
            vec3 model_offs;
            float load_time;
        } block_var;

        void main() {
            load_time * model_offs;
            block_var.load_time * block_var.model_offs;
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        float vector = vec4(1.0 / 17.0,  9.0 / 17.0,  3.0 / 17.0, 11.0 / 17.0);

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        precision highp float;

        void main() {}
        "#,
        )
        .unwrap();
}

#[test]
fn textures() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #version 450
        layout(location = 0) in vec2 v_uv;
        layout(location = 0) out vec4 o_color;
        layout(set = 1, binding = 1) uniform texture2D tex;
        layout(set = 1, binding = 2) uniform sampler tex_sampler;
        void main() {
            o_color = texture(sampler2D(tex, tex_sampler), v_uv);
            o_color.a = texture(sampler2D(tex, tex_sampler), v_uv, 2.0).a;
        }
        "#,
        )
        .unwrap();
}

#[test]
fn functions() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void test1(float);
        void test1(float) {}

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void test2(float a) {}
        void test3(float a, float b) {}
        void test4(float, float) {}

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        float test(float a) { return a; }

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        float test(vec4 p) {
            return p.x;
        }

        void main() {}
        "#,
        )
        .unwrap();

    // Function overloading
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        float test(vec2 p);
        float test(vec3 p);
        float test(vec4 p);

        float test(vec2 p) {
            return p.x;
        }

        float test(vec3 p) {
            return p.x;
        }

        float test(vec4 p) {
            return p.x;
        }

        void main() {}
        "#,
        )
        .unwrap();

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                r#"
                #  version 450
                int test(vec4 p) {
                    return p.x;
                }

                float test(vec4 p) {
                    return p.x;
                }

                void main() {}
                "#,
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::SemanticError("Function already defined".into()),
                meta: Span::new(134, 152),
            }]
        },
    );

    println!();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        float callee(uint q) {
            return float(q);
        }

        float caller() {
            callee(1u);
        }

        void main() {}
        "#,
        )
        .unwrap();

    // Nested function call
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
            #  version 450
            layout(set = 0, binding = 1) uniform texture2D t_noise;
            layout(set = 0, binding = 2) uniform sampler s_noise;

            void main() {
                textureLod(sampler2D(t_noise, s_noise), vec2(1.0), 0);
            }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void fun(vec2 in_parameter, out float out_parameter) {
            ivec2 _ = ivec2(in_parameter);
        }

        void main() {
            float a;
            fun(vec2(1.0), a);
        }
        "#,
        )
        .unwrap();
}

#[test]
fn constants() {
    use crate::{Constant, Expression, Type, TypeInner};

    let mut frontend = Frontend::default();

    let module = frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        const float a = 1.0;
        float global = a;
        const float b = a;

        void main() {}
        "#,
        )
        .unwrap();

    let mut types = module.types.iter();
    let mut constants = module.constants.iter();
    let mut global_expressions = module.global_expressions.iter();

    let (ty_handle, ty) = types.next().unwrap();
    assert_eq!(
        ty,
        &Type {
            name: None,
            inner: TypeInner::Scalar(crate::Scalar::F32)
        }
    );

    let (init_handle, init) = global_expressions.next().unwrap();
    assert_eq!(init, &Expression::Literal(crate::Literal::F32(1.0)));

    assert_eq!(
        constants.next().unwrap().1,
        &Constant {
            name: Some("a".to_owned()),
            ty: ty_handle,
            init: init_handle
        }
    );

    assert_eq!(
        constants.next().unwrap().1,
        &Constant {
            name: Some("b".to_owned()),
            ty: ty_handle,
            init: init_handle
        }
    );

    assert!(constants.next().is_none());
}

#[test]
fn function_overloading() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450

        float saturate(float v) { return clamp(v, 0.0, 1.0); }
        vec2 saturate(vec2 v) { return clamp(v, vec2(0.0), vec2(1.0)); }
        vec3 saturate(vec3 v) { return clamp(v, vec3(0.0), vec3(1.0)); }
        vec4 saturate(vec4 v) { return clamp(v, vec4(0.0), vec4(1.0)); }

        void main() {
            float v1 = saturate(1.5);
            vec2 v2 = saturate(vec2(0.5, 1.5));
            vec3 v3 = saturate(vec3(0.5, 1.5, 2.5));
            vec3 v4 = saturate(vec4(0.5, 1.5, 2.5, 3.5));
        }
        "#,
        )
        .unwrap();
}

#[test]
fn implicit_conversions() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            mat4 a = mat4(1);
            float b = 1u;
            float c = 1 + 2.0;
        }
        "#,
        )
        .unwrap();

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                r#"
                #  version 450
                void test(int a) {}
                void test(uint a) {}

                void main() {
                    test(1.0);
                }
                "#,
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::SemanticError("Unknown function \'test\'".into()),
                meta: Span::new(156, 165),
            }]
        },
    );

    assert_eq!(
        frontend
            .parse(
                &Options::from(ShaderStage::Vertex),
                r#"
                #  version 450
                void test(float a) {}
                void test(uint a) {}

                void main() {
                    test(1);
                }
                "#,
            )
            .err()
            .unwrap(),
        ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::SemanticError("Ambiguous best function for \'test\'".into()),
                meta: Span::new(158, 165),
            }]
        }
    );
}

#[test]
fn structs() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        Test {
            vec4 pos;
          } xx;

        void main() {}
        "#,
        )
        .unwrap_err();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        struct Test {
            vec4 pos;
        };

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        const int NUM_VECS = 42;
        struct Test {
            vec4 vecs[NUM_VECS];
        };

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        struct Hello {
            vec4 test;
        } test() {
            return Hello( vec4(1.0) );
        }

        void main() {}
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        struct Test {};

        void main() {}
        "#,
        )
        .unwrap_err();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        inout struct Test {
            vec4 x;
        };

        void main() {}
        "#,
        )
        .unwrap_err();
}

#[test]
fn swizzles() {
    let mut frontend = Frontend::default();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            vec4 v = vec4(1);
            v.xyz = vec3(2);
            v.x = 5.0;
            v.xyz.zxy.yx.xy = vec2(5.0, 1.0);
        }
        "#,
        )
        .unwrap();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            vec4 v = vec4(1);
            v.xx = vec2(5.0);
        }
        "#,
        )
        .unwrap_err();

    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            vec3 v = vec3(1);
            v.w = 2.0;
        }
        "#,
        )
        .unwrap_err();
}

#[test]
fn expressions() {
    let mut frontend = Frontend::default();

    // Vector indexing
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        float test(int index) {
            vec4 v = vec4(1.0, 2.0, 3.0, 4.0);
            return v[index] + 1.0;
        }

        void main() {}
        "#,
        )
        .unwrap();

    // Prefix increment/decrement
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            uint index = 0;

            --index;
            ++index;
        }
        "#,
        )
        .unwrap();

    // Dynamic indexing of array
    frontend
        .parse(
            &Options::from(ShaderStage::Vertex),
            r#"
        #  version 450
        void main() {
            const vec4 positions[1] = { vec4(0) };

            gl_Position = positions[gl_VertexIndex];
        }
        "#,
        )
        .unwrap();
}

fn constant_array_sizes(module: &crate::Module) -> Vec<u32> {
    module
        .types
        .iter()
        .filter_map(|(_, ty)| match ty.inner {
            crate::TypeInner::Array {
                size: crate::ArraySize::Constant(size),
                ..
            } => Some(size.get()),
            _ => None,
        })
        .collect()
}

fn validate_glsl_module(module: &crate::Module) {
    crate::valid::Validator::new(
        crate::valid::ValidationFlags::all(),
        crate::valid::Capabilities::all(),
    )
    .validate(module)
    .unwrap();
}

#[test]
fn nested_constant_expressions_keep_the_enclosing_scope() {
    let options = Options::from(ShaderStage::Vertex);

    // An array size inside a function is a constant expression written in
    // that function's scope: it must see the local `N` (5), shadowing the
    // global `N` (2), and a local `const` initializer built from it.
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        const int N = 2;
        layout(location = 0) out vec4 color;
        void main() {
            const int N = 5;
            const int M = N + 1;
            float sized[N];
            float chained[M];
            color = vec4(sized[0] + sized[4] + chained[5]);
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![5, 6]);

    // The innermost block's `N` wins inside the block, and the enclosing
    // function's `N` wins again after it.
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        layout(location = 0) out vec4 color;
        void main() {
            const int N = 3;
            float outer_sum = 0.0;
            {
                const int N = 4;
                float inner[N];
                outer_sum += inner[3];
            }
            float outer[N];
            color = vec4(outer_sum + outer[2]);
            gl_Position = vec4(outer_sum + outer[2]);
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![4, 3]);

    // A switch case label is a constant expression too: the local `K`
    // (7), not the global (2), is the case value.
    fn collect_switch_values(stmts: &[crate::Statement], values: &mut Vec<crate::SwitchValue>) {
        for stmt in stmts {
            match *stmt {
                crate::Statement::Block(ref block) => collect_switch_values(block, values),
                crate::Statement::If {
                    ref accept,
                    ref reject,
                    ..
                } => {
                    collect_switch_values(accept, values);
                    collect_switch_values(reject, values);
                }
                crate::Statement::Loop {
                    ref body,
                    ref continuing,
                    ..
                } => {
                    collect_switch_values(body, values);
                    collect_switch_values(continuing, values);
                }
                crate::Statement::Switch { ref cases, .. } => {
                    for case in cases {
                        values.push(case.value);
                        collect_switch_values(&case.body, values);
                    }
                }
                _ => {}
            }
        }
    }

    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        const int K = 2;
        layout(location = 0) out vec4 color;
        void main() {
            const int K = 7;
            int v = 0;
            switch (v) {
                case K:
                    v = 1;
                    break;
                default:
                    v = 0;
            }
            color = vec4(float(v));
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    let mut values = Vec::new();
    collect_switch_values(&module.entry_points[0].function.body, &mut values);
    for (_, function) in module.functions.iter() {
        collect_switch_values(&function.body, &mut values);
    }
    assert_eq!(
        values,
        vec![crate::SwitchValue::I32(7), crate::SwitchValue::Default]
    );

    // A constant expression nested inside an active outer expression:
    // the array constructor's size is parsed while the initializer's
    // statement context is held by the outer expression, and must still
    // see the shadowing local `N` (3), not the global (2).
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        const int N = 2;
        layout(location = 0) out vec4 color;
        void main() {
            const int N = 3;
            float x = float[N](1.0, 2.0, 3.0)[0];
            color = vec4(x);
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![3]);
}

#[test]
fn length_of_named_constant_arrays_in_constant_expressions() {
    let options = Options::from(ShaderStage::Vertex);

    // `.length()` of a global named constant array in a global constant
    // initializer, and again in an array size in a function.
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        const float values[3] = float[3](1.0, 2.0, 3.0);
        const int COUNT = values.length();
        layout(location = 0) out vec4 color;
        void main() {
            float sized[COUNT];
            float direct[values.length()];
            int n = values.length();
            color = vec4(float(n) + sized[0] + direct[0]);
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![3]);

    // `.length()` of a local named constant array: in a local `const`
    // initializer, in array sizes (nested constant expressions), and in
    // ordinary function code.
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        layout(location = 0) out vec4 color;
        void main() {
            const float values[3] = float[3](1.0, 2.0, 3.0);
            const int LOCAL_N = values.length();
            float sized[values.length()];
            float chained[LOCAL_N];
            int n = values.length();
            color = vec4(float(n) + sized[0] + chained[0]);
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![3]);

    // `.length()` of a row of a multi-dimensional named constant array
    // in a constant expression (an array size), and in function code.
    let module = Frontend::default()
        .parse(
            &options,
            r#"
        #version 450
        layout(location = 0) out vec4 color;
        void main() {
            const float m[3][3] = {{1.0, 2.0, 3.0}, {4.0, 5.0, 6.0}, {7.0, 8.0, 9.0}};
            const int ROW = m[0].length();
            float sized[m[0].length()];
            float chained[ROW];
            int n = m[0].length();
            color = vec4(float(n) + sized[0] + chained[0] + m[1][2]);
            gl_Position = color;
        }
        "#,
        )
        .unwrap();
    validate_glsl_module(&module);
    assert_eq!(constant_array_sizes(&module), vec![3, 3]);
}

#[test]
fn non_constant_variables_are_rejected_in_constant_expressions() {
    let options = Options::from(ShaderStage::Vertex);
    // The global `G = 42` comes first so that a leaked function-arena
    // handle either panics (out of bounds in the global arena) or
    // silently evaluates to 42 instead of erroring.
    let sources = [
        // A `const` parameter is not a named constant: its value is the
        // caller's argument, in the function arena.
        r#"
        #version 450
        const int G = 42;
        layout(location = 0) out vec4 color;
        void f(const int x) {
            float a[x];
            color = vec4(a[0]);
        }
        void main() {
            f(1);
            gl_Position = vec4(0.0);
        }
        "#,
        // The same rejection through a switch case label.
        r#"
        #version 450
        const int G = 42;
        layout(location = 0) out vec4 color;
        void f(const int x) {
            int v = 0;
            switch (v) {
                case x:
                    v = 1;
                    break;
                default:
                    v = 0;
            }
            color = vec4(float(v));
        }
        void main() {
            f(1);
            gl_Position = vec4(0.0);
        }
        "#,
        // A plain local read through an access base.
        r#"
        #version 450
        const int G = 42;
        layout(location = 0) out vec4 color;
        void main() {
            int arr[3];
            float a[arr[0]];
            color = vec4(a[0]);
            gl_Position = color;
        }
        "#,
    ];

    for source in sources {
        let errors = Frontend::default().parse(&options, source).unwrap_err();
        assert!(
            errors.errors.iter().any(|error| matches!(
                &error.kind,
                ErrorKind::SemanticError(message) if message.contains("constant expression")
            )),
            "{source}: {errors:?}"
        );
    }
}
