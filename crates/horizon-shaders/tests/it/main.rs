//! The integration tests of this crate, linked into one binary: a binary per file linked the crate and its
//! dependencies again for every file. A new test file goes in this folder with a `mod` line here.

mod array_declarators;
mod array_initializer_lists;
mod atomic_member_reads;
mod callable_macro_boundary;
mod global_constant_division;
mod glsl_limits;
mod glsl_nesting;
mod kill_slice;
mod kill_slice_ir;
mod legacy_texture_size;
mod length_array_sizes;
mod local_constants;
mod mip_reads;
mod naga_glsl_atomics;
mod naga_glsl_global_initializers;
mod naga_glsl_hidden_types;
mod naga_glsl_overloads;
mod naga_glsl_precision_members;
mod naga_hlsl_offsets;
mod naga_hlsl_zero_lod;
mod naga_msl_invariant;
mod naga_spv_bounded_loops;
mod naga_spv_glsl;
mod pack_compat;
mod post_coverage;
mod real_packs;
mod required_blending;
mod reversed_culling_feature;
mod shadow_split;
mod signed_builtin_indices;
mod sky_visibility;
mod stage_local_reachability;
mod terrain_fade;
mod translator_fuzzer;
mod uniform_initial_values;
