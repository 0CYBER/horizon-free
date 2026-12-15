//! Prepare data for the final game command, before shell or graphics wrappers obscure it.
use super::{prepare_for_registry, Permission, PrepareError};
use crate::{
    browser::{horizon, installed, Kind, SourceId},
    i18n::trf,
    launch::{self, Launch},
};
use horizon_platform::mod_package::{
    manifest::{jar_requirements_for, JarConflict},
    mod_list::ModList,
    packages,
    selection::{self, LaunchArguments},
};
use std::{
    collections::BTreeSet,
    fmt, io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug)]
#[non_exhaustive]
pub enum LaunchError {
    Command { program: PathBuf, source: io::Error },
    Packages(packages::ReadError),
    Conflict(JarConflict),
    Prepare(PrepareError),
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command { program, source } => write!(f, "{}: {source}", program.display()),
            // The mod is compiled into the build, which can't start without its package: it
            // can't be left out here, so the player is told which one and how to drop it.
            Self::Packages(error) => {
                let id = match error {
                    packages::ReadError::Package { path, .. }
                    | packages::ReadError::NotNative { path, .. } => path.file_name(),
                    _ => None,
                };
                match id {
                    Some(id) => f.write_str(&trf(
                        "{error}
The native mod {id} in this build can't be read. Turn it off or remove it on the Mods page and build again, or pick another version for this instance.",
                        &[("error", &error.to_string()), ("id", &id.to_string_lossy())],
                    )),
                    None => fmt::Display::fmt(error, f),
                }
            }
            Self::Conflict(error) => f.write_str(&trf("SHA-512 {hash} names both {first_id} {first_version} and {second_id} {second_version}.", &[
                ("hash", error.first.sha512()), ("first_id", error.first.id()), ("first_version", error.first.version()),
                ("second_id", error.second.id()), ("second_version", error.second.version()),
            ])),
            Self::Prepare(error) => fmt::Display::fmt(error, f),
        }
    }
}
impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Command { source, .. } => source,
            Self::Packages(error) => error,
            Self::Conflict(error) => error,
            Self::Prepare(error) => error,
        })
    }
}

/// The launcher prepares data from manifests; compiled identity is the engine's responsibility.
/// The command must already include the instance/modpack, quick-play and global arguments.
/// Per-instance environment is applied here as well as by `launch::wrap`, so both see the same
/// effective home. No game, Java or native-source fixture is executed during preparation.
pub fn prepare_launch(
    command: &mut Command,
    launch: &Launch,
    permission: Permission<'_>,
) -> Result<(), LaunchError> {
    launch::apply_environment(command, launch);
    let command_error = |source| LaunchError::Command {
        program: command.get_program().into(),
        source,
    };
    let args = LaunchArguments::for_command(command).map_err(command_error)?;
    if args.is_information_request() {
        return Ok(());
    }
    let cwd = std::path::absolute(
        command
            .get_current_dir()
            .unwrap_or(std::path::Path::new(".")),
    )
    .map_err(command_error)?;
    let executable =
        std::fs::canonicalize(cwd.join(command.get_program())).map_err(command_error)?;
    let native = packages::adjacent_manifests(&executable).map_err(LaunchError::Packages)?;
    let state = ModList::load(&args.context.game_dir);
    let content: Vec<_> = selection::content_packages(
        &args.context.game_dir,
        &state.enabled,
        &args.context.dev_mods,
    )
    .collect();
    // A dedicated server or headless run never fetches a jar that takes no `data/`.
    let jars = jar_requirements_for(
        args.jar_side(),
        native
            .iter()
            .map(|p| &p.manifest)
            .chain(content.iter().map(|p| &p.package.manifest))
            .map(|m| (m.id.as_str(), m.jar.as_slice())),
    )
    .map_err(LaunchError::Conflict)?;
    let registry_owners = registry_owners(&args.context.game_dir);
    prepare_for_registry(&args.context.home, &jars, &registry_owners, permission)
        .map_err(LaunchError::Prepare)
}

/// Mod IDs installed from Horizon's reviewed registry in `game_dir`.
pub(super) fn registry_owners(game_dir: &Path) -> BTreeSet<String> {
    if !game_dir.is_dir() {
        return BTreeSet::new();
    }
    let Ok(list) = installed::Installed::load(game_dir) else {
        return BTreeSet::new();
    };
    list.entries
        .iter()
        .filter(|entry| {
            entry.source == SourceId::Horizon
                && entry.kind == Kind::Mod
                && !installed::file_missing(game_dir, entry)
        })
        .filter_map(|entry| horizon::mod_id(entry).map(str::to_owned))
        .collect()
}
