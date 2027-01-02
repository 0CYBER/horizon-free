fn main() {
    let root =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    // Include fragments at the original lexical scope: public fixture paths and
    // test names stay stable. A new method group adds only its own file.
    for area in ["blocks", "shared"] {
        let directory = root.join(format!("crates/horizon-mod-api/src/parts/{area}_fixtures"));
        println!("cargo:rerun-if-changed={}", directory.display());
        let mut paths: Vec<_> = std::fs::read_dir(&directory)
            .expect("reading Part fixture directory")
            .map(|entry| entry.expect("reading Part fixture entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "empty Part fixture directory: {area}");
        let mut includes = String::new();
        for path in paths {
            println!("cargo:rerun-if-changed={}", path.display());
            includes.push_str(&format!("include!({:?});\n", path));
        }
        std::fs::write(out_dir.join(format!("{area}_fixtures.rs")), includes)
            .expect("writing Part fixture includes");
    }
    // Keep this in step with wire::wire_guest in lib.rs. Use Cargo's target arch, not
    // cfg!(target_arch): this build script runs on the host even for a Wasm mod.
    // The SDK archive compares the full generated sources across native/default, Wasm and
    // native/all-features builds; keep that export independent of the consumer's feature set.
    println!("cargo:rerun-if-env-changed=HORIZON_SDK_API_SOURCE");
    let guest = std::env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target arch") == "wasm32"
        || std::env::var_os("CARGO_FEATURE_WASM_GUEST").is_some()
        || std::env::var("HORIZON_SDK_API_SOURCE").as_deref() == Ok("1");
    if guest {
        horizon_mod_api_gen::generate(&root, &out_dir, horizon_mod_api_gen::Target::Api)
    } else {
        horizon_mod_api_gen::generate_api_registration(&root, &out_dir)
    }
    .expect("generating the mod API");
}
