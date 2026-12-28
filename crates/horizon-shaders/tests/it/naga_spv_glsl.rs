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

fn member_decoration(words: &[u32], ty: u32, member: u32, kind: Decoration) -> u32 {
    instructions(words)
        .find(|(op, args)| {
            *op == Op::MemberDecorate && args.starts_with(&[ty, member, kind as u32])
        })
        .unwrap()
        .1[3]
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
