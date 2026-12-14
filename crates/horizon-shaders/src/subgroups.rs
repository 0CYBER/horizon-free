//! Detection of subgroup operations, built-ins, and subgroup barriers in translated naga modules.

/// Whether `module` uses any subgroup built-in, expression, statement, or subgroup barrier
/// (including inside nested blocks, branches, loops, and switches).
pub fn module_uses_subgroup(module: &naga::Module) -> bool {
    let is_subgroup_builtin = |binding: &Option<naga::Binding>| {
        matches!(
            binding,
            Some(naga::Binding::BuiltIn(
                naga::BuiltIn::SubgroupSize
                    | naga::BuiltIn::SubgroupInvocationId
                    | naga::BuiltIn::NumSubgroups
                    | naga::BuiltIn::SubgroupId
            ))
        )
    };
    if module.types.iter().any(|(_, ty)| {
        matches!(
            &ty.inner,
            naga::TypeInner::Struct { members, .. }
                if members.iter().any(|m| is_subgroup_builtin(&m.binding))
        )
    }) {
        return true;
    }
    fn block_uses_subgroup(block: &naga::Block) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::SubgroupBallot { .. }
            | naga::Statement::SubgroupCollectiveOperation { .. }
            | naga::Statement::SubgroupGather { .. } => true,
            naga::Statement::ControlBarrier(barrier) | naga::Statement::MemoryBarrier(barrier) => {
                barrier.contains(naga::Barrier::SUB_GROUP)
            }
            naga::Statement::Block(inner) => block_uses_subgroup(inner),
            naga::Statement::If { accept, reject, .. } => {
                block_uses_subgroup(accept) || block_uses_subgroup(reject)
            }
            naga::Statement::Switch { cases, .. } => {
                cases.iter().any(|c| block_uses_subgroup(&c.body))
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => block_uses_subgroup(body) || block_uses_subgroup(continuing),
            _ => false,
        })
    }
    let function_uses_subgroup = |f: &naga::Function| {
        f.arguments.iter().any(|a| is_subgroup_builtin(&a.binding))
            || f.result
                .as_ref()
                .is_some_and(|r| is_subgroup_builtin(&r.binding))
            || f.expressions.iter().any(|(_, expr)| {
                matches!(
                    expr,
                    naga::Expression::SubgroupBallotResult
                        | naga::Expression::SubgroupOperationResult { .. }
                )
            })
            || block_uses_subgroup(&f.body)
    };
    module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|e| &e.function))
        .any(function_uses_subgroup)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;

    use super::module_uses_subgroup;
    use crate::{Macros, Pack, preprocess, translate_compute};

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, content) in files {
                writer
                    .start_file(*name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(content.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn a_subgroup_barrier_alone_sets_uses_subgroup() {
        let compile_csh = |body: &str| {
            let csh = format!(
                "#version 460\n\
                 #extension GL_KHR_shader_subgroup_basic : enable\n\
                 layout(local_size_x = 32, local_size_y = 1, local_size_z = 1) in;\n\
                 layout(r32ui) uniform uimage2D colorimg4;\n\
                 void main() {{\n\
                     uint i = gl_LocalInvocationID.x;\n\
                     {body}\n\
                     imageStore(colorimg4, ivec2(int(i), 0), uvec4(i));\n\
                 }}\n"
            );
            let pack =
                Pack::from_zip_bytes("P.zip", zip(&[("shaders/deferred_a.csh", &csh)])).unwrap();
            translate_compute(&preprocess(&pack, "deferred_a.csh", &Macros::standard()))
                .unwrap_or_else(|e| panic!("{e:?}"))
        };

        // Top-level subgroupBarrier().
        let top = compile_csh("subgroupBarrier();");
        assert!(module_uses_subgroup(&top.module));

        // Nested in an `if`.
        let in_if = compile_csh("if (i < 16u) { subgroupBarrier(); }");
        assert!(module_uses_subgroup(&in_if.module));

        // Nested in a `for` loop with an inner block.
        let in_for = compile_csh("for (uint k = 0u; k < 2u; k++) { { subgroupBarrier(); } }");
        assert!(module_uses_subgroup(&in_for.module));

        // Nested in a `switch` case.
        let in_switch =
            compile_csh("switch (i) { case 0u: subgroupBarrier(); break; default: break; }");
        assert!(module_uses_subgroup(&in_switch.module));

        // Plain workgroup `barrier()` does not count as subgroup usage.
        let plain = compile_csh("barrier();");
        assert!(!module_uses_subgroup(&plain.module));
    }
}
