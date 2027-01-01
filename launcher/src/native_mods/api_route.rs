//! Build each API-only native mod as its own Rust dylib from SDK metadata.
//! The executable is fixed and the engine archive is never read.
use super::{api, dependencies, prebuilt};
use crate::rust_toolchain::Toolchain;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The template the mods library is written from, in the `api` slice.
pub(super) const TEMPLATE: &str = "native_mod_entry.rs.template";
/// The folder of the runtime slice holding the fixed executable.
const BIN: &str = "bin";

pub(super) struct Options<'a> {
    pub verbose: bool,
    pub on_mod: &'a dyn Fn(&str, usize, usize),
}

/// Compile the mods in dependency order against API metadata and the runtime's dynamic
/// closure. Return the unchanged executable and its runtime libraries, followed by mod dylibs.
pub(super) fn compile(
    rust: &Toolchain,
    package: &prebuilt::Package,
    out: &Path,
    projects: &[api::Project<'_>],
    declared: &[Vec<dependencies::Dependency>],
    resolution: &dependencies::Resolution,
    options: Options<'_>,
) -> Result<(PathBuf, Vec<PathBuf>), super::Stopped> {
    let (runtime, api) = (package.runtime.as_path(), package.api.as_path());
    let sdk = prebuilt::identity(runtime)?;
    prebuilt::prepare_output(out)?;
    let deps = api.join("deps");
    let host = api.join("host");
    let runtime_deps = runtime.join("deps");
    let search =
        |edition: &str| prebuilt::rustc_with(rust, &[&deps, &host, &runtime_deps, out], edition);
    let libraries = prebuilt::sdk_libraries(&runtime_deps, projects)?;
    let mut rlibs = HashMap::new();
    for (n, &index) in resolution.order.iter().enumerate() {
        let project = &projects[index];
        (options.on_mod)(&project.bundle.manifest.id, n + 1, resolution.order.len());
        let (rlib, _) = prebuilt::compile_mod(
            project,
            &declared[index],
            out,
            search,
            |package| &libraries[package],
            &rlibs,
            &prebuilt::library_entry(
                &api::template(&api.join(TEMPLATE))?,
                &[&project.bundle.manifest],
                sdk.commit(),
                &project.bundle.manifest.id,
                &project.bundle.manifest.version.to_string(),
                &[],
            ),
            sdk.commit(),
            options.verbose,
        )
        .map_err(|error| super::Stopped::from(error).while_on(&project.bundle.manifest.id))?;
        rlibs.insert(project.bundle.manifest.id.as_str(), rlib);
    }
    let mut installed = prebuilt::runtime_libraries(rust, &sdk, runtime)?;
    for &index in &resolution.order {
        let id = projects[index].bundle.manifest.id.as_str();
        installed.push(rlibs.remove(id).expect("compiled in resolution order").path);
    }
    Ok((runtime.join(BIN).join(crate::backend::CLIENT), installed))
}
