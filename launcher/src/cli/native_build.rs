use super::*;

pub(super) struct Options {
    pub(super) sync_internals: bool,
    pub(super) catalog: bool,
    pub(super) catalog_output: Option<PathBuf>,
    pub(super) folder: Option<PathBuf>,
    pub(super) server_output: Option<PathBuf>,
    pub(super) allow_jar_downloads: bool,
    pub(super) instance: Option<String>,
    pub(super) version: Option<String>,
    pub(super) update: bool,
    pub(super) trust_native_code: bool,
    pub(super) profile: Option<native_mods::Profile>,
    pub(super) mixins_from_source: bool,
    pub(super) back_up_worlds: bool,
    pub(super) timings: bool,
    pub(super) verbose: bool,
}
pub(super) fn run(options: Options, as_json: bool) -> Result<(), String> {
    let Options {
        sync_internals,
        catalog,
        catalog_output,
        folder,
        server_output,
        allow_jar_downloads,
        instance,
        version,
        update,
        trust_native_code,
        profile,
        mixins_from_source,
        back_up_worlds,
        timings,
        verbose,
    } = options;
    reject_native_build_json_diagnostics(as_json, timings, verbose)?;
    native_permission(trust_native_code)?;
    native_mods::mixins_from_source(mixins_from_source);
    // One refreshed snapshot of the lists for the whole command, as the app's builds.
    let _lists = native_mods::Operation::start();
    if catalog {
        let discovered =
            native_mods::pinned_catalog_with_modules(&folder.expect("required by clap"))?;
        let destination = catalog_output.ok_or("--catalog requires --catalog-output")?;
        let destination = discovered.snapshot(&destination)?;
        println!("{}", destination.display());
        return Ok(());
    }
    if sync_internals {
        let entries = native_mods::sync_internals(&folder.expect("required by clap"))?;
        println!(
            "{}",
            serde_json::to_string(&entries).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if trust_native_code {
        native_mods::trust_native_code();
    }
    let diagnostics = native_mods::Diagnostics { timings, verbose };
    let progress = native_progress(std::io::stderr().is_terminal());
    let steps = |step| {
        if let Some(label) = progress(step) {
            eprintln!("{label}");
        }
    };
    if let Some(output) = server_output {
        // Export mode records approval against the required source folder.
        // It does not read or change any instance.
        let folder = folder.unwrap();
        let base = match &version {
            Some(v) => backend::resolve_version(Some(v))?,
            // The instance's version is never looked at here: the newest installed
            // release or Nightly, or that one with `--update` (never a native build).
            None => native_mods::base_for(None, &backend::installed(), update)
                .ok_or_else(backend::no_version_installed)?,
        };
        let built = native_mods::build_server(
            &base,
            &folder,
            &output,
            profile,
            native_mods::ServerExport {
                allow_jar_downloads,
                diagnostics,
            },
            steps,
            registry_consent,
        )?;
        let built = std::path::absolute(&built).unwrap_or(built);
        let path = built.display().to_string();
        println!(
            "{}",
            trf("Built the server engine: {path}", &[("path", &path)])
        );
        println!(
            "{}",
            tr(
                "Point the server at it: set engine.path to this file in the server's \
                        server.toml (docs/hosting.md); the launcher writes nothing itself."
            )
        );
        return Ok(());
    }
    let target = match &instance {
        Some(name) => instances::find(name)?,
        None => instances::selected(),
    };
    let target = match profile {
        Some(profile) => {
            instances::edit_id(&target.id, |meta| meta.native_profile = Some(profile))?
        }
        None => target,
    };
    let base = match version {
        Some(v) => backend::resolve_version(Some(&v))?,
        None => {
            let plays = match target.resolve_version(None) {
                Err(e) if !update && target.held.on.is_some() => return Err(e),
                resolved => resolved.ok(),
            };
            native_mods::base_for(plays.as_deref(), &backend::installed(), update)
                .ok_or_else(backend::no_version_installed)?
        }
    };
    let explicit = folder.is_some() || profile.is_some();
    let profile = explicit.then_some(target.native_profile);
    let asked = native_mods::Asked {
        caller: native_mods::Caller::CommandLine,
        back_up: match back_up_worlds {
            true => native_mods::BackUp::All,
            false => native_mods::BackUp::Ask,
        },
        diagnostics,
    };
    // The installed mods are staged once this build has its turn: never before a wait.
    let built = match folder {
        Some(folder) => native_mods::build(
            &base,
            &folder,
            &target,
            profile,
            asked,
            steps,
            registry_consent,
        ),
        None => {
            native_mods::build_installed(&base, &target, profile, asked, steps, registry_consent)
        }
    };
    let built = built.map_err(|error| {
                    if let native_mods::Failed::Worlds(stake) = &error {
                        return trf(
                            "{error}\n{stay}: nothing changed. Or run again with --back-up-worlds to back them up into {backups} and build without the mods named.",
                            &[
                                ("error", &stake.text),
                                ("stay", &native_mods::fit::stay(&stake.stay)),
                                ("backups", &stake.backups.display().to_string()),
                            ],
                        );
                    }
                    if let native_mods::Failed::Mismatch(_) = error {
                        let error = error.to_string();
                        trf("{error} Run `cargo horizon-mod update --horizon {commit}` in each mod's folder to pin it to this game, then build again.", &[("error", &error), ("commit", &base)])
                    } else {
                        String::from(error)
                    }
                })?;
    println!(
        "{}",
        trf(
            "{build} built and selected for its instance.",
            &[("build", &built)]
        )
    );
    Ok(())
}
