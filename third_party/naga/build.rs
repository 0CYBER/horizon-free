fn main() {
    // With no input declared, Cargo reruns this when the package's newest file date differs at all: a testbox, which
    // shares one checkout between two of main's build folders, would rebuild everything above.
    println!("cargo:rerun-if-changed=build.rs");
    cfg_aliases::cfg_aliases! {
        dot_out: { feature = "dot-out" },
        glsl_out: { feature = "glsl-out" },
        hlsl_out: { any(feature = "hlsl-out", all(target_os = "windows", feature = "hlsl-out-if-target-windows")) },
        msl_out: { any(feature = "msl-out", all(target_vendor = "apple", feature = "msl-out-if-target-apple")) },
        spv_out: { feature = "spv-out" },
        wgsl_out: { feature = "wgsl-out" },
        std: { any(test, feature = "stderr", feature = "fs", feature = "arbitrary") },
        no_std: { not(std) },
    }
}
