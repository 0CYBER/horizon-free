//! Build and run a native mod directly against its pinned SDK without the launcher.
use crate::{jar, sdk_fetch};
use horizon_mod_package::{
    Manifest, Package,
    index::native::{
        INTERNALS_PACKAGE, MOD_API_PACKAGE, POINTS_PACKAGE, SDK_PACKAGES, changes_game,
        dependency_tables, has_mod_api_dependency,
    },
    manifest::MANIFEST,
    mod_list::NATIVE_DIR,
    sdk,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// Environment variable pointing to the JSON compiler adapter plan when `cargo-horizon-mod`
/// acts as `RUSTC_WRAPPER` during a registry-bearing native mod build.
pub(crate) const RUSTC_PLAN_ENV: &str = "HORIZON_NATIVE_REGISTRY_RUSTC_PLAN";

const IDENTITY_FILE: &str = "horizon-prebuilt.json";
const ENTRY_TEMPLATE: &str = "native_mod_entry.rs.template";
const OPT_LEVEL: &str = "opt-level=3";

/// Whether `dir` is a native mod project (`horizon-mod.toml` with `[native]` and `Cargo.toml`).
pub(crate) fn is_native_project(dir: &Path) -> Result<bool, String> {
    if !dir.join("Cargo.toml").is_file() || !dir.join(MANIFEST).is_file() {
        return Ok(false);
    }
    let text = fs::read_to_string(dir.join(MANIFEST))
        .map_err(|e| format!("{}: {e}", dir.join(MANIFEST).display()))?;
    let manifest = Manifest::parse(&text)?;
    Ok(manifest.native.is_some())
}

/// Which compilation route a native mod needs against the prebuilt SDK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeRoute {
    /// API-only mod: compiled directly with `rustc` against the `runtime` and `api` slices.
    Api,
    /// Registry-bearing mod: compiled with `cargo` + compiler adapter against `runtime`, `api`,
    /// and `engine` slices.
    Registry,
}

impl NativeRoute {
    pub(crate) fn inputs(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Registry => "engine",
        }
    }
}

/// Parsed and validated metadata of a native mod project on disk.
#[derive(Debug)]
pub(crate) struct NativeProject {
    pub(crate) root: PathBuf,
    pub(crate) manifest: Manifest,
    pub(crate) commit: String,
    pub(crate) cargo: toml::Table,
    pub(crate) crate_name: String,
    pub(crate) edition: String,
    pub(crate) lib_path: String,
    /// `(extern_alias, sdk_library_name)` for each SDK dependency in `Cargo.toml`.
    pub(crate) api_deps: Vec<(String, &'static str)>,
    pub(crate) route: NativeRoute,
}

/// The first crate of the mod, reached by path from the one in `dir` with the manifest `cargo`,
/// that would run a build script: it runs on the builder's computer like the root's.
fn local_build_script(dir: &Path, cargo: &toml::Table) -> Option<PathBuf> {
    // The SDK's crates: the only folder the staged copy of the mod leaves to the SDK.
    let sdk = dir.join(".horizon").canonicalize().ok();
    // `dependency = { workspace = true }` takes its path from here, relative to the root.
    let inherited = cargo
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|deps| deps.values())
        .filter_map(|dependency| Some(dir.join(dependency.get("path")?.as_str()?)));
    let mut inherited: Vec<PathBuf> = inherited.collect();
    let mut todo = vec![(dir.to_owned(), cargo.clone())];
    let mut seen = std::collections::BTreeSet::new();
    while let Some((from, manifest)) = todo.pop() {
        let mut paths = std::mem::take(&mut inherited);
        let targets = manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|targets| targets.values())
            .filter_map(toml::Value::as_table);
        for table in std::iter::once(&manifest).chain(targets) {
            let deps = ["dependencies", "dev-dependencies", "build-dependencies"]
                .iter()
                .filter_map(|kind| table.get(*kind).and_then(toml::Value::as_table));
            paths.extend(
                deps.flat_map(|deps| deps.values())
                    .filter_map(|dependency| Some(from.join(dependency.get("path")?.as_str()?))),
            );
        }
        for local in paths {
            // A folder outside the mod is refused where the dependencies are staged.
            let Ok(real) = local.canonicalize() else {
                continue;
            };
            if sdk.as_ref().is_some_and(|sdk| real.starts_with(sdk)) || !seen.insert(real) {
                continue;
            }
            let Some(manifest) = fs::read_to_string(local.join("Cargo.toml"))
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
            else {
                continue;
            };
            let build = manifest.get("package").and_then(|p| p.get("build"));
            if build.is_some_and(|v| v.as_bool() != Some(false))
                || (build.and_then(toml::Value::as_bool) != Some(false)
                    && local.join("build.rs").is_file())
            {
                return Some(local);
            }
            todo.push((local, manifest));
        }
    }
    None
}

impl NativeProject {
    pub(crate) fn read(dir: &Path) -> Result<Self, String> {
        let package = Package::read(dir)?;
        let Some(native) = package.manifest.native.as_ref() else {
            return Err("not a native mod (manifest has no [native] section)".into());
        };
        let commit = native.horizon.clone();
        let cargo_path = dir.join("Cargo.toml");
        let cargo_text = fs::read_to_string(&cargo_path)
            .map_err(|e| format!("{}: {e}", cargo_path.display()))?;
        let cargo: toml::Table = cargo_text
            .parse()
            .map_err(|e| format!("{}: {e}", cargo_path.display()))?;
        let mod_id = &package.manifest.id;

        for section in ["patch", "replace"] {
            if cargo.contains_key(section) {
                return Err(format!(
                    "{mod_id}: [{section}] is not allowed in a native mod"
                ));
            }
        }
        for config in [".cargo/config", ".cargo/config.toml"] {
            if dir.join(config).exists() {
                return Err(format!("{mod_id}: {config} is not allowed in a native mod"));
            }
        }

        // Refuse build scripts.
        let pkg = cargo
            .get("package")
            .and_then(toml::Value::as_table)
            .ok_or_else(|| format!("{mod_id}: Cargo.toml has no [package] table"))?;
        let build_field = pkg.get("build");
        let has_script = build_field.is_some_and(|v| v.as_bool() != Some(false))
            || (build_field.and_then(toml::Value::as_bool) != Some(false)
                && dir.join("build.rs").is_file())
            || cargo
                .get("build-dependencies")
                .and_then(toml::Value::as_table)
                .is_some_and(|t| !t.is_empty());
        if has_script {
            return Err(format!(
                "E_NATIVE_BUILD_SCRIPT: {mod_id} has a build script; remove it and ship generated source in the mod"
            ));
        }

        if let Some(local) = local_build_script(dir, &cargo) {
            return Err(format!(
                "E_NATIVE_BUILD_SCRIPT: {mod_id}'s crate {} has a build script; remove it and ship generated source in the mod",
                local.display()
            ));
        }

        // Refuse custom Cargo features on the mod or SDK packages.
        if cargo
            .get("features")
            .and_then(toml::Value::as_table)
            .is_some_and(|t| !t.is_empty())
        {
            return Err(format!(
                "E_NATIVE_FEATURES: {mod_id} declares Cargo features; use the pinned SDK feature set"
            ));
        }

        if !has_mod_api_dependency(&cargo) {
            return Err(format!(
                "{mod_id}: Cargo.toml has no {MOD_API_PACKAGE} dependency"
            ));
        }

        if let Some(reason) = changes_game(&package.manifest, Some(&cargo)) {
            return Err(format!(
                "{mod_id}: uses game-modifying native features ({reason}) which are not yet supported by direct `cargo horizon-mod build`"
            ));
        }

        let package_name = pkg
            .get("name")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| format!("{mod_id}: Cargo.toml has no package name"))?
            .to_owned();
        let edition = pkg
            .get("edition")
            .and_then(toml::Value::as_str)
            .unwrap_or("2015")
            .to_owned();
        let lib_table = cargo.get("lib").and_then(toml::Value::as_table);
        let crate_name = lib_table
            .and_then(|l| l.get("name"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| package_name.replace('-', "_"), str::to_owned);
        let lib_path = lib_table
            .and_then(|l| l.get("path"))
            .and_then(toml::Value::as_str)
            .unwrap_or("src/lib.rs")
            .to_owned();

        let mut api_deps = Vec::new();
        let mut has_registry_dep = false;
        for (_, deps) in dependency_tables(&cargo) {
            for (key, value) in deps {
                let pkg_name = value
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(key);
                if let Some(&(_, lib_name)) = SDK_PACKAGES.iter().find(|(p, _)| *p == pkg_name) {
                    let own_features = value
                        .get("features")
                        .and_then(toml::Value::as_array)
                        .is_some_and(|f| !f.is_empty())
                        || value.get("default-features").and_then(toml::Value::as_bool)
                            == Some(false);
                    if own_features {
                        return Err(format!(
                            "E_NATIVE_FEATURES: {mod_id} requests Cargo features on {pkg_name}; use the pinned SDK feature set"
                        ));
                    }
                    api_deps.push((key.replace('-', "_"), lib_name));
                } else {
                    has_registry_dep = true;
                }
            }
        }

        let route = if has_registry_dep {
            NativeRoute::Registry
        } else {
            NativeRoute::Api
        };

        Ok(Self {
            root: dir.to_path_buf(),
            manifest: package.manifest,
            commit,
            cargo,
            crate_name,
            edition,
            lib_path,
            api_deps,
            route,
        })
    }
}

/// Resolved Rust toolchain matching the pinned SDK.
#[derive(Debug, Clone)]
pub(crate) struct Toolchain {
    pub(crate) rustc: PathBuf,
    pub(crate) cargo: PathBuf,
    pub(crate) release: String,
    pub(crate) host: String,
}

impl Toolchain {
    /// Locate `rustc` (and `cargo`) matching `expected_rust` if known.
    pub(crate) fn resolve(expected_rust: Option<&str>) -> Result<Self, String> {
        let initial_rustc = std::env::var_os("HORIZON_RUSTC")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rustc"));
        let initial_cargo = std::env::var_os("CARGO")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("cargo"));

        let info = Self::probe(&initial_rustc, &initial_cargo)?;
        let Some(want) = expected_rust else {
            return Ok(info);
        };
        if info.release == want {
            return Ok(info);
        }

        // Try rustup for the exact toolchain version required by the pinned SDK.
        if let Some(rustup_rustc) = rustup_which(want, "rustc") {
            let rustup_cargo = rustup_which(want, "cargo").unwrap_or(initial_cargo);
            let matched = Self::probe(&rustup_rustc, &rustup_cargo)?;
            if matched.release == want {
                return Ok(matched);
            }
        }

        Err(format!(
            "pinned SDK requires Rust {want}, but `{}` is Rust {}; install it with `rustup toolchain install {want}` or set HORIZON_RUSTC",
            initial_rustc.display(),
            info.release
        ))
    }

    fn probe(rustc: &Path, cargo: &Path) -> Result<Self, String> {
        let output = Command::new(rustc)
            .arg("-vV")
            .output()
            .map_err(|e| format!("{}: {e}", rustc.display()))?;
        if !output.status.success() {
            return Err(format!(
                "{} -vV failed with {}",
                rustc.display(),
                output.status
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let (release, host) = parse_rustc_vv(&text)
            .ok_or_else(|| format!("could not parse `{} -vV` output", rustc.display()))?;
        Ok(Self {
            rustc: rustc.to_path_buf(),
            cargo: cargo.to_path_buf(),
            release,
            host,
        })
    }

    /// Locate `libstd-*.{so,dylib,dll}` in `rustc --print target-libdir`.
    pub(crate) fn standard_library(&self) -> Result<PathBuf, String> {
        let output = Command::new(&self.rustc)
            .args(["--print", "target-libdir"])
            .output()
            .map_err(|e| format!("{}: {e}", self.rustc.display()))?;
        if !output.status.success() {
            return Err(format!(
                "{} --print target-libdir failed",
                self.rustc.display()
            ));
        }
        let dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        fs::read_dir(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                (name.starts_with("libstd-") || name.starts_with("std-"))
                    && [".so", ".dll", ".dylib"]
                        .iter()
                        .any(|ext| name.ends_with(ext))
            })
            .ok_or_else(|| format!("{}: no dynamic Rust standard library found", dir.display()))
    }
}

fn rustup_which(toolchain: &str, bin: &str) -> Option<PathBuf> {
    let out = Command::new("rustup")
        .args(["which", "--toolchain", toolchain, bin])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    path.is_file().then_some(path)
}

/// Extract `(release, host)` from `rustc -vV` output.
pub(crate) fn parse_rustc_vv(text: &str) -> Option<(String, String)> {
    let mut release = None;
    let mut host = None;
    for line in text.lines() {
        if let Some(val) = line.strip_prefix("release:") {
            release = Some(val.trim().to_owned());
        } else if let Some(val) = line.strip_prefix("host:") {
            host = Some(val.trim().to_owned());
        }
    }
    Some((release?, host?))
}

#[derive(Deserialize)]
struct PrebuiltIdentity {
    commit: String,
    rustc: String,
    target: String,
    side: String,
    #[serde(default)]
    package_format: Option<u32>,
    #[serde(default)]
    format_version: Option<u32>,
    #[serde(default)]
    slices: Option<PrebuiltSlices>,
    #[serde(default)]
    registry_patches: Option<toml::Table>,
    registry_lock: Option<String>,
}

#[derive(Deserialize)]
struct PrebuiltSlices {
    runtime: Vec<String>,
}

fn read_identity(runtime_dir: &Path) -> Result<PrebuiltIdentity, String> {
    let path = runtime_dir.join(IDENTITY_FILE);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let id: PrebuiltIdentity =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let found = id.package_format.or(id.format_version).unwrap_or(0);
    if found != sdk::PACKAGE_FORMAT {
        return Err(format!(
            "SDK package format {found} does not match this tool's supported format {}",
            sdk::PACKAGE_FORMAT
        ));
    }
    Ok(id)
}

fn check_identity(
    id: &PrebuiltIdentity,
    expected_commit: &str,
    toolchain: &Toolchain,
) -> Result<(), String> {
    let release_line = format!("release: {}", toolchain.release);
    if id.commit != expected_commit {
        return Err(format!(
            "prebuilt SDK commit {} does not match pinned commit {expected_commit}",
            id.commit
        ));
    }
    if id.target != toolchain.host {
        return Err(format!(
            "prebuilt SDK target {} does not match host {}",
            id.target, toolchain.host
        ));
    }
    if id.side != "client" {
        return Err(format!("prebuilt SDK side is {}, expected client", id.side));
    }
    if !id.rustc.lines().any(|line| line.trim() == release_line) {
        return Err(format!(
            "prebuilt SDK was compiled with a different Rust than {} ({})",
            toolchain.release,
            id.rustc.lines().next().unwrap_or_default()
        ));
    }
    Ok(())
}

/// Output of a successful native mod build.
#[derive(Debug, Clone)]
pub(crate) struct BuiltNative {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) commit: String,
    pub(crate) rustc_version: String,
    pub(crate) library_path: PathBuf,
    pub(crate) log_path: PathBuf,
    pub(crate) runtime_libraries: Vec<PathBuf>,
    pub(crate) game_binary: PathBuf,
    // Keep the published library stable until `run` has taken its copy.
    _publication: std::sync::Arc<fs::File>,
}

fn native_lock(dir: &Path, name: &str) -> Result<fs::File, String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(name);
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.lock()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file)
}

/// Compile the native mod in `dir` against its pinned prebuilt SDK.
pub(crate) fn build_native(dir: &Path) -> Result<BuiltNative, String> {
    let project = NativeProject::read(dir)?;
    let initial_rust = sdk_fetch::cached_rustc_version(dir);
    let mut toolchain = Toolchain::resolve(initial_rust.as_deref())?;
    let slices = sdk_fetch::ensure_slices(
        &project.commit,
        project.route.inputs(),
        &toolchain.host,
        sdk::Side::Client,
    )?;
    if let Some(want) = slices.rustc_version.as_deref()
        && toolchain.release != want
    {
        toolchain = Toolchain::resolve(Some(want))?;
    }
    let identity = read_identity(&slices.runtime)?;
    check_identity(&identity, &project.commit, &toolchain)?;

    // Both routes publish the same library and log. Cargo also reuses its target, SDK
    // merge and wrapper plan, and may initialize the project-wide Cargo.lock.
    let native = dir.join("target/horizon-mod/native");
    let publication = native_lock(&native, "build.lock")?;
    let out_dir = native.join(&project.commit[..12.min(project.commit.len())]);
    fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let log_path = out_dir.join("build.log");

    let template_path = slices.api.join(ENTRY_TEMPLATE);
    let template = fs::read_to_string(&template_path)
        .map_err(|e| format!("{}: {e}", template_path.display()))?;
    let entry = library_entry(
        &template,
        &project.manifest,
        &identity.commit,
        &toolchain.release,
    );

    let stage = NativeStage::new(&project, &out_dir, &entry)?;
    let library_path = match project.route {
        NativeRoute::Api => {
            let fingerprint = compute_source_fingerprint(&identity.commit, &entry, &stage.root)?;
            compile_api(
                &project,
                &toolchain,
                &slices,
                &out_dir,
                &log_path,
                &stage,
                &fingerprint,
            )?
        }
        NativeRoute::Registry => compile_registry(
            &project, &toolchain, &slices, &identity, &out_dir, &log_path, &stage,
        )?,
    };

    let runtime_libraries = collect_runtime_libraries(&toolchain, &identity, &slices.runtime)?;
    let game_binary = slices.runtime.join("bin").join(client_binary_name());

    Ok(BuiltNative {
        id: project.manifest.id,
        version: project.manifest.version,
        commit: identity.commit,
        rustc_version: toolchain.release,
        library_path,
        log_path,
        runtime_libraries,
        game_binary,
        _publication: publication.into(),
    })
}

pub(crate) fn dylib_name(crate_name: &str) -> String {
    format!(
        "{}{crate_name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )
}

fn client_binary_name() -> &'static str {
    if cfg!(windows) {
        "horizon-client.exe"
    } else {
        "horizon-client"
    }
}

/// Generate `__horizon_entry.rs` from `native_mod_entry.rs.template`.
pub(crate) fn library_entry(
    template: &str,
    manifest: &Manifest,
    commit: &str,
    rustc_release: &str,
) -> String {
    let entries = format!("        {:?} => crate::hooks,\n", manifest.id);
    let inventory = format!(
        "    mod_api::__private::native::BuiltMod {{ id: {:?}, version: {:?}, side: mod_api::Side::{:?} }},\n",
        manifest.id, manifest.version, manifest.side
    );
    let build_identity = format!(
        "{commit} {} {} {rustc_release}",
        manifest.id, manifest.version
    );
    let markers = [
        ("/* MOD_SLOTS */", ""),
        ("/* MOD_ENTRIES */", entries.as_str()),
        ("/* BUILT_MODS */", inventory.as_str()),
        ("/* MOD_REDIRECTS */", ""),
        ("/* NATIVE_BUILD */", build_identity.as_str()),
    ];
    let mut result = template.to_owned();
    for (marker, value) in markers {
        result = result.replace(marker, value);
    }
    result
}

/// Find the prebuilt library file (`.so`/`.dll`/`.dylib` or `.rmeta`) for `krate` in `deps`.
fn find_sdk_library(deps: &Path, krate: &str) -> Result<PathBuf, String> {
    let dylib = ["so", "dll", "dylib"]
        .iter()
        .flat_map(|ext| [format!("lib{krate}.{ext}"), format!("{krate}.{ext}")])
        .map(|name| deps.join(name))
        .find(|path| path.is_file());
    if let Some(path) = dylib {
        return Ok(path);
    }
    let prefix = format!("lib{krate}-");
    let candidates: Vec<_> = fs::read_dir(deps)
        .map_err(|e| format!("{}: {e}", deps.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            (name.starts_with(&prefix) && name.ends_with(".rmeta"))
                || name == format!("lib{krate}.rmeta")
        })
        .collect();
    match candidates.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(format!(
            "prebuilt SDK has no `{krate}` library in {}",
            deps.display()
        )),
        _ => Err(format!(
            "prebuilt SDK has ambiguous metadata for `{krate}` in {}",
            deps.display()
        )),
    }
}

fn sdk_externs(
    runtime_deps: &Path,
    project: &NativeProject,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut externs = BTreeMap::new();
    externs.insert("mod_api".into(), find_sdk_library(runtime_deps, "mod_api")?);
    externs.insert(
        "mod_vocab".into(),
        find_sdk_library(runtime_deps, "mod_vocab")?,
    );
    for (alias, lib_name) in &project.api_deps {
        if *lib_name == INTERNALS_PACKAGE {
            continue;
        }
        if *lib_name == "mod_points" || *lib_name == POINTS_PACKAGE {
            externs.insert(alias.clone(), find_sdk_library(runtime_deps, "mod_points")?);
        } else if !externs.contains_key(alias) {
            externs.insert(alias.clone(), find_sdk_library(runtime_deps, lib_name)?);
        }
    }
    Ok(externs)
}

fn check_no_forbid_unsafe(source: &str, mod_id: &str) -> Result<(), String> {
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#![forbid(") && trimmed.contains("unsafe_code") {
            return Err(format!(
                "{mod_id}: crate root forbids unsafe code, which the generated library entry needs; use #![deny(unsafe_code)] instead"
            ));
        }
    }
    Ok(())
}

/// Assemble the `rustc` arguments for compiling an API-only native mod.
pub(crate) fn api_rustc_args(
    project: &NativeProject,
    search_dirs: &[&Path],
    externs: &BTreeMap<String, PathBuf>,
    out_dir: &Path,
    source: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "--edition".into(),
        project.edition.clone().into(),
        "-C".into(),
        "prefer-dynamic".into(),
        "-C".into(),
        OPT_LEVEL.into(),
        "--crate-type".into(),
        "dylib".into(),
        "--crate-name".into(),
        project.crate_name.clone().into(),
        "-C".into(),
        format!("metadata={}", project.manifest.id).into(),
    ];
    if let Some(origin) = match std::env::consts::OS {
        "linux" => Some("-Wl,-rpath,$ORIGIN"),
        "macos" => Some("-Wl,-rpath,@loader_path"),
        _ => None,
    } {
        args.push("-C".into());
        args.push(format!("link-arg={origin}").into());
    }
    for dir in search_dirs {
        args.push("-L".into());
        args.push(format!("dependency={}", dir.display()).into());
    }
    for (name, path) in externs {
        args.push("--extern".into());
        args.push(format!("{name}={}", path.display()).into());
    }
    args.push("--out-dir".into());
    args.push(out_dir.as_os_str().to_owned());
    args.push(source.as_os_str().to_owned());
    args
}

struct NativeStage {
    work: tempfile::TempDir,
    root: PathBuf,
    source: PathBuf,
}

impl NativeStage {
    fn new(project: &NativeProject, out_dir: &Path, entry: &str) -> Result<Self, String> {
        let work =
            tempfile::tempdir_in(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
        let root = work.path().join(&project.manifest.id);
        copy_mod_source(&project.root, &root)?;
        let source = root.join(&project.lib_path);
        let source =
            dunce::canonicalize(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        let root = dunce::canonicalize(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        if !source.starts_with(&root) {
            return Err(format!(
                "{}: library source outside the staged mod",
                project.manifest.id
            ));
        }
        let mut text =
            fs::read_to_string(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        check_no_forbid_unsafe(&text, &project.manifest.id)?;
        fs::write(source.with_file_name("__horizon_entry.rs"), entry)
            .map_err(|e| format!("__horizon_entry.rs: {e}"))?;
        text.push_str(
            "\n#[allow(unsafe_code)]\n#[path = \"__horizon_entry.rs\"] mod __horizon_entry;\n",
        );
        fs::write(&source, text).map_err(|e| format!("{}: {e}", source.display()))?;
        Ok(Self { work, root, source })
    }

    /// The caller holds build.lock. Invalidate before replacing so an interrupted
    /// publication (or switching to Cargo) can never give rustc a false cache hit.
    fn publish(&self, library: &Path, fingerprint: Option<&str>) -> Result<(), String> {
        let built = self.work.path().join(library.file_name().unwrap());
        let fp_path = library.with_extension("fingerprint");
        match fs::remove_file(&fp_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", fp_path.display())),
        }
        fs::rename(built, library).map_err(|e| format!("{}: {e}", library.display()))?;
        if let Some(value) = fingerprint {
            fs::write(&fp_path, value).map_err(|e| format!("{}: {e}", fp_path.display()))?;
        }
        Ok(())
    }
}

fn compile_api(
    project: &NativeProject,
    toolchain: &Toolchain,
    slices: &sdk_fetch::PrebuiltSdk,
    out_dir: &Path,
    log_path: &Path,
    stage: &NativeStage,
    fingerprint: &str,
) -> Result<PathBuf, String> {
    let library = out_dir.join(dylib_name(&project.crate_name));
    let fp_path = library.with_extension("fingerprint");
    if library.is_file() && fs::read_to_string(&fp_path).ok().as_deref() == Some(fingerprint) {
        return Ok(library);
    }

    let api_deps = slices.api.join("deps");
    let api_host = slices.api.join("host");
    let runtime_deps = slices.runtime.join("deps");
    let externs = sdk_externs(&runtime_deps, project)?;
    let search_dirs: Vec<&Path> = vec![&api_deps, &api_host, &runtime_deps, out_dir];
    let args = api_rustc_args(
        project,
        &search_dirs,
        &externs,
        stage.work.path(),
        &stage.source,
    );

    let output = Command::new(&toolchain.rustc)
        .args(&args)
        .output()
        .map_err(|e| format!("{}: {e}", toolchain.rustc.display()))?;
    write_build_log(log_path, &output.stdout, &output.stderr)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "compiling native mod `{}` failed (see {}):\n{stderr}",
            project.manifest.id,
            log_path.display()
        ));
    }
    stage.publish(&library, Some(fingerprint))?;
    Ok(library)
}

fn compile_registry(
    project: &NativeProject,
    toolchain: &Toolchain,
    slices: &sdk_fetch::PrebuiltSdk,
    identity: &PrebuiltIdentity,
    out_dir: &Path,
    log_path: &Path,
    invocation: &NativeStage,
) -> Result<PathBuf, String> {
    let engine = slices
        .engine
        .as_ref()
        .ok_or("registry native mod requires the SDK engine slice")?;
    // Cargo and its rustc wrapper run from the stage, not the project where the CLI started.
    let out_dir =
        dunce::canonicalize(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let whole = out_dir.join("sdk-whole");
    merge_slices(&[&slices.runtime, &slices.api, engine], &whole)?;

    let stage = &invocation.root;
    // Rewrite staged Cargo.toml: drop SDK path deps (injected via RUSTC_WRAPPER) and set crate-type = ["dylib"].
    let mut staged_cargo = project.cargo.clone();
    strip_sdk_dependencies(&mut staged_cargo);
    let lib = staged_cargo
        .entry("lib")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let Some(lib_table) = lib.as_table_mut() {
        lib_table.insert(
            "crate-type".into(),
            toml::Value::Array(vec![toml::Value::String("dylib".into())]),
        );
    }
    // Apply SDK registry patches if declared in horizon-prebuilt.json.
    if let Some(patches) = &identity.registry_patches {
        let mut resolved = patches.clone();
        let sdk_root =
            dunce::canonicalize(&whole).map_err(|e| format!("{}: {e}", whole.display()))?;
        for (_, registry) in resolved.iter_mut() {
            if let Some(reg_table) = registry.as_table_mut() {
                for (_, spec) in reg_table.iter_mut() {
                    if let Some(spec_table) = spec.as_table_mut()
                        && let Some(rel) = spec_table.get("path").and_then(toml::Value::as_str)
                        && let Ok(abs) = dunce::canonicalize(sdk_root.join(rel))
                        && abs.starts_with(&sdk_root)
                    {
                        spec_table.insert("path".into(), abs.to_string_lossy().into_owned().into());
                    }
                }
            }
        }
        staged_cargo.insert("patch".into(), toml::Value::Table(resolved));
    }
    fs::write(stage.join("Cargo.toml"), staged_cargo.to_string())
        .map_err(|e| format!("staged Cargo.toml: {e}"))?;

    let project_lock = project.root.join("Cargo.lock");
    let pins = crate::game_pins::GamePins::parse(
        identity
            .registry_lock
            .as_deref()
            .ok_or("prebuilt SDK has no registry_lock for registry dependencies")?,
    )?;
    fs::write(stage.join("Cargo.lock"), pins.seed(&project_lock)?)
        .map_err(|e| format!("staged Cargo.lock: {e}"))?;
    let mut cargo = Command::new(&toolchain.cargo);
    cargo
        .arg("metadata")
        .current_dir(stage)
        .env("RUSTC", &toolchain.rustc);
    let package = project.cargo["package"]["name"]
        .as_str()
        .expect("checked package name");
    pins.resolve(cargo, &toolchain.host, &[(package, &project.manifest.id)])?;

    let whole_deps = whole.join("deps");
    let externs = sdk_externs(&whole_deps, project)?;
    let link_args = sibling_link_args();
    let plan = RustcPlan {
        rustc: toolchain.rustc.clone(),
        target: toolchain.host.clone(),
        cache_wrapper: std::env::var_os("RUSTC_WRAPPER").map(PathBuf::from),
        workspace_wrapper: std::env::var_os("RUSTC_WORKSPACE_WRAPPER").map(PathBuf::from),
        search: vec![whole_deps, whole.join("host")],
        native: whole.join("native"),
        crates: BTreeMap::from([(stage.clone(), CrateBindings { externs, link_args })]),
    };

    let plan_path = out_dir.join("rustc-plan.json");
    let adapter = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let target_dir = out_dir.join("cargo-target");
    let mut cmd = Command::new(&toolchain.cargo);
    cmd.current_dir(stage)
        .args([
            "build",
            "--locked",
            "--release",
            "--target",
            &toolchain.host,
        ])
        .arg("--target-dir")
        .arg(&target_dir)
        .env("RUSTC", &toolchain.rustc);
    plan.configure(&mut cmd, &plan_path, &adapter)?;

    let output = cmd
        .output()
        .map_err(|e| format!("{}: {e}", toolchain.cargo.display()))?;
    write_build_log(log_path, &output.stdout, &output.stderr)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "compiling native mod `{}` failed (see {}):\n{stderr}",
            project.manifest.id,
            log_path.display()
        ));
    }

    // Write generated/updated Cargo.lock back to the project so subsequent builds stay locked.
    let staged_lock = stage.join("Cargo.lock");
    if staged_lock.is_file() && !project_lock.is_file() {
        let _ = fs::copy(&staged_lock, &project_lock);
    }

    let built_dylib = target_dir
        .join(&toolchain.host)
        .join("release")
        .join(dylib_name(&project.crate_name));
    if !built_dylib.is_file() {
        return Err(format!(
            "cargo succeeded but {} was not produced",
            built_dylib.display()
        ));
    }
    let name = dylib_name(&project.crate_name);
    let out_lib = out_dir.join(&name);
    fs::copy(&built_dylib, invocation.work.path().join(name))
        .map_err(|e| format!("{}: {e}", out_lib.display()))?;
    invocation.publish(&out_lib, None)?;
    Ok(out_lib)
}

fn strip_sdk_dependencies(cargo: &mut toml::Table) {
    let strip = |table: &mut toml::Table| {
        table.retain(|key, value| {
            let pkg = value
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            !SDK_PACKAGES.iter().any(|(name, _)| *name == pkg)
        });
    };
    if let Some(deps) = cargo
        .get_mut("dependencies")
        .and_then(toml::Value::as_table_mut)
    {
        strip(deps);
    }
    if let Some(targets) = cargo.get_mut("target").and_then(toml::Value::as_table_mut) {
        for (_, target_table) in targets.iter_mut() {
            if let Some(deps) = target_table
                .as_table_mut()
                .and_then(|t| t.get_mut("dependencies"))
                .and_then(toml::Value::as_table_mut)
            {
                strip(deps);
            }
        }
    }
}

fn sibling_link_args() -> Vec<String> {
    if cfg!(target_os = "linux") {
        vec![
            "-Wl,--disable-new-dtags".into(),
            "-Wl,-rpath,$ORIGIN".into(),
        ]
    } else if cfg!(target_os = "macos") {
        vec!["-Wl,-rpath,@loader_path".into()]
    } else {
        Vec::new()
    }
}

fn merge_slices(slices: &[&Path], into: &Path) -> Result<(), String> {
    if into.exists() {
        fs::remove_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    }
    fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    for slice in slices {
        if slice.is_dir() {
            link_tree(slice, slice, into)?;
        }
    }
    Ok(())
}

fn link_tree(root: &Path, dir: &Path, into: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let rel = path.strip_prefix(root).expect("under slice root");
        let dest = into.join(rel);
        if path.is_dir() {
            link_tree(root, &path, into)?;
            continue;
        }
        if dest.exists() {
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        if fs::hard_link(&path, &dest).is_err() {
            fs::copy(&path, &dest).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn copy_mod_source(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "target" | ".git" | ".horizon" | "assets" | "data"
        ) {
            continue;
        }
        let src = entry.path();
        let dst = to.join(&name);
        if src.is_dir() {
            copy_dir_all(&src, &dst)?;
        } else if src.is_file() {
            fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        }
    }
    Ok(())
}

fn copy_dir_all(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", src.display()))?;
        if kind.is_dir() {
            copy_dir_all(&src, &dst)?;
        } else if kind.is_file() {
            fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        } else {
            return Err(format!("{}: unsupported package path", src.display()));
        }
    }
    Ok(())
}

fn compute_source_fingerprint(commit: &str, entry: &str, staged: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    collect_files(staged, staged, &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    // Older registry builds could overwrite the library without removing its API key.
    hasher.update(b"native-publication-v2\0");
    hasher.update(commit.as_bytes());
    hasher.update(entry.as_bytes());
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        hasher.update(fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .into_owned();
            out.push((rel, path));
        }
    }
    Ok(())
}

fn write_build_log(log_path: &Path, stdout: &[u8], stderr: &[u8]) -> Result<(), String> {
    let mut combined = Vec::with_capacity(stdout.len() + stderr.len());
    combined.extend_from_slice(stdout);
    combined.extend_from_slice(stderr);
    fs::write(log_path, combined).map_err(|e| format!("{}: {e}", log_path.display()))
}

fn collect_runtime_libraries(
    toolchain: &Toolchain,
    identity: &PrebuiltIdentity,
    runtime_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let mut libs: Vec<PathBuf> = if let Some(slices) = &identity.slices {
        slices
            .runtime
            .iter()
            .filter(|name| {
                name.starts_with("deps/")
                    && [".so", ".dll", ".dylib"]
                        .iter()
                        .any(|ext| name.ends_with(ext))
            })
            .map(|name| runtime_dir.join(name))
            .collect()
    } else {
        let deps = runtime_dir.join("deps");
        fs::read_dir(&deps)
            .map_err(|e| format!("{}: {e}", deps.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| matches!(e, "so" | "dll" | "dylib"))
            })
            .collect()
    };
    libs.push(toolchain.standard_library()?);
    Ok(libs)
}

/// Prepared command and staged directories for `cargo horizon-mod run` on a native mod.
#[derive(Debug, Clone)]
pub(crate) struct RunPlan {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) envs: Vec<(String, PathBuf)>,
    #[cfg(test)]
    pub(crate) run_dir: PathBuf,
    pub(crate) scratch_dir: PathBuf,
}

#[derive(Serialize)]
struct NativeModsRecord {
    libraries: Vec<NativeModLibrary>,
}

#[derive(Serialize)]
struct NativeModLibrary {
    file: String,
    sha256: String,
    kind: String,
    #[serde(rename = "mod")]
    mod_id: String,
    identity: String,
}

/// Stage the built native mod beside the SDK's `horizon-client` (or `--game` override) and
/// assemble the launch command with an isolated scratch game directory and home.
pub(crate) fn assemble_run_plan(
    built: &BuiltNative,
    project_dir: &Path,
    game_override: Option<&str>,
    extra: &[String],
) -> Result<RunPlan, String> {
    let base_out = built
        .library_path
        .parent()
        .ok_or("built library has no parent folder")?;
    let run_dir = base_out.join("run");
    if run_dir.exists() {
        fs::remove_dir_all(&run_dir).map_err(|e| format!("{}: {e}", run_dir.display()))?;
    }
    fs::create_dir_all(&run_dir).map_err(|e| format!("{}: {e}", run_dir.display()))?;

    let source_game = game_override
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HORIZON_CLIENT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| built.game_binary.clone());
    if !source_game.is_file() {
        return Err(format!(
            "game binary not found at {} (pass --game <path to horizon-client> or set HORIZON_CLIENT)",
            source_game.display()
        ));
    }
    let staged_game = run_dir.join(
        source_game
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new(client_binary_name())),
    );
    fs::copy(&source_game, &staged_game).map_err(|e| format!("{}: {e}", staged_game.display()))?;

    for lib in &built.runtime_libraries {
        if let Some(name) = lib.file_name() {
            let dest = run_dir.join(name);
            if fs::hard_link(lib, &dest).is_err() {
                fs::copy(lib, &dest).map_err(|e| format!("{}: {e}", lib.display()))?;
            }
        }
    }

    let mod_file_name = built
        .library_path
        .file_name()
        .ok_or("built library has no file name")?
        .to_string_lossy()
        .into_owned();
    let staged_mod_lib = run_dir.join(&mod_file_name);
    fs::copy(&built.library_path, &staged_mod_lib)
        .map_err(|e| format!("{}: {e}", staged_mod_lib.display()))?;
    let mod_bytes =
        fs::read(&staged_mod_lib).map_err(|e| format!("{}: {e}", staged_mod_lib.display()))?;
    let sha256 = format!("{:x}", Sha256::digest(&mod_bytes));

    let record = NativeModsRecord {
        libraries: vec![NativeModLibrary {
            file: mod_file_name,
            sha256,
            kind: "mod".into(),
            mod_id: built.id.clone(),
            identity: format!(
                "{} {} {} {}",
                built.commit, built.id, built.version, built.rustc_version
            ),
        }],
    };
    let record_bytes = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
    fs::write(run_dir.join("native-mods.json"), record_bytes)
        .map_err(|e| format!("native-mods.json: {e}"))?;

    // The client reads an adjacent native package even when the library is prebuilt.
    // Stage its declared source, not the SDK or target/ (which contains this run).
    let content_dest = run_dir.join(NATIVE_DIR).join(&built.id);
    copy_dir_all(&project_dir.join("src"), &content_dest.join("src"))?;
    for name in [MANIFEST, "Cargo.toml"] {
        fs::copy(project_dir.join(name), content_dest.join(name))
            .map_err(|e| format!("{name}: {e}"))?;
    }
    let icon = project_dir.join("icon.png");
    if icon.is_file() {
        fs::copy(&icon, content_dest.join("icon.png")).map_err(|e| format!("icon.png: {e}"))?;
    }
    for sub in ["assets", "data"] {
        let src = project_dir.join(sub);
        if src.is_dir() {
            copy_dir_all(&src, &content_dest.join(sub))?;
        }
    }

    // Scratch game folder and homes so `run` stays isolated from the user's real Horizon home.
    let scratch_dir = base_out.join("scratch");
    let scratch_game = scratch_dir.join("game");
    let scratch_home = scratch_dir.join("home");
    let scratch_xdg_data = scratch_dir.join("xdg-data");
    let scratch_xdg_config = scratch_dir.join("xdg-config");
    for d in [
        &scratch_game,
        &scratch_home,
        &scratch_xdg_data,
        &scratch_xdg_config,
    ] {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }

    let has_flag = |flag_name: &str| {
        extra
            .iter()
            .any(|a| a == flag_name || a.starts_with(&format!("{flag_name}=")))
    };
    let mut args: Vec<OsString> = Vec::new();
    if !has_flag("--game-dir") {
        args.push("--game-dir".into());
        args.push(scratch_game.as_os_str().to_owned());
    }
    if !has_flag("--home") {
        args.push("--home".into());
        args.push(scratch_home.as_os_str().to_owned());
    }
    for arg in extra {
        args.push(arg.into());
    }

    let mut envs = Vec::new();
    if !has_flag("--home") {
        envs.push(("HORIZON_HOME".into(), scratch_home));
        envs.push(("XDG_DATA_HOME".into(), scratch_xdg_data));
        envs.push(("XDG_CONFIG_HOME".into(), scratch_xdg_config));
    }

    Ok(RunPlan {
        program: staged_game,
        args,
        envs,
        #[cfg(test)]
        run_dir,
        scratch_dir,
    })
}

/// Build and launch the native mod in `dir` without the launcher.
pub(crate) fn run_native(
    dir: &Path,
    game_override: Option<&str>,
    extra: &[String],
) -> Result<(), crate::RunError> {
    // Runs reuse the same game and scratch directories. A build may proceed once
    // the game has its own library, but another run must not remove those files.
    let _run = native_lock(&dir.join("target/horizon-mod/native"), "run.lock")
        .map_err(crate::RunError::Build)?;
    let built = build_native(dir).map_err(crate::RunError::Build)?;
    println!("Built native library {}", built.library_path.display());
    println!("Build log: {}", built.log_path.display());
    jar::stage_for_run(dir, extra, &jar::default_jar_store()).map_err(crate::RunError::Build)?;
    let plan =
        assemble_run_plan(&built, dir, game_override, extra).map_err(crate::RunError::Build)?;
    println!(
        "Starting {} with native mod `{}` (scratch: {})",
        plan.program.display(),
        built.id,
        plan.scratch_dir.display()
    );
    drop(built);
    let mut cmd = Command::new(&plan.program);
    cmd.args(&plan.args);
    for (k, v) in &plan.envs {
        cmd.env(k, v);
    }
    let status = cmd.status().map_err(|error| crate::RunError::Launch {
        game: plan.program.display().to_string(),
        error,
    })?;
    status
        .success()
        .then_some(())
        .ok_or(crate::RunError::Exit(status))
}

/// Compiler adapter plan used when `cargo-horizon-mod` is invoked as `RUSTC_WRAPPER`
/// for registry-bearing native mod builds.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RustcPlan {
    rustc: PathBuf,
    target: String,
    cache_wrapper: Option<PathBuf>,
    workspace_wrapper: Option<PathBuf>,
    search: Vec<PathBuf>,
    native: PathBuf,
    crates: BTreeMap<PathBuf, CrateBindings>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CrateBindings {
    externs: BTreeMap<String, PathBuf>,
    link_args: Vec<String>,
}

impl RustcPlan {
    fn configure(&self, command: &mut Command, path: &Path, adapter: &Path) -> Result<(), String> {
        fs::write(path, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        command
            .env(RUSTC_PLAN_ENV, path)
            .env("RUSTC_WRAPPER", adapter);
        if let Some(wrapper) = &self.workspace_wrapper {
            command.env("RUSTC_WORKSPACE_WRAPPER", wrapper);
        }
        Ok(())
    }

    fn arguments(
        &self,
        mut args: Vec<OsString>,
        manifest: Option<PathBuf>,
        argfiles: &Path,
    ) -> Result<(PathBuf, Vec<OsString>), String> {
        let compiler = args.first().ok_or("rustc adapter: missing compiler")?;
        let expected = self.workspace_wrapper.as_ref().unwrap_or(&self.rustc);
        let workspace = Path::new(compiler) == expected && self.workspace_wrapper.is_some();
        let rustc_index = usize::from(workspace);
        if args.get(rustc_index).map(PathBuf::from).as_ref() != Some(&self.rustc) {
            return Err("rustc adapter: compiler is not the pinned toolchain".into());
        }
        let value = |key: &str| {
            args.windows(2)
                .find(|pair| pair[0] == key)
                .map(|pair| pair[1].clone())
        };
        let target = value("--target");
        let kind = value("--crate-type");
        if target.as_deref() == Some(std::ffi::OsStr::new(&self.target))
            && kind.as_deref() != Some(std::ffi::OsStr::new("proc-macro"))
            && let Some(bindings) = manifest.as_ref().and_then(|p| self.crates.get(p))
        {
            let mut sdk = Vec::new();
            for path in &self.search {
                sdk.push(format!("-L\ndependency={}", path.display()));
            }
            if self.native.is_dir() {
                sdk.push(format!("-L\nnative={}", self.native.display()));
            }
            sdk.push("-C\nprefer-dynamic".into());
            for (name, path) in &bindings.externs {
                sdk.push(format!("--extern\n{name}={}", path.display()));
            }
            for arg in &bindings.link_args {
                sdk.push(format!("-C\nlink-arg={arg}"));
            }
            let text = sdk.join("\n");
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                text.hash(&mut hasher);
                hasher.finish()
            };
            let file = argfiles.join(format!("sdk-args-{hash:016x}.txt"));
            if !file.exists() {
                let partial = argfiles.join(format!(
                    "sdk-args-{hash:016x}.{}.partial",
                    std::process::id()
                ));
                fs::write(&partial, &text).map_err(|e| e.to_string())?;
                fs::rename(&partial, &file).map_err(|e| e.to_string())?;
            }
            let mut arg = OsString::from("@");
            arg.push(&file);
            args.push(arg);
        }
        if let Some(cache) = &self.cache_wrapper {
            Ok((cache.clone(), args))
        } else {
            Ok((PathBuf::from(args.remove(0)), args))
        }
    }
}

/// Entry point when `cargo-horizon-mod` is invoked as `RUSTC_WRAPPER` by `compile_registry`.
pub(crate) fn rustc_wrapper() -> Option<ExitCode> {
    let path = PathBuf::from(std::env::var_os(RUSTC_PLAN_ENV)?);
    let result = (|| -> Result<i32, String> {
        let plan: RustcPlan = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let (program, args) = plan.arguments(
            std::env::args_os().skip(1).collect(),
            std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from),
            path.parent()
                .ok_or("rustc adapter: plan file has no parent folder")?,
        )?;
        let status = Command::new(program)
            .args(args)
            .env_remove(RUSTC_PLAN_ENV)
            .status()
            .map_err(|e| e.to_string())?;
        Ok(status.code().unwrap_or(1))
    })();
    Some(match result {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests;
