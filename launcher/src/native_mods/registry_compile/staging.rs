//! Disposable Cargo workspace. Only restore old timestamps after the final graph is approved.
use super::super::{api_route, copy_bundle, patch, registry_generate, Bundle};
use super::*;

pub(super) struct Staged<'a> {
    previous: PathBuf,
    pub(super) deps: PathBuf,
    pub(super) template: String,
    pub(super) bindings: Bindings,
    patch: Option<patch::Prepared<'a>>,
}

impl Workspace<'_> {
    pub(super) fn stage<'a>(
        &self,
        projects: &[api::Project<'a>],
        declared: &[Vec<dependencies::Dependency>],
        resolution: &dependencies::Resolution,
        options: &Options<'_>,
    ) -> Result<Staged<'a>, Stopped> {
        let Self {
            game,
            out,
            rust,
            sdk,
        } = *self;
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
        // The mods' folder is there without any mod too (isolation probes build that).
        fs::create_dir_all(out.join("native-api")).map_err(|e| e.to_string())?;
        let template = api::template(&game.join(api_route::TEMPLATE))?;
        let deps = game.join("deps");
        let mut members = Members {
            workspace: self,
            deps: &deps,
            template: &template,
            bindings: BTreeMap::new(),
            paths: Vec::new(),
            wrapper_deps: toml::Table::new(),
        };
        let opt_outs = library_default_opt_outs(declared);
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
            members.stage_mod(
                project,
                position,
                &declared[index],
                &packages,
                !opt_outs.contains(project.bundle.manifest.id.as_str()),
                &generated,
            )?;
        }
        // `[[native.mixin]]` rows: the patched crates join the workspace beside the mods, whose
        // crates their helpers call, and compile against the SDK like a mod.
        let patch = patch::prepare(
            rust,
            game,
            &out.join("fnr"),
            projects,
            sdk,
            options.diagnostics.verbose,
            options.on_step,
        )
        .map_err(Stopped::preparing_patch)?;
        if let Some(patch) = &patch {
            members.stage_patch(patch, projects)?;
        }
        let bindings = members.wrapper(patch.as_ref())?;
        Ok(Staged {
            previous,
            deps,
            template,
            bindings,
            patch,
        })
    }
}

/// The workspace manifest and compiler plan are built together in link order.
struct Members<'a> {
    workspace: &'a Workspace<'a>,
    deps: &'a Path,
    template: &'a str,
    bindings: Bindings,
    paths: Vec<String>,
    wrapper_deps: toml::Table,
}

impl Members<'_> {
    fn stage_mod(
        &mut self,
        project: &api::Project<'_>,
        position: usize,
        declared: &[dependencies::Dependency],
        packages: &BTreeMap<&str, &str>,
        default_features: bool,
        generated: &BTreeMap<&str, internals::Facade>,
    ) -> Result<(), Stopped> {
        let out = self.workspace.out;
        let bundle = project.bundle;
        let id = &bundle.manifest.id;
        let its_own = |error: String| Stopped::from(error).while_on(id);
        // Validate the whole local manifest closure without copying or executing its code.
        let inert = out.join("validation").join(id);
        registry_generate::stage(bundle, &inert, false)?;
        let relative = format!("native-api/{id}");
        let dest = out.join(&relative);
        copy_bundle(bundle, &dest)?;
        let mut todo = vec![PathBuf::new()];
        let mut seen = BTreeSet::new();
        while let Some(local) = todo.pop() {
            if !seen.insert(local.clone()) {
                continue;
            }
            let path = dest.join(&local).join("Cargo.toml");
            let mut manifest: toml::Table = fs::read_to_string(&path)
                .map_err(|e| e.to_string())?
                .parse()
                .map_err(|e| format!("Cargo.toml: {e}"))?;
            let named = rewrite_local(bundle, &local, &mut manifest, &mut todo)?;
            // A local crate that names the SDK gets its libraries as the mod's crate does (below).
            if !local.as_os_str().is_empty() && !named.is_empty() {
                self.bindings.insert(
                    dest.join(&local),
                    registry_rustc::Bindings {
                        externs: sdk_externs(self.deps, id, named)?,
                        link_args: Vec::new(),
                    },
                );
            }
            if local.as_os_str().is_empty() {
                let targets: Vec<_> = declared
                    .iter()
                    .map(|dependency| dependencies::Package {
                        dependency,
                        package: packages.get(dependency.id.as_str()).copied(),
                    })
                    .collect();
                let enabled = dependencies::rewrite(id, &mut manifest, &targets)
                    .map_err(|e| its_own(e.to_string()))?;
                let dependency =
                    wrapper_edge(&relative, &project.package, enabled, default_features);
                self.wrapper_deps
                    .insert(format!("mod_{position}"), dependency.into());
                self.stage_entry(bundle, &dest, &mut manifest)?;
            }
            fs::write(path, manifest.to_string()).map_err(|e| e.to_string())?;
        }
        let externs = sdk_externs(self.deps, id, project.api_dependencies())?;
        if internals::needed(&bundle.manifest)
            || project
                .api_dependencies()
                .iter()
                .any(|(_, package)| *package == "internals")
        {
            let facade = &generated[id.as_str()];
            self.stage_facade(project, position, &dest, facade)?;
        }
        self.bindings.insert(
            dest,
            registry_rustc::Bindings {
                externs,
                link_args: sibling_link_args(),
            },
        );
        self.paths.push(relative);
        Ok(())
    }

    fn stage_entry(
        &self,
        bundle: &Bundle,
        dest: &Path,
        manifest: &mut toml::Table,
    ) -> Result<(), Stopped> {
        let id = &bundle.manifest.id;
        let its_own = |error: String| Stopped::from(error).while_on(id);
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
                self.template,
                &[&bundle.manifest],
                self.workspace.sdk.commit(),
                id,
                &bundle.manifest.version.to_string(),
                &[],
            ),
        )
        .map_err(|e| e.to_string())?;
        let mut source = fs::read_to_string(&root).map_err(|e| its_own(e.to_string()))?;
        prebuilt::check_entry_root(&source, id).map_err(its_own)?;
        source.push_str(
            "\n#[allow(unsafe_code)]\n#[path = \"__horizon_entry.rs\"] mod __horizon_entry;\n",
        );
        fs::write(root, source).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn stage_facade(
        &mut self,
        project: &api::Project<'_>,
        position: usize,
        dest: &Path,
        facade: &internals::Facade,
    ) -> Result<(), Stopped> {
        let id = &project.bundle.manifest.id;
        let facade_relative = internals::relative(id);
        let facade_dir = self.workspace.out.join(&facade_relative);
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
            let path = prebuilt::facade_library(self.deps, name, self.workspace.sdk)?;
            prebuilt::refuse_closure_rlib(id, name, &path)?;
            facade_externs.insert(name.to_owned(), path);
        }
        self.bindings.insert(
            facade_dir,
            registry_rustc::Bindings {
                externs: facade_externs,
                link_args: Vec::new(),
            },
        );
        self.paths.push(facade_relative.clone());
        let mut manifest: toml::Table = fs::read_to_string(dest.join("Cargo.toml"))
            .map_err(|e| e.to_string())?
            .parse()
            .map_err(|e| format!("Cargo.toml: {e}"))?;
        let dependencies = manifest
            .entry("dependencies")
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .ok_or("invalid dependencies")?;
        let aliases = project
            .api_dependencies()
            .into_iter()
            .filter(|(_, package)| *package == "internals")
            .map(|(name, _)| name);
        for alias in aliases {
            dependencies.insert(alias, toml::toml! { path = (format!("../../{facade_relative}")) package = (facade_package.clone()) }.into());
        }
        fs::write(dest.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
        self.wrapper_deps.insert(
            format!("mod_{position}_internals"),
            toml::toml! { path = facade_relative package = facade_package }.into(),
        );
        Ok(())
    }

    fn stage_patch(
        &mut self,
        patch: &patch::Prepared<'_>,
        projects: &[api::Project<'_>],
    ) -> Result<(), Stopped> {
        let Workspace { game, out, sdk, .. } = *self.workspace;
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
            let externs: BTreeMap<_, _> = patch::sdk_externs(game, sdk)?.into_iter().collect();
            for (krate, path) in &externs {
                prebuilt::refuse_closure_rlib("horizon_patch", krate, path)?;
            }
            self.bindings.insert(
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
            self.paths.push(relative.clone());
            self.wrapper_deps.insert(
                name.clone(),
                toml::toml! { path = (relative) features = (sdk.game_features().iter().cloned().map(toml::Value::String).collect::<Vec<_>>()) }.into(),
            );
        }
        // The tool's workspace files would make the crates a second workspace inside this one.
        for file in ["Cargo.toml", "Cargo.lock"] {
            let _ = fs::remove_file(patch.dir.join(file));
        }
        Ok(())
    }

    fn wrapper(self, patch: Option<&patch::Prepared<'_>>) -> Result<Bindings, Stopped> {
        let Workspace { out, sdk, .. } = *self.workspace;
        fs::create_dir_all(out.join("src")).map_err(|e| e.to_string())?;
        let installs = patch.map(|patch| patch.installs.as_slice()).unwrap_or(&[]);
        let mut entry = prebuilt::library_entry(
            self.template,
            &[],
            sdk.commit(),
            "horizon_patch",
            "0",
            installs,
        );
        entry.push_str(prebuilt::PATCH_HOST_LINK);
        fs::write(out.join("src/lib.rs"), entry).map_err(|e| e.to_string())?;
        let mut manifest = toml::toml! { [package] name = "horizon_patch" version = "0.0.0" edition = "2024" [lib] crate-type = ["dylib"] [workspace] resolver = "2" };
        manifest
            .get_mut("workspace")
            .and_then(toml::Value::as_table_mut)
            .expect("generated workspace")
            .insert(
                "members".into(),
                self.paths
                    .into_iter()
                    .map(toml::Value::String)
                    .collect::<Vec<_>>()
                    .into(),
            );
        manifest.insert("dependencies".into(), self.wrapper_deps.into());
        fs::write(out.join("Cargo.toml"), manifest.to_string()).map_err(|e| e.to_string())?;
        Ok(self.bindings)
    }
}

/// Cargo target tables may bring in SDK crates and further local dependencies too.
fn rewrite_local(
    bundle: &Bundle,
    local: &Path,
    manifest: &mut toml::Table,
    todo: &mut Vec<PathBuf>,
) -> Result<Vec<(String, &'static str)>, Stopped> {
    prebuilt::leave_out_unused(manifest);
    let mut named = registry_generate::rewrite_dependencies(bundle, local, manifest, todo)?;
    if let Some(targets) = manifest
        .get_mut("target")
        .and_then(toml::Value::as_table_mut)
    {
        for (_, target) in targets.iter_mut() {
            if let Some(table) = target.as_table_mut() {
                named.extend(registry_generate::rewrite_dependencies(
                    bundle, local, table, todo,
                )?);
            }
        }
    }
    Ok(named)
}

impl<'a> Staged<'a> {
    pub(super) fn finish(
        mut self,
        out: &Path,
    ) -> Result<(Bindings, Option<patch::Prepared<'a>>), Stopped> {
        let mut externs = prebuilt::wrapper_externs(&self.deps)?;
        externs.insert(
            "mod_vocab".into(),
            prebuilt::library(&self.deps, "mod_vocab")?,
        );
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
        self.bindings.insert(
            out.to_path_buf(),
            registry_rustc::Bindings { externs, link_args },
        );
        if self.previous.exists() {
            keep_unchanged_times(out, &self.previous).map_err(|e| e.to_string())?;
            fs::remove_dir_all(&self.previous).map_err(|e| e.to_string())?;
        }
        Ok((self.bindings, self.patch))
    }
}
