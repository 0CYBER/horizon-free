//! Check the instructions a Vulkan driver gets for GLSL shader pack constructs.

use horizon_shaders::parse_glsl;
use naga::back::spv;
use naga::proc::BoundsCheckPolicy;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use spirv::{Decoration, Op};

fn fragment(source: &str) -> Vec<u32> {
    fragment_with_policy(source, BoundsCheckPolicy::Unchecked)
}

fn fragment_with_policy(source: &str, policy: BoundsCheckPolicy) -> Vec<u32> {
    let source = format!("#version 450\nlayout(location=0) out float color;\n{source}");
    let stage = naga::ShaderStage::Fragment;
    let module = parse_glsl(&stage.into(), &source).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let pipeline = spv::PipelineOptions {
        shader_stage: stage,
        entry_point: "main".into(),
    };
    let mut options = spv::Options::default();
    options.bounds_check_policies.image_load = policy;
    spv::write_vec(&module, &info, &options, Some(&pipeline)).unwrap()
}

fn instructions(words: &[u32]) -> impl Iterator<Item = (Op, &[u32])> {
    // Skip the five-word module header. Each instruction starts with word count | opcode.
    let mut remaining = &words[5..];
    std::iter::from_fn(move || {
        let header = *remaining.first()?;
        let (instruction, rest) = remaining.split_at((header >> 16) as usize);
        remaining = rest;
        Some((Op::from_u32(header & 0xffff).unwrap(), &instruction[1..]))
    })
}

/// Definitions of the result-producing instructions the data-flow assertions
/// trace through, keyed by result id.
fn definitions(words: &[u32]) -> std::collections::HashMap<u32, (Op, &[u32])> {
    instructions(words)
        .filter(|(op, args)| {
            matches!(
                op,
                Op::Variable
                    | Op::Load
                    | Op::AccessChain
                    | Op::CompositeConstruct
                    | Op::CompositeExtract
                    | Op::CopyObject
                    | Op::FOrdEqual
                    | Op::FOrdNotEqual
                    | Op::FUnordEqual
                    | Op::FUnordNotEqual
                    | Op::LogicalAnd
                    | Op::LogicalOr
                    | Op::LogicalNot
                    | Op::All
                    | Op::Any
                    | Op::Select
                    | Op::FunctionCall
            ) && args.len() >= 2
        })
        .map(|(op, args)| (args[1], (op, args)))
        .collect()
}

/// Every instruction reachable backwards from `root` through result
/// operands. A load from a function-local variable continues through the
/// objects stored into that variable, so a value spilled to a local (a
/// boolean, an inout/out argument) keeps its data flow.
fn traced<'a>(
    words: &[u32],
    defs: &std::collections::HashMap<u32, (Op, &'a [u32])>,
    root: u32,
) -> Vec<(Op, &'a [u32])> {
    let mut stores: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for (op, args) in instructions(words) {
        if op == Op::Store {
            stores.entry(args[0]).or_default().push(args[1]);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    let mut found = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(&(op, args)) = defs.get(&id) {
            found.push((op, args));
            stack.extend_from_slice(&args[2..]);
            if op == Op::Load
                && let Some(objects) = stores.get(&args[2])
            {
                stack.extend_from_slice(objects);
            }
        }
    }
    found
}

fn constant_value(words: &[u32], id: u32) -> Option<u32> {
    instructions(words)
        .find_map(|(op, args)| (op == Op::Constant && args[1] == id).then(|| args[2]))
}

/// The block member a store writes. The store pointer's outermost access
/// chain starts at that member; the chain must root at the block variable
/// itself (possibly through the one-member wrapper struct the block type is
/// nested in), not at a function-local variable.
fn stored_block_member(
    defs: &std::collections::HashMap<u32, (Op, &[u32])>,
    words: &[u32],
    pointer: u32,
) -> Option<u32> {
    let &(op, args) = defs.get(&pointer)?;
    if op != Op::AccessChain {
        return None;
    }
    let member = constant_value(words, args[3])?;
    let mut current = args[2];
    loop {
        let &(op, args) = defs.get(&current)?;
        match op {
            Op::Variable => {
                // StorageClass Uniform or StorageBuffer.
                return (args[2] == 2 || args[2] == 12).then_some(member);
            }
            Op::AccessChain => current = args[2],
            _ => return None,
        }
    }
}

/// Stores into block member `member`, as (pointer, stored object) pairs.
fn block_member_stores<'a>(
    defs: &std::collections::HashMap<u32, (Op, &'a [u32])>,
    words: &'a [u32],
    member: u32,
) -> Vec<&'a [u32]> {
    instructions(words)
        .filter(|(op, _)| *op == Op::Store)
        .filter(|(_, args)| stored_block_member(defs, words, args[0]) == Some(member))
        .map(|(_, args)| args)
        .collect()
}

/// (equal, not-equal, logical-not, logical-and, all, logical-or, any)
/// counts in the data flow behind one boolean condition: the shape of an
/// aggregate equality reduction. A reduction that drops a member or compares
/// the wrong operands changes these counts.
fn reduction_counts(
    words: &[u32],
    defs: &std::collections::HashMap<u32, (Op, &[u32])>,
    condition: u32,
) -> (usize, usize, usize, usize, usize, usize, usize) {
    let ops = traced(words, defs, condition);
    let count = |want: Op| ops.iter().filter(|(op, _)| *op == want).count();
    (
        count(Op::FOrdEqual) + count(Op::FUnordEqual),
        count(Op::FOrdNotEqual) + count(Op::FUnordNotEqual),
        count(Op::LogicalNot),
        count(Op::LogicalAnd),
        count(Op::All),
        count(Op::LogicalOr),
        count(Op::Any),
    )
}

/// The equality reduction behind a shader's boolean result: trace every
/// branch/select condition and keep the one carrying the most comparisons
/// (other conditions, e.g. a float ternary, carry none).
fn equality_reduction(words: &[u32]) -> (usize, usize, usize, usize, usize, usize, usize) {
    let defs = definitions(words);
    let conditions = instructions(words).filter_map(|(op, args)| match op {
        Op::BranchConditional => Some(args[0]),
        Op::Select => Some(args[2]),
        _ => None,
    });
    conditions
        .map(|condition| reduction_counts(words, &defs, condition))
        .max_by_key(|counts| counts.0 + counts.1)
        .unwrap()
}

fn member_decoration(words: &[u32], ty: u32, member: u32, kind: Decoration) -> u32 {
    instructions(words)
        .find(|(op, args)| {
            *op == Op::MemberDecorate && args.starts_with(&[ty, member, kind as u32])
        })
        .unwrap()
        .1[3]
}

#[test]
fn spirv_layouts_belong_to_nested_buffer_members_and_not_shader_scratch() {
    use spirv::StorageClass;

    let source = r#"#version 450
        layout(local_size_x=1) in;
        struct Item { mat4 basis; uint value; };
        layout(set=0, binding=0, std430) buffer Output { Item items[2]; };
        shared uint scratch[32];
        uint cache[4];
        struct Local { mat2 transform; };
        void main() {
            Local local;
            local.transform = mat2(items[0].basis);
            cache[0] = uint(local.transform[0][0]);
            scratch[0] = cache[0];
            items[1].value = scratch[0];
        }
    "#;
    let module = parse_glsl(&naga::ShaderStage::Compute.into(), source).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    for lang_version in [(1, 3), (1, 6)] {
        let options = spv::Options {
            lang_version,
            ..Default::default()
        };
        let words = spv::write_vec(&module, &info, &options, None).unwrap();
        let ty = |op, id| {
            instructions(&words)
                .find(|(kind, args)| *kind == op && args[0] == id)
                .unwrap()
                .1
        };
        for space in [
            StorageClass::Function,
            StorageClass::Private,
            StorageClass::Workgroup,
        ] {
            let mut vars = instructions(&words)
                .filter(|(op, args)| *op == Op::Variable && args[2] == space as u32)
                .peekable();
            assert!(vars.peek().is_some(), "expected a {space:?} variable");
            for (_, var) in vars {
                let id = ty(Op::TypePointer, var[0])[2];
                assert!(
                    !instructions(&words).any(|(op, args)| {
                        (op == Op::Decorate
                            && args.starts_with(&[id, Decoration::ArrayStride as u32]))
                            || (op == Op::MemberDecorate
                                && args[0] == id
                                && matches!(
                                    Decoration::from_u32(args[2]),
                                    Some(Decoration::Offset | Decoration::MatrixStride)
                                ))
                    }),
                    "{space:?} variable type %{id} has explicit layout"
                );
            }
        }
        // In std430 each Item has a 64-byte mat4, a uint and padding to the next 16 bytes.
        let (_, stride) = instructions(&words)
            .find(|(op, args)| *op == Op::Decorate && args[1] == Decoration::ArrayStride as u32)
            .unwrap();
        assert_eq!(stride[2], 80);
        let item = ty(Op::TypeArray, stride[0])[1];
        assert_eq!(
            member_decoration(&words, item, 0, Decoration::MatrixStride),
            16
        );
        assert_eq!(member_decoration(&words, item, 1, Decoration::Offset), 64);
    }
}

/// Trace the matrix operand of each product to the uniform indices loaded for each column.
/// Multiplying by an all-ones vector alone cannot distinguish a permutation of the columns.
fn assert_matrix_columns(words: &[u32], columns: usize) {
    // These instructions all start with a result type and a result id.
    let operands = |op, id| {
        let (_, args) = instructions(words)
            .find(|(kind, args)| *kind == op && args[1] == id)
            .unwrap_or_else(|| panic!("expected {op:?} producing %{id}"));
        &args[2..]
    };
    let mut sources = Vec::new();
    for (_, product) in instructions(words).filter(|(op, _)| *op == Op::MatrixTimesVector) {
        let matrix = operands(Op::CompositeConstruct, product[2]);
        assert_eq!(matrix.len(), columns);
        let mut source = None;
        for (i, &column) in matrix.iter().enumerate() {
            let pointer = operands(Op::Load, column)[0];
            let chain = operands(Op::AccessChain, pointer);
            let (&index, base) = chain.split_last().unwrap();
            assert_eq!(operands(Op::Constant, index), [i as u32]);
            assert_eq!(*source.get_or_insert(base), base, "mixed matrix sources");
        }
        let indices = &source.unwrap()[1..]; // skip the uniform block pointer
        sources.push(
            indices
                .iter()
                .map(|&id| operands(Op::Constant, id)[0])
                .collect::<Vec<_>>(),
        );
    }
    sources.sort_unstable();
    assert_eq!(sources, [vec![1], vec![3, 0, 1, 1]]); // direct, items[0].pair[1]
}

#[test]
fn std140_two_row_matrices_keep_padded_columns_and_nested_array_strides() {
    for (matrix, columns, matrix_bytes, item_bytes) in [
        ("mat2", 2, 32, 96),
        ("mat3x2", 3, 48, 128),
        ("mat4x2", 4, 64, 160),
    ] {
        let words = fragment(&format!(
            "struct Item {{ float lead; {matrix} pair[2]; float tail; }};
             layout(std140, binding=0) uniform U {{
                 float before; {matrix} direct; float next; Item items[2]; float after;
             }};
             layout(location=0) flat in int col;
             void main() {{
                 vec2 v = direct[col] + items[1].pair[1][1];
                 v += direct * vec{columns}(1.0) + items[0].pair[1] * vec{columns}(1.0);
                 color = v.x + v.y + direct[1][1] + next + items[1].tail + after;
             }}"
        ));
        let array = |id| {
            let (_, ty) = instructions(&words)
                .find(|(op, args)| *op == Op::TypeArray && args[0] == id)
                .unwrap();
            let (_, stride) = instructions(&words)
                .find(|(op, args)| {
                    *op == Op::Decorate && args.starts_with(&[id, Decoration::ArrayStride as u32])
                })
                .unwrap();
            (ty[1], stride[2])
        };
        let offset = |id, member| member_decoration(&words, id, member, Decoration::Offset);
        let (_, block) = instructions(&words)
            .find(|(op, args)| *op == Op::TypeStruct && args.len() == 6)
            .unwrap();
        assert_eq!(offset(block[0], 1), 16);
        assert_eq!(array(block[2]).1, 16);
        assert_eq!(offset(block[0], 2), 16 + matrix_bytes);
        assert_eq!(offset(block[0], 3), 32 + matrix_bytes);
        assert_eq!(offset(block[0], 4), 32 + matrix_bytes + 2 * item_bytes);

        let (item_id, stride) = array(block[4]);
        assert_eq!(stride, item_bytes);
        let (_, item) = instructions(&words)
            .find(|(op, args)| *op == Op::TypeStruct && args[0] == item_id)
            .unwrap();
        assert_eq!(offset(item_id, 1), 16);
        let (element, stride) = array(item[2]);
        assert_eq!(stride, matrix_bytes);
        assert_eq!(array(element).1, 16);
        assert_eq!(offset(item_id, 2), 16 + 2 * matrix_bytes);
        assert_matrix_columns(&words, columns);
    }
}

#[test]
fn std140_whole_aggregate_copies_with_two_row_matrices() {
    // Copying a whole struct/array out of the block must rebuild the declared
    // value type, not load the padded in-memory type into a local.
    let words = fragment(
        "struct Item { float lead; mat3x2 m; float tail; };
         layout(std140, binding=0) uniform U { Item item; mat2 pair[2]; } u;
         void main() {
             Item it = u.item;
             mat2 p[2] = u.pair;
             color = it.lead + it.m[0].x + p[1][1].y + it.tail;
         }",
    );
    // Both copies are rebuilt values: composite constructs assembled from the
    // loaded members, stored into the two locals.
    let constructs = instructions(&words)
        .filter(|(op, _)| *op == Op::CompositeConstruct)
        .count();
    assert!(
        constructs >= 2,
        "expected CompositeConstruct rebuilds of the struct and array copies, got {constructs}"
    );
    let local_stores = instructions(&words)
        .filter(|(op, args)| {
            *op == Op::Store
                && matches!(definitions(&words).get(&args[0]), Some(&(Op::Variable, _)))
        })
        .count();
    assert!(
        local_stores >= 2,
        "expected stores of both whole copies into locals, got {local_stores}"
    );
}

#[test]
fn std140_aggregate_values_keep_declared_type_in_every_context() {
    // The rebuilt declared type must also serve as a function argument and
    // result, a ternary branch, and an equality operand, and nested or
    // merely padded aggregates copy whole too.
    let words = fragment(
        "struct Item { float lead; mat3x2 m; float tail; };
         layout(std140, binding=0) uniform U {
             Item item; Item items[2]; float weights[2];
         } u;
         float pick(Item it) { return it.m[1].y; }
         Item make() { return u.item; }
         void main() {
             Item a = make();
             Item b = u.items[int(a.lead)];
             float w[2] = u.weights;
             Item c = a.lead > 0.0 ? u.item : a;
             bool same = u.item == a && u.weights == w && u.item != b;
             color = pick(u.item) + b.tail + w[1] + c.lead + (same ? 1.0 : 0.0);
         }",
    );
    // The equality operands are whole aggregates, so `same` must be a
    // memberwise reduction, not a single comparison: the struct comparison
    // alone covers lead, the three mat3x2 columns and tail, the array
    // comparison both elements, and the `!=` re-runs the struct comparison
    // under a negation. Calibrate the struct and array reductions on their
    // own first, then require the combined expression to contain both.
    let header = "struct Item { float lead; mat3x2 m; float tail; };
         layout(std140, binding=0) uniform U {
             Item item; Item items[2]; float weights[2];
         } u;";
    let struct_eq = equality_reduction(&fragment(&format!(
        "{header}
         void main() {{
             Item a = u.item;
             color = u.item == a ? 1.0 : 0.0;
         }}"
    )));
    let array_eq = equality_reduction(&fragment(&format!(
        "{header}
         void main() {{
             float w[2] = u.weights;
             color = u.weights == w ? 1.0 : 0.0;
         }}"
    )));
    let struct_ne = equality_reduction(&fragment(&format!(
        "{header}
         void main() {{
             Item b = u.items[0];
             color = u.item != b ? 1.0 : 0.0;
         }}"
    )));
    // Counts are (equal, not-equal, not, and, all, or, any) in the traced
    // reduction: the struct compares lead, the three mat3x2 columns (vector
    // compares reduced with All) and tail; the array compares both elements;
    // `!=` re-runs the struct comparison as unordered not-equals reduced
    // with Any/Or.
    assert_eq!(
        struct_eq,
        (5, 0, 0, 4, 3, 0, 0),
        "struct equality reduction"
    );
    assert_eq!(array_eq, (2, 0, 0, 1, 0, 0, 0), "array equality reduction");
    assert_eq!(
        struct_ne,
        (0, 5, 0, 0, 0, 4, 3),
        "struct inequality reduction"
    );
    assert_eq!(
        equality_reduction(&words),
        (7, 5, 0, 7, 3, 4, 3),
        "combined equality reduction must contain the struct, array and \
         negated struct reductions"
    );
}

#[test]
fn std430_two_row_and_std140_three_row_matrices_keep_native_strides() {
    let words = fragment(
        "layout(std430, binding=0) readonly buffer S { mat3x2 compact; float end; } s;
         layout(std140, binding=1) uniform U { mat3 basis; float end; } u;
         void main() { color = s.compact[2].x + s.end + u.basis[1].z + u.end; }",
    );
    let mut layouts = instructions(&words)
        .filter(|(op, args)| {
            *op == Op::MemberDecorate && args[2] == Decoration::MatrixStride as u32
        })
        .map(|(_, args)| {
            (
                args[3],
                member_decoration(&words, args[0], 1, Decoration::Offset),
            )
        })
        .collect::<Vec<_>>();
    layouts.sort_unstable();
    assert_eq!(layouts, [(8, 24), (16, 48)]);
}

#[test]
fn float_inequality_includes_nan() {
    let words = fragment(
        "layout(location=0) in float x;
         void main() { color = x != x ? 1.0 : 0.0; }",
    );
    assert!(instructions(&words).any(|(op, _)| op == Op::FUnordNotEqual));
}

#[test]
fn image_atomic_returns_the_value_from_the_update() {
    let words = fragment(
        "layout(binding=0, r32ui) uniform uimage2D img;
         void main() { color = float(imageAtomicAdd(img, ivec2(0), 1u)); }",
    );
    let (_, add) = instructions(&words)
        .find(|(op, _)| *op == Op::AtomicIAdd)
        .unwrap();
    let (_, convert) = instructions(&words)
        .find(|(op, _)| *op == Op::ConvertUToF)
        .unwrap();
    assert_eq!(
        convert[2], add[1],
        "the conversion must consume the atomic result"
    );
    assert!(!instructions(&words).any(|(op, _)| op == Op::ImageRead));
}

const ATOMIC_SHADER: &str = "
    layout(binding=0, r32ui) uniform uimage2D img;
    layout(location=0) flat in ivec2 coord;
    void main() { color = float(imageAtomicAdd(img, coord, 1u)); }";

#[test]
fn restricted_atomic_uses_the_bounded_coordinate() {
    let words = fragment_with_policy(ATOMIC_SHADER, BoundsCheckPolicy::Restrict);
    let mut code = instructions(&words);
    let (_, size) = code.find(|(op, _)| *op == Op::ImageQuerySize).unwrap();
    let (_, limit) = code.find(|(op, _)| *op == Op::ISub).unwrap();
    assert_eq!(limit[2], size[1]);
    let (_, bounded) = code
        .find(|(op, args)| *op == Op::ExtInst && args[3] == spirv::GlslStd450Op::UMin as u32)
        .unwrap();
    assert_eq!(bounded[5], limit[1]);
    let (_, pointer) = code.find(|(op, _)| *op == Op::ImageTexelPointer).unwrap();
    assert_eq!(pointer[3], bounded[1]);
}

#[test]
fn conditional_atomic_skips_the_update_and_returns_zero_out_of_bounds() {
    let words = fragment_with_policy(ATOMIC_SHADER, BoundsCheckPolicy::ReadZeroSkipWrite);
    let mut code = instructions(&words);
    let (_, branch) = code.find(|(op, _)| *op == Op::BranchConditional).unwrap();
    let (_, update) = code.find(|(op, _)| *op == Op::Label).unwrap();
    assert_eq!(branch[1], update[0]);
    let (_, add) = code.find(|(op, _)| *op == Op::AtomicIAdd).unwrap();
    let (_, merge) = code.find(|(op, _)| *op == Op::Label).unwrap();
    assert_eq!(branch[2], merge[0]);
    let (_, phi) = code.find(|(op, _)| *op == Op::Phi).unwrap();
    let (_, zero) = instructions(&words)
        .find(|(op, args)| *op == Op::ConstantNull && args[0] == phi[0])
        .unwrap();
    let (incoming, _) = phi[2..].as_chunks::<2>();
    assert!(incoming.contains(&[add[1], update[0]]));
    assert!(incoming.iter().any(|pair| pair[0] == zero[1]));
    let (_, convert) = code.find(|(op, _)| *op == Op::ConvertUToF).unwrap();
    assert_eq!(convert[2], phi[1]);
}

#[test]
fn shared_switch_body_falls_through_to_the_next_case() {
    let words = fragment(
        "layout(location=0) flat in int selector;
         void main() {
             color = 0.0;
             switch (selector) {
                 case 0:
                 case 1: color = 1.0;
                 case 2: color += 2.0; break;
                 default: color = -1.0;
             }
         }",
    );
    let mut code = instructions(&words);
    let (_, switch) = code.find(|(op, _)| *op == Op::Switch).unwrap();
    let (cases, _) = switch[2..].as_chunks::<2>();
    let target = |value| cases.iter().find(|pair| pair[0] == value).unwrap()[1];
    let shared = target(0);
    assert_eq!(shared, target(1));
    assert_ne!(shared, target(2));
    code.find(|(op, args)| *op == Op::Label && args[0] == shared)
        .unwrap();
    let (_, branch) = code.find(|(op, _)| *op == Op::Branch).unwrap();
    assert_eq!(branch[0], target(2));
}

#[test]
fn std140_storage_whole_aggregate_copies_and_stores() {
    // A std140 buffer block pads the same way a uniform block does, so whole
    // copies in both directions (including through inout/out parameters,
    // which spill to a local) must rebuild/decompose the declared type.
    // Each call gets its own block member: with a shared target the later
    // `b.item = it` store (or the second call) would mask a missing copy-out
    // from the first, so bumped/filled are written by nothing but the
    // copy-out of their own call.
    let words = fragment(
        "struct Item { float lead; float w[2]; float tail; };
         layout(std140, binding=0) buffer B {
             Item bumped; Item filled; Item item; float w[2];
         } b;
         void bump(inout Item it) { it.tail += 1.0; }
         void fill(out Item it) { it.lead = 2.0; }
         void main() {
             Item it = b.item;
             float x[2] = b.w;
             bump(b.bumped);
             fill(b.filled);
             b.item = it;
             b.w = x;
             color = it.lead + it.w[0] + x[1];
         }",
    );
    let defs = definitions(&words);
    // The pointers handed to the two calls: copy-out loads the spilled local
    // back and stores it into the call's own block member.
    let call_args: Vec<u32> = instructions(&words)
        .filter(|(op, _)| *op == Op::FunctionCall)
        .flat_map(|(_, args)| args[3..].iter().copied())
        .collect();
    assert_eq!(call_args.len(), 2, "expected the bump and fill calls");
    for (member, call) in [(0, "bump"), (1, "fill")] {
        let stores = block_member_stores(&defs, &words, member);
        assert!(
            !stores.is_empty(),
            "missing copy-out store into block member {member} from {call}"
        );
        assert!(
            stores.iter().any(|store| {
                traced(&words, &defs, store[1])
                    .iter()
                    .any(|(op, args)| *op == Op::Load && call_args.contains(&args[2]))
            }),
            "copy-out into block member {member} must store the value loaded \
             back from the {call} argument local"
        );
    }
    // The plain whole-value stores decompose into the remaining members too.
    assert!(
        !block_member_stores(&defs, &words, 2).is_empty(),
        "missing store of the whole struct copy into b.item"
    );
    assert!(
        !block_member_stores(&defs, &words, 3).is_empty(),
        "missing store of the whole array copy into b.w"
    );
}

#[test]
fn std140_whole_aggregate_copies_from_block_arrays_and_globals() {
    // Block arrays, anonymous blocks, nested arrays, and a global
    // initializer all reach the same whole-load path.
    let words = fragment(
        "struct Item { float lead; mat3x2 m; float tail; };
         layout(std140, binding=0) uniform U { Item items[2][2]; } u[2];
         layout(std140, binding=1) uniform V { Item vitem; };
         Item g = vitem;
         void main() {
             Item items[2][2] = u[1].items;
             color = items[1][1].m[0].x + g.lead + g.tail;
         }",
    );
    let constructs = instructions(&words)
        .filter(|(op, _)| *op == Op::CompositeConstruct)
        .count();
    assert!(
        constructs >= 1,
        "expected CompositeConstruct rebuilds of the whole copies, got {constructs}"
    );
}

#[test]
fn std140_storage_whole_copy_with_atomic_member() {
    // The declared-type rebuild must not disturb atomic upgrades of members.
    let words = fragment(
        "struct Item { int count; int w[2]; float tail; };
         layout(std140, binding=0) buffer B { Item item; } b;
         void main() {
             int old = atomicAdd(b.item.count, 1);
             Item it = b.item;
             b.item = it;
             color = float(old + it.count + it.w[1]) + it.tail;
         }",
    );
    assert!(
        instructions(&words).any(|(op, _)| op == Op::AtomicIAdd),
        "the atomic member update must survive the whole copy"
    );
    let defs = definitions(&words);
    assert!(
        !block_member_stores(&defs, &words, 0).is_empty(),
        "missing store of the whole struct copy back into b.item"
    );
}
