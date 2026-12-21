use super::rewrite;
use crate::pack::tests::zip;
use crate::{Macros, Pack, preprocess};

fn run(source: &str) -> (Option<String>, Vec<super::Error>) {
    let pack = Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", source)])).unwrap();
    let stage = preprocess(&pack, "deferred_a.csh", &Macros::standard());
    let (rewritten, errors) = rewrite(&stage);
    (rewritten.map(|p| p.code), errors)
}

#[test]
fn preserves_line_count_on_multiline_layout_qualifier() {
    let source = "#version 460\n\
                      layout(local_size_x = 64) in;\n\
                      layout(std430, binding = 1) buffer Lists {\n\
                          uint count;\n\
                          layout(\n\
                              offset = 1024\n\
                          ) uint items[];\n\
                      } lists;\n\
                      void main() {}\n";
    let (out, errors) = run(source);
    assert!(errors.is_empty(), "{errors:?}");
    let out = out.unwrap();
    assert_eq!(out.lines().count(), source.lines().count(), "{out}");
    assert!(out.contains("uint hz_pad_0[255];"), "{out}");
    assert!(!out.contains("offset"), "{out}");
}

#[test]
fn rejects_invalid_misaligned_and_overlapping_offsets() {
    let cases = [
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset = -4) uint b; };",
            "not a constant non-negative byte offset",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset = UNDEF) uint b; };",
            "not a constant non-negative byte offset",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset = 1025) uint b; };",
            "not aligned to 4 bytes",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset = 8) vec4 b; };",
            "not aligned to 16 bytes",
        ),
        (
            "layout(std140, binding = 1) buffer B { uint a; layout(offset = 8) uint b[2]; };",
            "not aligned to 16 bytes",
        ),
        (
            "layout(std430, binding = 1) buffer B { vec3 a; layout(offset = 8) uint b; };",
            "overlaps previous member ending at byte 12",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a[]; layout(offset = 64) uint b; };",
            "unknown size",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset) uint b; };",
            "needs a value",
        ),
        (
            "layout(std430, binding = 1) buffer B { uint a; layout(offset = 16, align = 3) uint b; };",
            "positive power of two",
        ),
    ];
    for (block, expected) in cases {
        let src =
            format!("#version 460\nlayout(local_size_x = 1) in;\n{block}\nvoid main() {{}}\n");
        let (_, errors) = run(&src);
        assert!(
            errors.iter().any(|e| e.message.contains(expected)),
            "expected {expected:?} for {block}, got {errors:?}"
        );
    }
}

#[test]
fn no_change_without_offset_qualifier() {
    let src = "#version 460\nlayout(local_size_x = 1) in;\n\
                   layout(std430, binding = 1) buffer B { uint a; uint b[]; };\nvoid main() {}\n";
    let (out, errors) = run(src);
    assert!(out.is_none());
    assert!(errors.is_empty());
}

#[test]
fn std140_uniform_block_offset_uses_exact_scalar_and_vec4_padding() {
    let src = "#version 460\n\
                   layout(std140, binding = 0) uniform Frame {\n\
                       uint count;\n\
                       layout(offset = 12) uint small;\n\
                       layout(offset = 1024) vec4 items[2];\n\
                   } frame;\n\
                   void main() {}\n";
    let (out, errors) = run(src);
    assert!(errors.is_empty(), "{errors:?}");
    let out = out.unwrap();
    assert_eq!(out.lines().count(), src.lines().count(), "{out}");
    assert!(out.contains("uint hz_pad_0_s; uint hz_pad_1_s;"), "{out}");
    assert!(out.contains("uvec4 hz_pad_2_v[63];"), "{out}");
    assert!(!out.contains("offset"), "{out}");
}

#[test]
fn align_rounds_offset_up_after_validating_base_alignment() {
    let src = "#version 460\n\
                   layout(local_size_x = 1) in;\n\
                   layout(std430, binding = 1) buffer B {\n\
                       layout(offset = 4, align = 16) uint value;\n\
                       layout(offset = 24) uint next;\n\
                   } b;\n\
                   void main() {}\n";
    let (out, errors) = run(src);
    assert!(errors.is_empty(), "{errors:?}");
    let out = out.unwrap();
    assert!(out.contains("uint hz_pad_0[4];"), "{out}");
    assert!(out.contains("uint hz_pad_1;"), "{out}");

    // Invalid base alignment is still rejected even when `align` is set.
    let bad_base = "#version 460\nlayout(local_size_x = 1) in;\n\
                        layout(std430, binding = 1) buffer B { layout(offset = 5, align = 16) uint v; };\n\
                        void main() {}\n";
    let (_, errors) = run(bad_base);
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("not aligned to 4 bytes")),
        "{errors:?}"
    );

    // Requested offset overlapping previous member is still rejected even if `align` rounds past it.
    let overlap = "#version 460\nlayout(local_size_x = 1) in;\n\
                       layout(std430, binding = 1) buffer B { vec3 a; layout(offset = 8, align = 16) uint b; };\n\
                       void main() {}\n";
    let (_, errors) = run(overlap);
    assert!(
        errors.iter().any(|e| e
            .message
            .contains("overlaps previous member ending at byte 12")),
        "{errors:?}"
    );

    // Rounding `offset` up to `align` past u32::MAX returns a located error.
    let overflow = "#version 460\nlayout(local_size_x = 1) in;\n\
                        layout(std430, binding = 1) buffer B { layout(offset = 4294967284u, align = 16) uint v; };\n\
                        void main() {}\n";
    let (_, errors) = run(overflow);
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("overflows 32-bit offset")),
        "{errors:?}"
    );
}

#[test]
fn rejects_row_major_with_layout_offset() {
    let cases = [
        "layout(std430, binding = 1) buffer B { layout(offset = 16, row_major) mat2x3 m; uint tail; };",
        "layout(row_major, std430, binding = 1) buffer B { uint a; layout(offset = 16) mat2x3 m; uint tail; };",
        "layout(std430, binding = 1) buffer B { layout(offset = 16) layout(row_major) mat2x3 m; uint tail; };",
        "layout(std430, binding = 1) buffer B { layout(row_major) mat2x3 m; layout(offset = 64) uint tail; };",
        "layout(std430, binding = 1) buffer B { layout(offset = 16) row_major mat2x3 m; uint tail; };",
    ];
    for block in cases {
        let src =
            format!("#version 460\nlayout(local_size_x = 1) in;\n{block}\nvoid main() {{}}\n");
        let (_, errors) = run(&src);
        assert!(
            errors.iter().any(|e| e.message.contains("row_major")),
            "expected row_major error for {block}, got {errors:?}"
        );
    }

    // Explicit `column_major` override matches naga's storage order and is accepted.
    let ok = "#version 460\nlayout(local_size_x = 1) in;\n\
                  layout(row_major, std430, binding = 1) buffer B {\n\
                      layout(offset = 16, column_major) mat2x3 m;\n\
                      layout(offset = 48) uint tail;\n\
                  };\nvoid main() {}\n";
    let (out, errors) = run(ok);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(out.is_some());
}

#[test]
fn merges_multiple_layout_qualifiers_on_one_member() {
    for quals in [
        "layout(offset = 4) layout(align = 16)",
        "layout(align = 16) layout(offset = 4)",
    ] {
        let src = format!(
            "#version 460\nlayout(local_size_x = 1) in;\n\
                 layout(std430, binding = 1) buffer B {{ {quals} uint value; }};\n\
                 void main() {{}}\n"
        );
        let (out, errors) = run(&src);
        assert!(errors.is_empty(), "{quals}: {errors:?}");
        let out = out.unwrap();
        assert!(!out.contains("layout(offset"), "{quals}: {out}");
        assert!(!out.contains("layout(align"), "{quals}: {out}");
        assert!(out.contains("uint hz_pad_0[4];"), "{quals}: {out}");
    }
}

#[test]
fn caches_struct_layouts_on_diamond_dag() {
    use std::fmt::Write as _;
    let mut src = String::from("#version 460\nlayout(local_size_x = 1) in;\n");
    src.push_str("struct S0 { uint x; };\n");
    for k in 1..=24 {
        writeln!(src, "struct S{k} {{ S{} a; S{} b; }};", k - 1, k - 1).unwrap();
    }
    src.push_str(
        "layout(std430, binding = 1) buffer B { S24 big; layout(offset = 67108864) uint tail; };\n\
             void main() {}\n",
    );
    let (out, errors) = run(&src);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(out.is_some());
}

#[test]
fn std140_struct_alignment_validation_and_nested_rejection() {
    let misalign = "#version 460\nlayout(local_size_x = 1) in;\n\
                        struct S { uint x; };\n\
                        layout(std140, binding = 0) uniform U { layout(offset = 24) S s; };\n\
                        void main() {}\n";
    let (_, errors) = run(misalign);
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("not aligned to 16 bytes")),
        "{errors:?}"
    );

    let overlap = "#version 460\nlayout(local_size_x = 1) in;\n\
                       struct S { uint x; };\n\
                       layout(std140, binding = 0) uniform U { S s; layout(offset = 8) uint b; };\n\
                       void main() {}\n";
    let (_, errors) = run(overlap);
    assert!(
        errors.iter().any(|e| e
            .message
            .contains("overlaps previous member ending at byte 16")),
        "{errors:?}"
    );

    let nested = "#version 460\nlayout(local_size_x = 1) in;\n\
                      struct Inner { uint x; };\n\
                      struct Outer { uint a; Inner inner; };\n\
                      layout(std140, binding = 0) uniform U { Outer o; layout(offset = 32) uint b; };\n\
                      void main() {}\n";
    let (_, errors) = run(nested);
    assert!(
        errors.iter().any(|e| e.message.contains("nested struct")),
        "{errors:?}"
    );
}

#[test]
fn std140_padding_near_u32_max_errors_instead_of_overflowing() {
    let src = "#version 460\nlayout(local_size_x = 1) in;\n\
                   layout(std140, binding = 0) buffer B {\n\
                       layout(offset = 4294967280u) uint a;\n\
                       layout(offset = 4294967288u) uint b;\n\
                   };\nvoid main() {}\n";
    let (_, errors) = run(src);
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("overflows 32-bit std140 layout")),
        "{errors:?}"
    );
}
