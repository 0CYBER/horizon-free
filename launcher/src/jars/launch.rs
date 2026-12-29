//! Prepare data for the final game command, before shell or graphics wrappers obscure it.
use super::{fetch, prepare_for_registry, Permission, PrepareError};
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
    fmt, fs, io,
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

/// The isolated home starts empty. Only packages beside the leased executable
/// participate. Never scan the player's content folders, update their hash
/// index, prompt for permission, or fetch a missing dependency.
pub fn stage_isolated(
    command: &Command,
    source_home: &Path,
) -> Result<Option<tempfile::TempDir>, String> {
    use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::{Dir, OpenOptions};

    let args = LaunchArguments::for_command(command).map_err(|error| error.to_string())?;
    let executable = fs::canonicalize(command.get_program()).map_err(|error| error.to_string())?;
    let native = packages::adjacent_manifests(&executable).map_err(|_| {
        serde_json::json!({"kind":"dependency","error":"invalid_native_package"}).to_string()
    })?;
    let requirements = jar_requirements_for(
        args.jar_side(),
        native
            .iter()
            .map(|p| (p.manifest.id.as_str(), p.manifest.jar.as_slice())),
    )
    .map_err(|error| LaunchError::Conflict(error).to_string())?;
    if requirements.is_empty() {
        return Ok(None);
    }
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder
        .prefix("hz-jars-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let cache = Dir::open_ambient_dir(source_home, cap_std::ambient_authority())
        .and_then(|home| home.open_dir_nofollow("jars"));
    let mut read = OpenOptions::new();
    read.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        read.custom_flags(libc::O_NONBLOCK);
    }
    for requirement in requirements {
        let jar = &requirement.jar;
        let failure = |reason: &str| {
            serde_json::json!({
                "kind":"dependency", "error":reason, "required_by":requirement.owners,
                "jar":{"id":jar.id(), "version":jar.version(), "sha512":jar.sha512()}
            })
            .to_string()
        };
        let cache = cache
            .as_ref()
            .map_err(|_| failure("jar_cache_unavailable"))?;
        let file = cache
            .open_with(jar.cache_path(Path::new("")), &read)
            .map_err(|_| failure("jar_unavailable"))?;
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(failure("jar_not_regular"));
        }
        let dest = fs::File::create_new(jar.cache_path(stage.path()))
            .map_err(|error| failure(&error.to_string()))?;
        let actual = fetch::hash_reader::<sha2::Sha512>(file, dest)
            .map_err(|error| failure(&error.to_string()))?;
        if format!("{actual:x}") != jar.sha512() {
            return Err(failure("jar_hash_mismatch"));
        }
    }
    Ok(Some(stage))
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
