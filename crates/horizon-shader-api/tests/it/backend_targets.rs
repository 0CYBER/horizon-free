//! Pins the engine's shipped SPIR-V, MSL, and HLSL backend targets in shader translation checks.

#[test]
fn the_check_pins_the_engines_backend_targets() {
    assert_eq!(horizon_shader_api::check::SPIRV_VERSION, (1, 3));
    assert_eq!(horizon_shader_api::check::MSL_VERSION, (2, 4));
    assert_eq!(
        horizon_shader_api::check::HLSL_SHADER_MODEL,
        naga::back::hlsl::ShaderModel::V6_0
    );
}

#[test]
fn subgroup_compute_shader_passes_all_backend_checks() {
    let check_wgsl = |src: &str| {
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{e}"));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .subgroup_operations(naga::valid::SubgroupOperationSet::all())
        .subgroup_stages(naga::valid::ShaderStages::COMPUTE)
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e}"));
        horizon_shader_api::check::translate_backends(&module, &info)
            .unwrap_or_else(|e| panic!("{e}"));
    };

    // Subgroup arithmetic plus a nested subgroupBarrier().
    check_wgsl(
        "@group(0) @binding(0) var<storage, read_write> out: array<u32>;\n\
         @compute @workgroup_size(32)\n\
         fn main(@builtin(local_invocation_id) lid: vec3<u32>) {\n\
             let sum = subgroupAdd(lid.x);\n\
             if (lid.x < 16u) {\n\
                 subgroupBarrier();\n\
             }\n\
             out[lid.x] = sum;\n\
         }\n",
    );

    // Subgroup barrier alone.
    check_wgsl(
        "@group(0) @binding(0) var<storage, read_write> out: array<u32>;\n\
         @compute @workgroup_size(32)\n\
         fn main(@builtin(local_invocation_id) lid: vec3<u32>) {\n\
             subgroupBarrier();\n\
             out[lid.x] = lid.x;\n\
         }\n",
    );
}
