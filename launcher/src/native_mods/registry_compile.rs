//! Cargo builds the mod dylibs and their shared dependencies without relinking the SDK.
use super::{
    api, dependencies, internals, prebuilt, registry_plan, registry_rustc, stopped::Stopped,
};
use crate::{
    i18n::{tr, trf},
    rust_toolchain::Toolchain,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const SHARED: &str = "horizon_registry_deps";

fn sibling_link_args() -> Vec<String> {
    if cfg!(target_os = "linux") {
        vec![
            "-Wl,--disable-new-dtags".into(),
            "-Wl,-rpath,$ORIGIN".into(),
        ]
    } else if cfg!(target_os = "android") {
        // Its loader ignores the old tag.
        vec!["-Wl,-rpath,$ORIGIN".into()]
    } else if cfg!(target_os = "macos") {
        vec!["-Wl,-rpath,@loader_path".into()]
    } else {
        Vec::new()
    }
}

/// Cargo sees every mod as a direct dependency of the wrapper so it builds all of their dylibs.
/// A synthetic wrapper edge must not enable defaults another mod explicitly disabled. Cargo
/// still enables them if any real consumer requests them.
fn library_default_opt_outs(declared: &[Vec<dependencies::Dependency>]) -> BTreeSet<&str> {
    declared
        .iter()
        .flatten()
        .filter(|dep| !dep.default_features)
        .map(|dep| dep.id.as_str())
        .collect()
}

fn wrapper_edge(
    relative: &str,
    package: &str,
    enabled: Vec<String>,
    default_features: bool,
) -> toml::Table {
    let mut edge = toml::toml! { path = (relative) package = (package) };
    if !enabled.is_empty() {
        edge.insert(
            "features".into(),
            enabled
                .into_iter()
                .map(toml::Value::String)
                .collect::<Vec<_>>()
                .into(),
        );
    }
    if !default_features {
        edge.insert("default-features".into(), false.into());
    }
    edge
}

// Each mod's wrapper or dependency edge controls its feature selection. Workspace roots
// must not implicitly enable defaults, including for libraries whose consumers opted out.
const WORKSPACE_SELECTION: [&str; 2] = ["--workspace", "--no-default-features"];

/// Keep mod registration in the individual DLLs, but let rustc load one copy of the
/// registry crates they share. The provider has no hooks or function replacements.
/// Returns its folder and the packages it links.
fn stage_shared_libraries(
    out: &Path,
    sdk: &Path,
    metadata: &super::registry_inventory::Metadata,
    projects: &[api::Project<'_>],
    template: &str,
    build: &str,
    rust: &Toolchain,
) -> Result<Option<(PathBuf, std::collections::BTreeSet<String>)>, String> {
    if projects.len() < 2 {
        return Ok(None);
    }
    let roots: Vec<_> = projects
        .iter()
        .map(|project| {
            out.join("native-api")
                .join(&project.bundle.manifest.id)
                .join("Cargo.toml")
        })
        .collect();
    let mut tree = super::cargo(rust, out, "tree");
    tree.args(["--target", rust.host.target]);
    let (packages, users) = metadata.shared_libraries(&roots, sdk, tree)?;
    if packages.is_empty() {
        return Ok(None);
    }
    if metadata
        .packages
        .iter()
        .any(|package| package.name.eq_ignore_ascii_case(SHARED))
        || projects
            .iter()
            .any(|project| project.crate_name().eq_ignore_ascii_case(SHARED))
    {
        return Err(trf(
            "The registry dependency library needs the reserved name {name}",
            &[("name", SHARED)],
        ));
    }
    let provider = out.join(SHARED);
    fs::create_dir_all(provider.join("src")).map_err(|e| e.to_string())?;
    let mut manifest = toml::toml! {
        [package] name = (SHARED) version = "0.0.0" edition = "2024"
        [lib] crate-type = ["dylib"]
    };
    let mut dependencies = toml::Table::new();
    let mut entry = prebuilt::library_entry(template, &[], build, SHARED, "0", &[]);
    let ids = packages.iter().map(|package| package.id.clone()).collect();
    for (index, package) in packages.into_iter().enumerate() {
        let alias = format!("dependency_{index}");
        let version = format!("={}", package.version);
        let mut spec = toml::toml! {
            package = (package.name.clone()) version = (version) default-features = false
        };
        if package.source.is_none() {
            let path = package
                .manifest_path
                .parent()
                .expect("a package manifest has a parent");
            spec.insert("path".into(), path.to_string_lossy().into_owned().into());
        }
        dependencies.insert(alias.clone(), spec.into());
        entry.push_str(&format!("\nextern crate {alias} as _;"));
    }
    manifest.insert("dependencies".into(), dependencies.into());
    fs::write(provider.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
    fs::write(provider.join("src/lib.rs"), entry).map_err(|e| e.to_string())?;
    for index in users {
        let path = &roots[index];
        let mut manifest: toml::Table = fs::read_to_string(path)
            .map_err(|e| e.to_string())?
            .parse()
            .map_err(|e| format!("Cargo.toml: {e}"))?;
        let lib_path = manifest
            .get("lib")
            .and_then(|lib| lib.get("path"))
            .and_then(toml::Value::as_str)
            .unwrap_or("src/lib.rs");
        let entry = path
            .with_file_name(lib_path)
            .with_file_name("__horizon_entry.rs");
        let alias = (0..)
            .map(|index| format!("__horizon_registry_deps_{index}"))
            .find(|alias| {
                let used = |table: &toml::Table| {
                    table
                        .get("dependencies")
                        .and_then(toml::Value::as_table)
                        .is_some_and(|deps| deps.keys().any(|key| key.replace('-', "_") == *alias))
                };
                !used(&manifest)
                    && !manifest
                        .get("target")
                        .and_then(toml::Value::as_table)
                        .is_some_and(|targets| {
                            targets.values().filter_map(toml::Value::as_table).any(used)
                        })
            })
            .expect("one generated dependency alias is unused");
        manifest
            .entry("dependencies")
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .ok_or("invalid dependencies")?
            .insert(
                alias.clone(),
                toml::toml! { path = (format!("../../{SHARED}")) package = (SHARED) }.into(),
            );
        fs::write(path, manifest.to_string()).map_err(|e| e.to_string())?;
        let mut source = fs::read_to_string(&entry).map_err(|e| e.to_string())?;
        source.push_str(&format!("\nextern crate {alias} as _;\n"));
        fs::write(entry, source).map_err(|e| e.to_string())?;
    }
    Ok(Some((provider, ids)))
}

pub(super) struct Options<'a> {
    pub consent: &'a super::approval::DependencyConsent<'a>,
    pub adapter: &'a Path,
    pub diagnostics: super::Diagnostics,
    pub on_timings: &'a dyn Fn(Option<PathBuf>),
    /// Told cargo's units done and in all, as its progress bar counts them.
    pub on_units: &'a dyn Fn(usize, usize),
    /// Told the steps of copying and patching the game's functions.
    pub on_step: &'a dyn Fn(super::Step),
    /// Gets the mods that took other versions than the ones they locked.
    pub moved: &'a std::cell::RefCell<std::collections::BTreeSet<String>>,
}

fn configure_cargo_timings(command: &mut std::process::Command, timings: bool) {
    // Cargo's per-crate timings (`target/cargo-timings/`), enabled by `--timings` or the
    // environment variable; a default player build doesn't collect them.
    if timings || std::env::var_os("HORIZON_NATIVE_CARGO_TIMINGS").is_some() {
        command.arg("--timings");
    }
}

fn timing_report_file(target_dir: &Path) -> PathBuf {
    target_dir.join("cargo-timings").join("cargo-timing.html")
}

fn timing_report_path(target_dir: &Path) -> Option<PathBuf> {
    let report = timing_report_file(target_dir);
    report.is_file().then_some(report)
}

/// The retained target folder keeps a previous build's report, and a `--timings` run that
/// fails before Cargo writes a fresh one must not report the stale file as this build's.
fn clear_stale_timing_report(target_dir: &Path) {
    let _ = fs::remove_file(timing_report_file(target_dir));
}

/// A streamed-message failure stays the headline, but a failed Cargo run keeps its own
/// error alongside it instead of being replaced by the stream error.
fn streamed_failure(error: String, result: &Result<(), super::Ran>) -> String {
    match result {
        Err(failure) => format!("{error}\n{}", failure.error),
        Ok(()) => error,
    }
}

fn compiler_plan(
    rust: &Toolchain,
    game: &Path,
    bindings: BTreeMap<PathBuf, registry_rustc::Bindings>,
) -> registry_rustc::Plan {
    registry_rustc::Plan {
        rustc: rust.rustc(),
        target: rust.host.target.into(),
        cache_wrapper: std::env::var_os("RUSTC_WRAPPER").map(PathBuf::from),
        workspace_wrapper: std::env::var_os("RUSTC_WORKSPACE_WRAPPER").map(PathBuf::from),
        // Transitive proc-macro metadata lives in host, just as on the direct SDK route.
        search: vec![game.join("deps"), game.join("host")],
        native: game.join("native"),
        crates: bindings,
    }
}

/// `out` is the mods folder's staging folder, rewritten every build; `target_dir` is cargo's build
/// folder, kept between builds of the same game build (see `prebuilt::compile`).
#[allow(clippy::too_many_arguments)]
pub(super) fn compile(
    rust: &Toolchain,
    game: &Path,
    out: &Path,
    target_dir: &Path,
    projects: &[api::Project<'_>],
    declared: &[Vec<dependencies::Dependency>],
    resolution: &dependencies::Resolution,
    options: Options<'_>,
) -> Result<(PathBuf, Vec<PathBuf>), Stopped> {
    let sdk = prebuilt::identity(game)?;
    let lock = sdk.registry_lock.as_ref().ok_or_else(|| tr("The prebuilt SDK does not declare a locked registry graph; install an SDK that supports registry-bearing native mods").to_string())?;
    let mut patches = sdk.registry_patches.clone().ok_or_else(|| {
        tr("The prebuilt SDK does not declare game registry patches; install a newer SDK")
            .to_string()
    })?;
    let sdk_root = game.canonicalize().map_err(|e| e.to_string())?;
    for (_, registry) in patches.iter_mut() {
        for (_, spec) in registry
            .as_table_mut()
            .ok_or_else(|| tr("Invalid SDK patch registry").to_string())?
            .iter_mut()
        {
            let spec = spec
                .as_table_mut()
                .ok_or_else(|| tr("Invalid SDK patch").to_string())?;
            let relative = spec
                .get("path")
                .and_then(toml::Value::as_str)
                .ok_or_else(|| tr("SDK patch has no path").to_string())?;
            let path = sdk_root.join(relative).canonicalize().map_err(|e| {
                trf(
                    "SDK patch {path}: {error}",
                    &[("path", relative), ("error", &e.to_string())],
                )
            })?;
            if !path.starts_with(&sdk_root) {
                return Err(tr("SDK patch escapes the verified SDK").into());
            }
            spec.insert("path".into(), path.to_string_lossy().into_owned().into());
        }
    }
    let links = sdk.native_links.as_ref().ok_or_else(|| tr("The prebuilt SDK does not declare native library providers; registry-bearing mods cannot be linked safely").to_string())?;
    let catalog = internals::Catalog::read(game)?;
    let generated = catalog
        .prepare(projects.iter().map(|project| &project.bundle.manifest))
        .map_err(|e| e.to_string())?;
    // The last build's staging, kept aside until this one's is written: a file whose bytes didn't
    // change gets its old modified time back, so cargo's fingerprints reuse what it built from it.
    let previous = out.with_extension("old");
    if previous.exists() {
        fs::remove_dir_all(&previous).map_err(|e| e.to_string())?;
    }
    if out.exists() {
        fs::rename(out, &previous).map_err(|e| e.to_string())?;
    }
    // The mods' folder is there without any mod too ([`super::culprit`] builds that).
    fs::create_dir_all(out.join("native-api")).map_err(|e| e.to_string())?;
    let template = api::template(&game.join(super::api_route::TEMPLATE))?;
    let mut bindings = BTreeMap::new();
    let mut members = Vec::new();
    let mut wrapper_deps = toml::Table::new();
    let opt_outs = library_default_opt_outs(declared);
    let deps = game.join("deps");
    let packages: BTreeMap<_, _> = projects
        .iter()
        .map(|project| {
            (
                project.bundle.manifest.id.as_str(),
                project.package.as_str(),
            )
        })
        .collect();
    for (position, &index) in resolution.order.iter().enumerate() {
        let project = &projects[index];
        let bundle = project.bundle;
        let id = &bundle.manifest.id;
        let its_own = |error: String| Stopped::from(error).while_on(id);
        // Validate the whole local manifest closure without copying or executing its code.
        let inert = out.join("validation").join(id);
        super::registry_generate::stage(bundle, &inert, false)?;
        let relative = format!("native-api/{id}");
        let dest = out.join(&relative);
        super::copy_bundle(bundle, &dest)?;
        let mut todo = vec![PathBuf::new()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(local) = todo.pop() {
            if !seen.insert(local.clone()) {
                continue;
            }
            let path = dest.join(&local).join("Cargo.toml");
            let mut manifest: toml::Table = fs::read_to_string(&path)
                .map_err(|e| e.to_string())?
                .parse()
                .map_err(|e| format!("Cargo.toml: {e}"))?;
            prebuilt::leave_out_unused(&mut manifest);
            let mut named = super::registry_generate::rewrite_dependencies(
                bundle,
                &local,
                &mut manifest,
                &mut todo,
            )?;
            if let Some(targets) = manifest
                .get_mut("target")
                .and_then(toml::Value::as_table_mut)
            {
                for (_, target) in targets.iter_mut() {
                    if let Some(table) = target.as_table_mut() {
                        named.extend(super::registry_generate::rewrite_dependencies(
                            bundle, &local, table, &mut todo,
                        )?);
                    }
                }
            }
            // A local crate that names the SDK gets its libraries as the mod's crate does (below).
            if !local.as_os_str().is_empty() && !named.is_empty() {
                bindings.insert(
                    dest.join(&local),
                    registry_rustc::Bindings {
                        externs: sdk_externs(&deps, id, named)?,
                        link_args: Vec::new(),
                    },
                );
            }
            if local.as_os_str().is_empty() {
                let targets: Vec<_> = declared[index]
                    .iter()
                    .map(|dependency| dependencies::Package {
                        dependency,
                        package: packages.get(dependency.id.as_str()).copied(),
                    })
                    .collect();
                let enabled = dependencies::rewrite(id, &mut manifest, &targets)
                    .map_err(|e| its_own(e.to_string()))?;
                let dependency = wrapper_edge(
                    &relative,
                    &project.package,
                    enabled,
                    !opt_outs.contains(id.as_str()),
                );
                wrapper_deps.insert(format!("mod_{position}"), dependency.into());
                let lib = manifest
                    .entry("lib")
                    .or_insert_with(|| toml::Table::new().into())
                    .as_table_mut()
                    .ok_or_else(|| its_own(tr("Invalid lib table").into()))?;
                lib.insert(
                    "crate-type".into(),
                    vec![toml::Value::String("dylib".into())].into(),
                );
                let root = dest.join(
                    lib.get("path")
                        .and_then(toml::Value::as_str)
                        .unwrap_or("src/lib.rs"),
                );
                let entry = root
                    .parent()
                    .ok_or(tr("Invalid library root"))?
                    .join("__horizon_entry.rs");
                fs::write(
                    &entry,
                    prebuilt::library_entry(
                        &template,
                        &[&bundle.manifest],
                        sdk.commit(),
                        id,
                        &bundle.manifest.version.to_string(),
                        &[],
                    ),
                )
                .map_err(|e| e.to_string())?;
                let mut source = fs::read_to_string(&root).map_err(|e| its_own(e.to_string()))?;
                prebuilt::check_entry_root(&source, id).map_err(its_own)?;
                source.push_str("\n#[allow(unsafe_code)]\n#[path = \"__horizon_entry.rs\"] mod __horizon_entry;\n");
                fs::write(root, source).map_err(|e| e.to_string())?;
            }
            fs::write(path, manifest.to_string()).map_err(|e| e.to_string())?;
        }
        let externs = sdk_externs(&deps, id, project.api_dependencies())?;
        if internals::needed(&bundle.manifest)
            || project
                .api_dependencies()
                .iter()
                .any(|(_, package)| *package == "internals")
        {
            let facade = &generated[id.as_str()];
            let facade_relative = internals::relative(id);
            let facade_dir = out.join(&facade_relative);
            fs::create_dir_all(facade_dir.join("src")).map_err(|e| e.to_string())?;
            fs::write(facade_dir.join("src/lib.rs"), &facade.source).map_err(|e| e.to_string())?;
            let facade_package = internals::package(id);
            let manifest = toml::toml! { [package] name = (facade_package.clone()) version = "0.0.0" edition = "2024" };
            fs::write(facade_dir.join("Cargo.toml"), manifest.to_string())
                .map_err(|e| e.to_string())?;
            let mut facade_externs = BTreeMap::new();
            for name in facade
                .crates
                .iter()
                .map(String::as_str)
                .chain(["horizon_client"])
            {
                let path = prebuilt::facade_library(&deps, name, &sdk)?;
                prebuilt::refuse_closure_rlib(id, name, &path)?;
                facade_externs.insert(name.to_owned(), path);
            }
            bindings.insert(
                facade_dir,
                registry_rustc::Bindings {
                    externs: facade_externs,
                    link_args: Vec::new(),
                },
            );
            members.push(facade_relative.clone());
            let mut manifest: toml::Table = fs::read_to_string(dest.join("Cargo.toml"))
                .map_err(|e| e.to_string())?
                .parse()
                .map_err(|e| format!("Cargo.toml: {e}"))?;
            let dependencies = manifest
                .entry("dependencies")
                .or_insert_with(|| toml::Table::new().into())
                .as_table_mut()
                .ok_or("invalid dependencies")?;
            let aliases: Vec<_> = project
                .api_dependencies()
                .into_iter()
                .filter(|(_, package)| *package == "internals")
                .map(|(name, _)| name)
                .collect();
            for alias in aliases {
                dependencies.insert(alias, toml::toml! { path = (format!("../../{facade_relative}")) package = (facade_package.clone()) }.into());
            }
            fs::write(dest.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
            wrapper_deps.insert(
                format!("mod_{position}_internals"),
                toml::toml! { path = facade_relative package = facade_package }.into(),
            );
        }
        bindings.insert(
            dest,
            registry_rustc::Bindings {
                externs,
                link_args: sibling_link_args(),
            },
        );
        members.push(relative);
    }
    // `[[native.mixin]]` rows: the patched crates join the workspace beside the mods, whose
    // crates their helpers call, and compile against the SDK like a mod.
    let patch = super::patch::prepare(
        rust,
        game,
        &out.join("fnr"),
        projects,
        &sdk,
        options.diagnostics.verbose,
        options.on_step,
    )
    .map_err(Stopped::preparing_patch)?;
    if let Some(patch) = &patch {
        for name in &patch.names {
            let dir = patch.dir.join(name);
            let mut manifest = toml::toml! { [package] name = (name.clone()) version = "0.0.0" edition = "2024" [lib] path = "src/lib.rs" };
            let mut dependencies = toml::Table::new();
            for bundle in &patch.bundles {
                let id = &bundle.manifest.id;
                let project = projects
                    .iter()
                    .find(|project| project.bundle.manifest.id == *id)
                    .expect("a prepared mod is a project");
                let krate = project.crate_name();
                dependencies.insert(
                    krate,
                    toml::toml! { path = (out.join("native-api").join(id).display().to_string()) package = (project.package.clone()) }
                        .into(),
                );
            }
            manifest.insert("dependencies".into(), dependencies.into());
            let features: toml::Table = sdk
                .game_features()
                .iter()
                .map(|feature| (feature.clone(), toml::Value::Array(Vec::new())))
                .collect();
            manifest.insert("features".into(), features.into());
            fs::write(dir.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
            let externs: BTreeMap<_, _> =
                super::patch::sdk_externs(game, &sdk)?.into_iter().collect();
            for (krate, path) in &externs {
                prebuilt::refuse_closure_rlib("horizon_patch", krate, path)?;
            }
            bindings.insert(
                dir,
                registry_rustc::Bindings {
                    externs,
                    link_args: Vec::new(),
                },
            );
            let relative = format!(
                "fnr/{}/{name}",
                patch
                    .dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
            );
            members.push(relative.clone());
            wrapper_deps.insert(
                name.clone(),
                toml::toml! { path = (relative) features = (sdk.game_features().iter().cloned().map(toml::Value::String).collect::<Vec<_>>()) }.into(),
            );
        }
        // The tool's workspace files would make the crates a second workspace inside this one.
        for file in ["Cargo.toml", "Cargo.lock"] {
            let _ = fs::remove_file(patch.dir.join(file));
        }
    }
    fs::create_dir_all(out.join("src")).map_err(|e| e.to_string())?;
    let installs = patch
        .as_ref()
        .map(|patch| patch.installs.as_slice())
        .unwrap_or(&[]);
    let mut entry =
        prebuilt::library_entry(&template, &[], sdk.commit(), "horizon_patch", "0", installs);
    entry.push_str(prebuilt::PATCH_HOST_LINK);
    fs::write(out.join("src/lib.rs"), entry).map_err(|e| e.to_string())?;
    let mut manifest = toml::toml! { [package] name = "horizon_patch" version = "0.0.0" edition = "2024" [lib] crate-type = ["dylib"] [workspace] resolver = "2" };
    manifest
        .get_mut("workspace")
        .and_then(toml::Value::as_table_mut)
        .expect("generated workspace")
        .insert(
            "members".into(),
            members
                .into_iter()
                .map(toml::Value::String)
                .collect::<Vec<_>>()
                .into(),
        );
    manifest.insert("dependencies".into(), wrapper_deps.into());
    fs::write(out.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
    let declared_paths = projects
        .iter()
        .map(|project| {
            (
                project.bundle.manifest.id.as_str(),
                project
                    .bundle
                    .manifest
                    .dependencies
                    .keys()
                    .map(String::as_str)
                    .collect(),
            )
        })
        .collect();
    let wanted = super::crates::wanted(out, &declared_paths)?;
    let mut plan = registry_plan::Plan::read(lock, projects, &wanted)?;
    options.moved.replace(plan.moved.clone());
    for note in &plan.notes {
        super::append_log(note)?;
    }
    plan.authorize_game_patches(&patches);
    registry_plan::apply_patches(out, &patches)?;
    fs::write(
        out.join("Cargo.lock"),
        plan.mods.seed("version=4\npackage=[]\n")?,
    )
    .map_err(|e| e.to_string())?;
    plan.fetch_with_patches(rust, out, &patches, options.diagnostics.verbose)?;
    let metadata = super::registry_inventory::read(rust, out)
        .map_err(|error| plan.explain_resolution(error))?;
    let mut lock = super::read_lock(out)?;
    let resolved = super::registry_lock::RegistryLock::parse(&lock)?;
    plan.check(&resolved)?;
    for note in plan.private_changes(&resolved)? {
        super::append_log(&note)?;
    }
    let mut game_names = plan.game.game_package_names();
    for registry in patches.values() {
        for name in registry.as_table().expect("validated SDK patches").keys() {
            game_names.remove(name);
        }
    }
    super::crates::check_game_graph_names(out, &lock, &game_names)?;
    let (mut inventory, providers) = metadata.inventory(
        &super::registry_lock::RegistryLock::default(),
        links,
        &plan.game,
    )?;
    let local_macros = metadata.local_macros(&out.join("native-api"))?;
    inventory.proc_macros.extend(local_macros);
    inventory.proc_macros.sort_unstable();
    let asks = inventory.added_crates > 0
        || !inventory.build_scripts.is_empty()
        || !inventory.proc_macros.is_empty();
    let shared = stage_shared_libraries(
        out,
        &sdk_root,
        &metadata,
        projects,
        &template,
        sdk.commit(),
        rust,
    )?;
    if let Some((provider, _)) = &shared {
        // Resolve the new local edges offline. Their addition may not move any pinned
        // identity or attach new registry edges to the validated dependency graph.
        super::registry_inventory::read(rust, out)?;
        lock = super::read_lock(out)?;
        let linked = super::registry_lock::RegistryLock::parse(&lock)?;
        if !resolved.unchanged_with_added_local(linked, SHARED) {
            return Err(
                tr("Sharing registry dependencies changed the pinned package graph").into(),
            );
        }
        bindings.insert(
            provider.clone(),
            registry_rustc::Bindings {
                externs: BTreeMap::from([("mod_api".into(), prebuilt::library(&deps, "mod_api")?)]),
                link_args: sibling_link_args(),
            },
        );
    }
    if asks {
        // Review the final lock consumed by the offline, locked build, including
        // the shared library package when present.
        (options.consent)(&inventory, &lock, sdk.commit())?;
        if super::read_lock(out)? != lock {
            return Err(
                tr("Sharing registry dependencies changed the pinned package graph").into(),
            );
        }
    }
    let mut externs = prebuilt::wrapper_externs(&deps)?;
    externs.insert("mod_vocab".into(), prebuilt::library(&deps, "mod_vocab")?);
    for (name, path) in &externs {
        prebuilt::refuse_closure_rlib("horizon_patch", name, path)?;
    }
    let mut link_args = Vec::new();
    if cfg!(target_os = "linux") {
        link_args.push("-Wl,--disable-new-dtags".into());
        link_args.push("-Wl,-rpath,$ORIGIN".into());
    }
    if cfg!(target_os = "android") {
        link_args.push("-Wl,-rpath,$ORIGIN".into());
    }
    if cfg!(target_os = "macos") {
        link_args.push("-Wl,-rpath,@executable_path".into());
    }
    bindings.insert(
        out.to_path_buf(),
        registry_rustc::Bindings { externs, link_args },
    );
    if previous.exists() {
        keep_unchanged_times(out, &previous).map_err(|e| e.to_string())?;
        fs::remove_dir_all(&previous).map_err(|e| e.to_string())?;
    }
    let mut command = super::cargo(rust, out, "build");
    command
        .args(WORKSPACE_SELECTION)
        .args([
            "--lib",
            "--offline",
            "--locked",
            "--release",
            "--target",
            rust.host.target,
        ])
        .arg("--target-dir")
        .arg(target_dir)
        .arg("--message-format=json-render-diagnostics");
    configure_cargo_timings(&mut command, options.diagnostics.timings);
    if options.diagnostics.timings {
        clear_stale_timing_report(target_dir);
    }
    // Cargo draws its bar only on a terminal unless told to; into a pipe it needs a width too.
    command
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        .env("CARGO_TERM_PROGRESS_WIDTH", "80");
    let wrapper = compiler_plan(rust, game, bindings);
    wrapper.configure(&mut command, &out.join("rustc-plan.json"), options.adapter)?;
    let messages = out.join("cargo-messages.jsonl");
    let mut messages_file = fs::File::create(&messages).map_err(|e| e.to_string())?;
    let verbose = options.diagnostics.verbose;
    let mut streamed: Option<Result<super::registry_runtime::Outputs, String>> = None;
    let result = super::run_checked_streaming(
        command,
        tr("Compiling registry mod libraries"),
        verbose,
        |line| {
            for event in super::parse_cargo(line) {
                if let super::Cargo::Progress(done, total) = event {
                    (options.on_units)(done, total);
                }
            }
        },
        |stdout| {
            streamed = Some(super::registry_runtime::Outputs::stream(
                stdout,
                &mut messages_file,
                |rendered| {
                    if verbose {
                        super::write_verbose_block(rendered);
                    }
                },
            ));
        },
    );
    if options.diagnostics.timings {
        (options.on_timings)(timing_report_path(target_dir));
    }
    if matches!(&result, Err(failure) if failure.error == super::CANCELLED) {
        return Err(super::CANCELLED.to_string().into());
    }
    let outputs = match (streamed.transpose(), &result) {
        (Ok(Some(outputs)), _) => outputs,
        (Ok(None), Err(failure)) => return Err(failure.error.clone().into()),
        (Ok(None), Ok(())) => return Err("Cargo build messages were not read".into()),
        (Err(error), _) => return Err(streamed_failure(error, &result).into()),
    };
    if let Some(patch) = &patch {
        patch.log()?;
    }
    super::append_log(&fs::read_to_string(&messages).map_err(|e| e.to_string())?)?;
    if let Err(failure) = result {
        let mut error = format!("{}\n{}", failure.error, outputs.errors.join("\n"));
        if error.contains("E0277") || error.contains("E0308") {
            error.push_str(&format!("\n\n{}", crate::i18n::tr("SDK values keep the SDK's Rust crate identities. A registry-built copy of a trait or type is not interchangeable, even at the same version. Type mismatches are refused; SDK libraries are never substituted.")));
        }
        return Err(error.into());
    }
    let binary = game.join("bin").join(if cfg!(windows) {
        "horizon-client.exe"
    } else {
        "horizon-client"
    });
    let release = target_dir.join(rust.host.target).join("release");
    let mut runtime = prebuilt::runtime_libraries(rust, &sdk, game)?;
    // The prebuilt game's own libraries and executable, before this build's are added.
    let game_libraries = [runtime.as_slice(), std::slice::from_ref(&binary)].concat();
    let sdk_libraries = runtime.len();
    for &index in &resolution.order {
        let project = &projects[index];
        let library = release.join(prebuilt::dylib_name(&project.crate_name()));
        super::library_record::validate_exports(&library, &project.bundle.manifest.id)?;
        super::library_record::stamp(
            &library,
            sdk.commit(),
            &project.bundle.manifest.id,
            &project.bundle.manifest.version.to_string(),
            false,
        )?;
        runtime.push(library);
    }
    if shared.is_some() {
        let library = release.join(prebuilt::dylib_name(SHARED));
        super::library_record::validate_exports(&library, SHARED)?;
        super::library_record::stamp(&library, sdk.commit(), SHARED, "0", true)?;
        runtime.push(library);
    }
    let library = release.join(prebuilt::dylib_name("horizon_patch"));
    super::library_record::validate_exports(&library, "horizon_patch")?;
    super::library_record::stamp(&library, sdk.commit(), "horizon_patch", "0", true)?;
    runtime.push(library);
    // Each built library with the SDK providers linked into it: the shared library's when several
    // mods share the provider, otherwise each mod's own library that reaches it.
    let roots: Vec<_> = projects
        .iter()
        .map(|project| {
            out.join("native-api")
                .join(&project.bundle.manifest.id)
                .join("Cargo.toml")
        })
        .collect();
    let mut linked: BTreeMap<PathBuf, std::collections::BTreeSet<String>> = BTreeMap::new();
    for provider in &providers {
        let files = match &shared {
            Some((_, ids)) if ids.contains(&provider.id) => {
                vec![release.join(prebuilt::dylib_name(SHARED))]
            }
            _ => metadata
                .linking(&provider.id, &roots)?
                .into_iter()
                .map(|index| release.join(prebuilt::dylib_name(&projects[index].crate_name())))
                .collect(),
        };
        for file in files {
            linked.entry(file).or_default().insert(provider.id.clone());
        }
    }
    let built: Vec<_> = runtime[sdk_libraries..]
        .iter()
        .map(|file| (file.clone(), linked.remove(file).unwrap_or_default()))
        .collect();
    outputs.system_providers(&providers, target_dir, &built, &game_libraries)?;
    for library in outputs.runtime(&metadata.runtime_packages()?, target_dir)? {
        if let Some(existing) = runtime
            .iter()
            .find(|existing| existing.file_name() == library.file_name())
        {
            if fs::read(existing).map_err(|e| e.to_string())?
                != fs::read(&library).map_err(|e| e.to_string())?
            {
                return Err(format!(
                    "Native runtime output {} conflicts with an immutable SDK library",
                    library.display()
                )
                .into());
            }
        } else {
            runtime.push(library);
        }
    }
    if cfg!(any(target_os = "linux", target_os = "android")) {
        super::registry_runtime::shadows(&runtime[sdk_libraries..], &game_libraries)?;
    }
    Ok((binary, runtime))
}

/// Gives each file under `staged` whose bytes equal the file at the same place under `previous`
/// that file's modified time.
fn keep_unchanged_times(staged: &Path, previous: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(staged)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let old = previous.join(entry.file_name());
        if kind.is_dir() {
            if old.is_dir() {
                keep_unchanged_times(&entry.path(), &old)?;
            }
        } else if kind.is_file() {
            let Ok(meta) = fs::symlink_metadata(&old) else {
                continue;
            };
            if meta.is_file()
                && meta.len() == entry.metadata()?.len()
                && fs::read(&old)? == fs::read(entry.path())?
            {
                fs::File::options()
                    .write(true)
                    .open(entry.path())?
                    .set_modified(meta.modified()?)?;
            }
        }
    }
    Ok(())
}

/// The SDK libraries a crate of mod `id` compiles against: `mod_api` and `mod_vocab` always, and
/// each SDK package it names (`named`: the name its code uses, and the library), the internals
/// facade aside, which is a crate of its own.
fn sdk_externs(
    deps: &Path,
    id: &str,
    named: impl IntoIterator<Item = (String, &'static str)>,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut externs: BTreeMap<String, PathBuf> = BTreeMap::from([
        ("mod_api".into(), prebuilt::library(deps, "mod_api")?),
        ("mod_vocab".into(), prebuilt::library(deps, "mod_vocab")?),
    ]);
    for (name, path) in &externs {
        prebuilt::refuse_closure_rlib(id, name, path)?;
    }
    for (name, package) in named {
        if package != "internals" {
            let path = prebuilt::library(deps, package)?;
            prebuilt::refuse_closure_rlib(id, package, &path)?;
            externs.insert(name, path);
        }
    }
    Ok(externs)
}

#[cfg(test)]
mod tests {
    /// A restaged file whose bytes didn't change keeps its old modified time, so cargo reuses
    /// what it built from it; a changed or new file keeps its new one.
    #[test]
    fn only_unchanged_staged_files_keep_their_old_time() {
        let root = tempfile::tempdir().unwrap();
        let (old, new) = (root.path().join("stage.old"), root.path().join("stage"));
        for dir in [&old, &new] {
            fs::create_dir_all(dir.join("src")).unwrap();
        }
        let then = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        for (name, text) in [("src/lib.rs", "same"), ("Cargo.toml", "old")] {
            let path = old.join(name);
            fs::write(&path, text).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(then)
                .unwrap();
        }
        fs::write(new.join("src/lib.rs"), "same").unwrap();
        fs::write(new.join("Cargo.toml"), "new").unwrap();
        fs::write(new.join("src/added.rs"), "added").unwrap();
        keep_unchanged_times(&new, &old).unwrap();
        let modified = |name: &str| fs::metadata(new.join(name)).unwrap().modified().unwrap();
        assert_eq!(modified("src/lib.rs"), then);
        assert_ne!(modified("Cargo.toml"), then);
        assert_ne!(modified("src/added.rs"), then);
    }

    use super::*;

    #[test]
    fn native_library_features_resolve_cargo_edges_with_unified_defaults() {
        use horizon_platform::mod_package::manifest::{Manifest, Side};

        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let write_package = |id: &str, cargo: &toml::Table| {
            let dir = root.join(id);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
            fs::write(dir.join("Cargo.toml"), cargo.to_string()).unwrap();
        };
        write_package(
            "physics",
            &toml::toml! {
                [package] name = "physics" version = "1.0.0" edition = "2024"
                [features] default = ["std"] std = [] simd = ["math"] math = [] parallel = []
            },
        );
        for (second_consumer, expected) in [
            (false, &["math", "simd"][..]),
            (true, &["default", "math", "parallel", "simd", "std"][..]),
        ] {
            let mut declared = Vec::new();
            let mut edges = toml::Table::new();
            for (id, fields) in [
                ("consumer", "features=['simd'], default-features=false"),
                ("another", "features=['parallel']"),
            ]
            .into_iter()
            .take(if second_consumer { 2 } else { 1 })
            {
                let source = format!(
                    "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[dependencies]\nphysics={{version='^1', {fields}}}\n[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                    "a".repeat(40),
                    "b".repeat(40),
                );
                let manifest = Manifest::parse(&source).unwrap();
                let deps = dependencies::from_manifest(&manifest.dependencies, Side::Client);
                let mut cargo = toml::toml! {
                    [package] name = (id) version = "1.0.0" edition = "2024"
                };
                dependencies::rewrite(
                    id,
                    &mut cargo,
                    &[dependencies::Package {
                        dependency: &deps[0],
                        package: Some("physics"),
                    }],
                )
                .unwrap();
                write_package(id, &cargo);
                edges.insert(id.into(), wrapper_edge(id, id, Vec::new(), true).into());
                declared.push(deps);
            }
            let defaults = library_default_opt_outs(&declared);
            edges.insert(
                "physics".into(),
                wrapper_edge(
                    "physics",
                    "physics",
                    Vec::new(),
                    !defaults.contains("physics"),
                )
                .into(),
            );
            let mut cargo = toml::toml! {
                [package] name = "wrapper" version = "1.0.0" edition = "2024"
                [workspace] resolver = "2"
            };
            cargo.insert("dependencies".into(), edges.into());
            write_package("", &cargo);

            let output = std::process::Command::new(env!("CARGO"))
                .args(["tree", "--offline"])
                .args(WORKSPACE_SELECTION)
                .args([
                    "--edges",
                    "normal",
                    "--prefix",
                    "none",
                    "--format",
                    "{lib}|{f}",
                ])
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let tree = String::from_utf8(output.stdout).unwrap();
            let features = tree
                .lines()
                .find_map(|line| line.strip_prefix("physics|"))
                .unwrap();
            assert_eq!(features.split(',').collect::<Vec<_>>(), expected, "{tree}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn registry_adapter_compiles_facade_with_transitive_host_macro_metadata() {
        use std::{ffi::OsString, process::Command};
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/registry-facade-tests");
        fs::create_dir_all(&target).unwrap();
        let scratch = tempfile::tempdir_in(target).unwrap();
        let game = scratch.path().join("sdk");
        for folder in ["deps", "host", "native"] {
            fs::create_dir_all(game.join(folder)).unwrap();
        }
        let sysroot = Command::new("rustc")
            .arg("--print")
            .arg("sysroot")
            .output()
            .unwrap();
        assert!(sysroot.status.success());
        let rust = Toolchain {
            dir: PathBuf::from(String::from_utf8(sysroot.stdout).unwrap().trim()),
            host: crate::rust_toolchain::host().expect("supported test host"),
        };
        let macros = game.join("host").join(format!(
            "{}sdk_macros{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        let macro_source = scratch.path().join("macros.rs");
        fs::write(&macro_source, "extern crate proc_macro; #[proc_macro_derive(Marker)] pub fn marker(_: proc_macro::TokenStream) -> proc_macro::TokenStream { proc_macro::TokenStream::new() }").unwrap();
        let built = Command::new(rust.rustc())
            .args([
                "--crate-name",
                "sdk_macros",
                "--crate-type",
                "proc-macro",
                "--edition",
                "2024",
            ])
            .arg(&macro_source)
            .arg("-o")
            .arg(&macros)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let engine = game.join("deps/libhorizon_client-fixture.rmeta");
        let engine_source = scratch.path().join("engine.rs");
        fs::write(
            &engine_source,
            "pub use sdk_macros::Marker; #[derive(Marker)] pub struct Game;",
        )
        .unwrap();
        let built = Command::new(rust.rustc())
            .args([
                "--crate-name",
                "horizon_client",
                "--crate-type",
                "rlib",
                "--edition",
                "2024",
                "--emit",
                "metadata",
                "-C",
                "prefer-dynamic",
                "--target",
                rust.host.target,
            ])
            .arg(&engine_source)
            .arg("--extern")
            .arg(format!("sdk_macros={}", macros.display()))
            .arg("-o")
            .arg(&engine)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let facade = scratch.path().join("facade");
        fs::create_dir_all(&facade).unwrap();
        let source = facade.join("lib.rs");
        fs::write(&source, "pub use horizon_client::Game;").unwrap();
        let mut plan = compiler_plan(
            &rust,
            &game,
            BTreeMap::from([(
                facade.clone(),
                registry_rustc::Bindings {
                    externs: BTreeMap::from([("horizon_client".into(), engine)]),
                    link_args: vec![],
                },
            )]),
        );
        plan.cache_wrapper = None;
        plan.workspace_wrapper = None;
        let args: Vec<OsString> = vec![
            rust.rustc().into_os_string(),
            source.into_os_string(),
            "--crate-name".into(),
            "facade".into(),
            "--crate-type".into(),
            "rlib".into(),
            "--edition".into(),
            "2024".into(),
            "--target".into(),
            rust.host.target.into(),
            "--emit".into(),
            "metadata".into(),
            "-o".into(),
            scratch.path().join("facade.rmeta").into_os_string(),
        ];
        let (program, arguments) = plan
            .arguments(args.clone(), Some(facade.clone()), scratch.path())
            .unwrap();
        let result = Command::new(program).args(arguments).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        // Render a real SDK-route executable workspace. Its SDK libraries are
        // binary externs, not Cargo source dependencies, including the host that
        // the SDK-owned template calls after the layer split.
        for name in [
            "mod_api",
            "mod_vocab",
            "horizon_mod_package",
            "horizon_mod_host",
        ] {
            let source = scratch.path().join(format!("{name}.rs"));
            fs::write(
                &source,
                if name == "horizon_mod_host" {
                    "pub fn main_with() {}"
                } else {
                    ""
                },
            )
            .unwrap();
            let result = Command::new(rust.rustc())
                .args([
                    "--crate-name",
                    name,
                    "--crate-type",
                    "rlib",
                    "--edition",
                    "2024",
                    "--emit",
                    "metadata",
                    "--target",
                    rust.host.target,
                ])
                .arg(source)
                .arg("-o")
                .arg(game.join(format!("deps/lib{name}-fixture.rmeta")))
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        fs::write(game.join(prebuilt::TEMPLATE), "fn main() { horizon_mod_host::main_with(); }\n/* MOD_ENTRIES */\n/* MOD_SLOTS */\n/* BUILT_MODS */\n").unwrap();
        let template = api::template(&game.join(prebuilt::TEMPLATE)).unwrap();
        let wrapper = scratch.path().join("wrapper");
        fs::create_dir_all(wrapper.join("src")).unwrap();
        fs::write(
            wrapper.join("Cargo.toml"),
            "[package]\nname='registry-game'\nversion='0.0.0'\nedition='2024'\n[workspace]\n",
        )
        .unwrap();
        fs::write(wrapper.join("src/main.rs"), api::main_rs(&template, &[])).unwrap();
        let bindings = prebuilt::wrapper_externs(&game.join("deps")).unwrap();
        let mut wrapper_plan = compiler_plan(
            &rust,
            &game,
            BTreeMap::from([(
                wrapper.clone(),
                registry_rustc::Bindings {
                    externs: bindings,
                    link_args: vec![],
                },
            )]),
        );
        wrapper_plan.cache_wrapper = None;
        wrapper_plan.workspace_wrapper = None;
        let mut wrapper_args = args.clone();
        wrapper_args[1] = wrapper.join("src/main.rs").into_os_string();
        wrapper_args[3] = "registry_game".into();
        wrapper_args[5] = "bin".into();
        *wrapper_args.last_mut().unwrap() = scratch.path().join("wrapper.rmeta").into_os_string();
        let (program, arguments) = wrapper_plan
            .arguments(wrapper_args.clone(), Some(wrapper.clone()), scratch.path())
            .unwrap();
        let result = Command::new(program).args(arguments).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        wrapper_plan
            .crates
            .get_mut(&wrapper)
            .unwrap()
            .externs
            .remove("horizon_mod_host");
        let (program, arguments) = wrapper_plan
            .arguments(wrapper_args, Some(wrapper), scratch.path())
            .unwrap();
        let result = Command::new(program).args(arguments).output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("E0433"));
        // The old registry route supplied deps alone, unlike the direct SDK route.
        plan.search = vec![game.join("deps")];
        let (program, arguments) = plan.arguments(args, Some(facade), scratch.path()).unwrap();
        let result = Command::new(program).args(arguments).output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("E0463"));
    }

    #[test]
    #[ignore = "requires an explicitly prepared private SDK, mod and launcher executable"]
    fn real_sdk_registry_compile() {
        let required =
            |name| PathBuf::from(std::env::var_os(name).expect("explicit fixture path required"));
        let game = required("HORIZON_TEST_REGISTRY_SDK");
        let folder = required("HORIZON_TEST_REGISTRY_MOD");
        let out = required("HORIZON_TEST_REGISTRY_OUT");
        let adapter = required("HORIZON_TEST_REGISTRY_ADAPTER");
        let bundles = super::super::bundles(&folder).unwrap();
        let projects: Vec<_> = bundles
            .iter()
            .map(|bundle| api::Project::read(bundle).unwrap())
            .collect();
        let declared = vec![Vec::new(); projects.len()];
        let inputs: Vec<_> = bundles
            .iter()
            .zip(&declared)
            .map(|(bundle, declarations)| dependencies::Mod {
                id: &bundle.manifest.id,
                version: &bundle.manifest.version,
                dependencies: declarations,
                has_api: true,
                code: true,
            })
            .collect();
        let resolution = dependencies::resolve(&inputs).unwrap();
        let rust = crate::rust_toolchain::install(|_| {}).unwrap();
        let approve = std::env::var_os("HORIZON_TEST_REGISTRY_DECLINE").is_none();
        let result = compile(
            &rust,
            &game,
            &out,
            &out.join("target"),
            &projects,
            &declared,
            &resolution,
            Options {
                consent: &|inventory, _, _| {
                    eprintln!("{}\n{}", inventory.label(), inventory.detail());
                    if approve {
                        Ok(())
                    } else {
                        Err(inventory.refusal())
                    }
                },
                adapter: &adapter,
                diagnostics: super::super::Diagnostics::default(),
                on_timings: &|_| {},
                on_units: &|_, _| {},
                on_step: &|_| {},
                moved: &Default::default(),
            },
        );
        if approve {
            let (binary, _) = result.unwrap();
            assert!(binary.is_file());
            eprintln!("compiled wrapper {}", binary.display());
        } else {
            assert!(result.unwrap_err().contains("not approved"));
            assert!(!out.join("cargo-messages.jsonl").exists());
            assert!(!out.join("target").exists());
            eprintln!(
                "detailed consent declined before target compilation or Cargo build messages"
            );
        }
    }

    #[test]
    fn timings_flag_adds_cargo_timings_arg_and_finds_retained_report() {
        let mut without = std::process::Command::new("cargo");
        without.arg("build");
        configure_cargo_timings(&mut without, false);
        let without_args: Vec<_> = without.get_args().collect();
        if std::env::var_os("HORIZON_NATIVE_CARGO_TIMINGS").is_none() {
            assert!(!without_args.iter().any(|arg| *arg == "--timings"));
        }

        let mut with = std::process::Command::new("cargo");
        with.arg("build");
        configure_cargo_timings(&mut with, true);
        let with_args: Vec<_> = with.get_args().collect();
        assert!(with_args.iter().any(|arg| *arg == "--timings"));

        let temp = tempfile::tempdir().unwrap();
        assert_eq!(timing_report_path(temp.path()), None);
        let timings_dir = temp.path().join("cargo-timings");
        fs::create_dir_all(&timings_dir).unwrap();
        let report = timings_dir.join("cargo-timing.html");
        fs::write(&report, "<html></html>").unwrap();
        assert_eq!(timing_report_path(temp.path()), Some(report.clone()));

        // A retained report from a previous build is cleared before the next `--timings`
        // run, so a run that fails before Cargo writes one reports nothing stale.
        clear_stale_timing_report(temp.path());
        assert_eq!(timing_report_path(temp.path()), None);
        assert!(!report.exists());
    }

    #[test]
    fn streamed_failure_keeps_the_cargo_error_when_both_fail() {
        let failure = Err(crate::native_mods::Ran {
            error: "cargo exited 101".to_string(),
        });
        assert_eq!(
            streamed_failure("messages file is full".to_string(), &failure),
            "messages file is full\ncargo exited 101"
        );
        assert_eq!(
            streamed_failure("messages file is full".to_string(), &Ok(())),
            "messages file is full"
        );
    }
}
