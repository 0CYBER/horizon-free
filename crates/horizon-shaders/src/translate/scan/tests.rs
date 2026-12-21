use crate::pack::tests::zip;
use crate::translate::tests::program;
use crate::translate::{Target, translate_compute};
use crate::{Macros, Pack, preprocess};

#[test]
fn a_struct_defined_in_a_varyings_declaration_is_a_varying() {
    // GLSL 4.60, 4.1.8: the qualifiers before `struct` apply to the declarators after `}`.
    let vsh = "#version 120\nflat varying struct P { vec2 a; vec2 b; } p, q;\nvoid main() {\n    \
                   gl_Position = ftransform();\n    p.a = vec2(1.0);\n    q.b = vec2(2.0);\n}\n";
    let fsh = "#version 120\nflat varying struct P { vec2 a; vec2 b; } p, q;\n\
                   void main() { gl_FragData[0] = vec4(p.a, q.b); }\n";
    let p = program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    // `p` and `q`, each packed into one slot.
    let inputs = p.fragment.entry_points[0].function.arguments.len();
    assert_eq!(inputs, 2, "{inputs} inputs");
}

/// A global of literals is the module's initializer, as a GL driver takes it, with nothing of
/// ours storing it again in every invocation: a table read at a dynamic index (TAA jitter,
/// AO offsets) is constant data, not an array copied for each pixel. One that reads a uniform
/// still runs in our `main`, and so does a `const` that names a global of literals.
#[test]
fn a_global_of_literals_is_initialized_by_the_module() {
    let m = fragment(
        "#version 120\nuniform float viewWidth;\nuniform int frameCounter;\n\
             vec2 offsets[3] = vec2[3](vec2(-0.5, 1.0), vec2(0.25, -2.0), vec2(1.5));\n\
             float bias = -1.0, scaled = viewWidth * 2.0;\nconst float twice = bias * 2.0;\n\
             void main() { gl_FragData[0] = vec4(offsets[frameCounter], bias + twice, scaled); }\n",
    );
    assert_eq!(
        init(&m, "offsets"),
        floats(&[-0.5, 1.0, 0.25, -2.0, 1.5, 1.5])
    );
    assert_eq!(init(&m, "bias"), floats(&[-1.0]));
    assert_eq!(init(&m, "scaled"), None);
    assert_eq!(init(&m, "twice"), None);
    assert_eq!(initializers(&m), ["hz_init_scaled", "hz_init_twice"]);
}

/// GL drivers take literals of another type than the global's (`int steps = 8.0;`) and
/// convert them as the type's constructor does: each global's constant is a value of its own
/// type, as it is for literals of the global's type.
#[test]
fn a_global_of_literals_converts_to_its_type() {
    use naga::Literal::{Bool, I32, U32};
    let m = fragment(
        "#version 330\nout vec4 c;\n\
             int steps = 8.0;\nbool on = 1;\nint i = 1u;\nmat3 m = 1.0;\nvec3 tint = 1.0;\n\
             vec3 fog = vec4(0.5, 0.6, 0.7, 1.0);\nfloat f = vec2(1.0, 2.0);\n\
             int taps[2] = int[2](1u, -2);\nuint mask = 3u;\nbool off = false;\n\
             bvec2 flags = bvec2(true, false);\n\
             void main() { c = vec4(tint * m * fog * f, float(steps + i + taps[1]) * float(on)\n\
             + float(mask) + float(off) + float(flags.x)); }\n",
    );
    assert_eq!(init(&m, "steps"), Some(vec![I32(8)]));
    assert_eq!(init(&m, "on"), Some(vec![Bool(true)]));
    assert_eq!(init(&m, "i"), Some(vec![I32(1)]));
    let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    assert_eq!(init(&m, "m"), floats(&identity));
    assert_eq!(init(&m, "tint"), floats(&[1.0, 1.0, 1.0]));
    assert_eq!(init(&m, "fog"), floats(&[0.5, 0.6, 0.7]));
    assert_eq!(init(&m, "f"), floats(&[1.0]));
    assert_eq!(init(&m, "taps"), Some(vec![I32(1), I32(-2)]));
    assert_eq!(init(&m, "mask"), Some(vec![U32(3)]));
    assert_eq!(init(&m, "off"), Some(vec![Bool(false)]));
    assert_eq!(init(&m, "flags"), Some(vec![Bool(true), Bool(false)]));
    assert!(initializers(&m).is_empty(), "{:?}", initializers(&m));
}

/// A function declared before its body may read a global declared after an initializer
/// that calls it (GLSL 4.60, 4.1.11 lets one call the pack's functions). Such globals run in
/// our `main` after that initializer, in file order, so `a` reads `k` before `k` is set. A
/// global of literals before the call keeps its constant.
#[test]
fn globals_after_a_call_before_a_body_run_in_file_order() {
    let m = fragment(
        "#version 120\nfloat f();\nfloat base = 1.0;\nfloat a = f();\nfloat k = 2.0;\n\
             float f() { return base + k; }\n\
             void main() { gl_FragData[0] = vec4(a, k, 0.0, 1.0); }\n",
    );
    assert_eq!(init(&m, "base"), floats(&[1.0]));
    assert_eq!(init(&m, "k"), None);
    let entry = &m.entry_points[0].function;
    let mut stored = Vec::new();
    stores(&m, entry, &entry.body, &mut stored);
    stored.retain(|&name| matches!(name, "a" | "k"));
    assert_eq!(stored, ["a", "k"]);
}

/// Workgroup memory takes no initializer in naga: a `shared` global of literals, which GLSL
/// forbids and a driver may still take, runs in our `main`.
#[test]
fn a_shared_global_of_literals_runs_in_main() {
    let csh = "#version 430\nlayout(local_size_x = 1) in;\nshared float k = 2.0;\n\
                   layout(std430, binding = 0) buffer B { float v; } b;\nvoid main() { b.v = k; }\n";
    let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/composite.csh", csh)])).unwrap();
    let p = translate_compute(&preprocess(&pack, "composite.csh", &Macros::standard()))
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(initializers(&p.module), ["hz_init_k"]);
}

/// The fragment stage of a composite program whose fragment source is `fsh`.
fn fragment(fsh: &str) -> naga::Module {
    let vsh = "#version 120\nvoid main() { gl_Position = ftransform(); }\n";
    program(
        &[("composite.vsh", vsh), ("composite.fsh", fsh)],
        Target::Buffers,
    )
    .unwrap_or_else(|e| panic!("{e:?}"))
    .fragment
}

/// The literals of global `name`'s initializer, component by component; `None` without one.
fn init(m: &naga::Module, name: &str) -> Option<Vec<naga::Literal>> {
    let (_, global) = (m.global_variables.iter())
        .find(|(_, g)| g.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no global {name}"));
    global.init.map(|e| {
        let mut values = Vec::new();
        literals(m, e, &mut values);
        values
    })
}

fn floats(values: &[f32]) -> Option<Vec<naga::Literal>> {
    Some(values.iter().map(|&v| naga::Literal::F32(v)).collect())
}

/// Our functions that run a global's initializer in `main`, in the module's order.
fn initializers(m: &naga::Module) -> Vec<&str> {
    (m.functions.iter())
        .filter_map(|(_, f)| f.name.as_deref())
        .filter(|name| name.starts_with("hz_init_"))
        .collect()
}

/// The globals `body` of `f` stores to, in order, through the functions it calls.
fn stores<'m>(m: &'m naga::Module, f: &naga::Function, body: &naga::Block, out: &mut Vec<&'m str>) {
    for statement in body {
        match *statement {
            naga::Statement::Store { pointer, .. } => {
                if let naga::Expression::GlobalVariable(g) = f.expressions[pointer]
                    && let Some(name) = m.global_variables[g].name.as_deref()
                {
                    out.push(name);
                }
            }
            naga::Statement::Call { function, .. } => {
                let callee = &m.functions[function];
                stores(m, callee, &callee.body, out);
            }
            naga::Statement::Block(ref block) => stores(m, f, block, out),
            _ => {}
        }
    }
}

/// The literals of a constant expression of `m`, component by component.
fn literals(m: &naga::Module, e: naga::Handle<naga::Expression>, out: &mut Vec<naga::Literal>) {
    match m.global_expressions[e] {
        naga::Expression::Literal(v) => out.push(v),
        naga::Expression::Compose { ref components, .. } => {
            for &c in components {
                literals(m, c, out);
            }
        }
        naga::Expression::Splat { size, value } => {
            for _ in 0..size as u8 {
                literals(m, value, out);
            }
        }
        ref other => panic!("not a literal: {other:?}"),
    }
}
