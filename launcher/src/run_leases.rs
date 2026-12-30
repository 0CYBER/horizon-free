//! Shared tree-lock primitives. Persistent files are lock inodes, never busy markers.
use crate::native_cache::{Error, LockMode, Release};
use cap_std::fs::Dir;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, path::Path, process::Command, sync::Arc};

pub(crate) const SOURCE: &str = "HORIZON_RUNTIME_SOURCE";

pub(crate) fn mark(command: &mut Command, source: &Path) {
    command.env(SOURCE, source);
}

/// Whether `command` is Horizon's own game, [`mark`]ed with the folder it runs from.
pub(crate) fn is_horizon(command: &Command) -> bool {
    override_value(command, SOURCE).flatten().is_some()
}

// Outer None inherits the environment; inner None explicitly removes the variable.
fn override_value<'a>(command: &'a Command, key: &str) -> Option<Option<&'a std::ffi::OsStr>> {
    command
        .get_envs()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

// This adapter owns localized launcher errors; the kernel protocol lives below game/launcher.
pub(crate) struct Registry(Arc<horizon_platform::mod_package::runtime_leases::Registry>);
pub(crate) use horizon_platform::mod_package::runtime_leases::Claim;
impl Registry {
    fn at(data: &Path) -> Result<Arc<Self>, Error> {
        Self::with_release(data, Release::Unlock)
    }
    pub(crate) fn with_release(data: &Path, release: Release) -> Result<Arc<Self>, Error> {
        horizon_platform::mod_package::runtime_leases::Registry::with_release(data, release)
            .map(|registry| Arc::new(Self(registry)))
            .map_err(|error| Error::from(error).on(data))
    }
    pub(crate) fn open() -> Result<Arc<Self>, Error> {
        Self::at(&crate::backend::data_dir())
    }
    pub(crate) fn lock(self: &Arc<Self>, tree: &Dir, mode: LockMode) -> Result<Claim, Error> {
        self.0.lock(tree, mode).map_err(Into::into)
    }
}

/// The game's own command, as `snapshot` recorded it before wrappers: its program and
/// arguments, with the working directory and environment of `command`.
pub(crate) fn game_snapshot(command: &Command) -> std::io::Result<Option<Command>> {
    let Some(encoded) = override_value(command, GAME).flatten() else {
        return Ok(None);
    };
    let words: Vec<std::ffi::OsString> = serde_json::from_str(
        encoded
            .to_str()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?,
    )
    .map_err(std::io::Error::other)?;
    let image = words
        .first()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
    let mut game = Command::new(image);
    game.args(&words[1..]);
    if let Some(cwd) = command.get_current_dir() {
        game.current_dir(cwd);
    }
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => {
                game.env(key, value);
            }
            None => {
                game.env_remove(key);
            }
        }
    }
    Ok(Some(game))
}

/// Shared claims on every unit the game itself will lease when it starts from `executable`.
/// Windows runs the game from a runtime slot with no holder: the game then only locks
/// registered units, so the launcher registers (and holds) the ones it computes.
#[cfg(windows)]
pub(crate) fn game_units(command: &Command, executable: &Path) -> Result<Vec<Claim>, Error> {
    game_units_in(command, executable, &crate::backend::data_dir())
}

/// [`game_units`] in the launcher data folder `data` (for tests).
#[cfg(windows)]
pub(crate) fn game_units_in(
    command: &Command,
    executable: &Path,
    data: &Path,
) -> Result<Vec<Claim>, Error> {
    let snapshot = game_snapshot(command)?;
    let selection = horizon_platform::mod_package::selection::LaunchArguments::for_command(
        snapshot.as_ref().unwrap_or(command),
    )?;
    let data = canonical(data)?;
    let cwd = std::path::absolute(command.get_current_dir().unwrap_or(Path::new(".")))?;
    horizon_platform::mod_package::runtime_leases::lease_units(executable, &selection, &data, &cwd)
        .map_err(Into::into)
}

/// Launcher-owned primitives-in-use; this is not a standalone cleanup safety guarantee.
pub(crate) fn shared(command: &Command) -> Result<Vec<Claim>, Error> {
    let logs = override_value(command, "HORIZON_HOME").map_or_else(
        || std::env::var_os("HORIZON_HOME").map(std::path::PathBuf::from),
        |value| value.map(std::path::PathBuf::from),
    );
    let source = override_value(command, SOURCE)
        .flatten()
        .map(Path::new)
        .or_else(|| {
            // Another program's folder is the launcher's to stamp and lease only inside its own
            // folders, the only ones its cleanup removes. Java Edition's Java can be installed
            // where the player can't write, and stamping it there failed the launch (#18018).
            let program = Path::new(command.get_program());
            program
                .is_absolute()
                .then(|| program.parent())
                .flatten()
                .filter(|folder| launcher_owned(folder))
        });
    let mut paths = argument_paths(command)?;
    let registry = Registry::open()?;
    let mut claims = Vec::new();
    if let Some(home) = command.get_current_dir() {
        let home = canonical(home)?;
        // Claimed before its caches are stamped: a cleanup deleting one of them holds this
        // folder (#18669), so the launch is refused as busy rather than meeting a folder
        // detached mid-stamp.
        claims.push(
            Dir::open_ambient_dir(&home, cap_std::ambient_authority())
                .map_err(Error::from)
                .and_then(|directory| registry.lock(&directory, LockMode::Shared))
                .map_err(|error| naming(&home, error))?,
        );
        for relative in [".horizon-cache", "wasm-cache", "cache"] {
            stamp(&home.join(relative))?;
        }
        use horizon_platform::mod_package::{manifest::run_together, mod_list, Package};
        for folder in [mod_list::DIR, mod_list::NATIVE_DIR] {
            let paths = horizon_platform::mod_package::find(&home.join(folder));
            for package in run_together(&paths, |path| Package::read(path))
                .into_iter()
                .flatten()
            {
                if crate::browser::java::is_enabled(&home, &package.manifest.id) {
                    for jar in package.manifest.jar {
                        stamp(&jar.cache_path(&home.join("jars")))?;
                    }
                }
            }
        }
        paths.push(home);
    }
    if let Some(logs) = logs.filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(&logs).map_err(|error| naming(&logs, Error::from(error)))?;
        paths.push(canonical(&logs)?);
    }
    if let Some(source) = source {
        let source = canonical(source)?;
        if let Some(parent) = source.parent() {
            paths.push(parent.to_owned());
        }
        paths.push(source);
    }
    paths = paths
        .into_iter()
        .map(|path| canonical(&path))
        .collect::<Result<_, _>>()?;
    let data_dir = crate::backend::data_dir();
    let data = canonical(&data_dir)?;
    for leaf in paths.clone() {
        if leaf.starts_with(&data) && leaf != data {
            for parent in leaf.ancestors().skip(1).take_while(|p| *p != data) {
                paths.push(parent.to_owned());
            }
        }
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return Ok(claims);
    }
    for path in &paths {
        stamp(path)?;
    }
    for path in paths {
        claims.push(
            Dir::open_ambient_dir(&path, cap_std::ambient_authority())
                .map_err(Error::from)
                .and_then(|directory| registry.lock(&directory, LockMode::Shared))
                .map_err(|error| naming(&path, error))?,
        );
    }
    Ok(claims)
}

/// The folders the game's own arguments name, against the command's folder: the game and home
/// folders and every `--resources`. Native clients read prepared data from a different installed
/// version, so that tree is held as well as the executable's.
fn argument_paths(command: &Command) -> std::io::Result<Vec<std::path::PathBuf>> {
    use horizon_platform::mod_package::selection::{data_dir_with, Argument, LaunchArguments};
    let cwd = command.get_current_dir().unwrap_or(Path::new("."));
    // Every folder a `--resources` pair names. Only a scan, never fatal: an extra lease is safe,
    // and a word that names no folder has nothing to hold.
    let resources = || -> Vec<_> {
        command
            .get_args()
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|pair| pair[0] == "--resources")
            .map(|pair| cwd.join(pair[1]))
            .collect()
    };
    // Only Horizon's own game ([`mark`]ed) has the engine's argument grammar. A Java instance's
    // command (`java … --versionType release`) doesn't pair up, and its instance already knows
    // its game folder (#19719); prepare_command also runs non-game commands (including hooks and
    // tools), whose arguments are not the game's either.
    let Some(game) = game_snapshot(command)?.filter(|_| is_horizon(command)) else {
        return Ok(resources());
    };
    // The words before wrappers: a wrapper's own words shift the parser's option/value pairs,
    // and the game's last argument then has no value (#18328).
    let selection = LaunchArguments::for_command(&game)?;
    let mut paths = vec![selection.context.game_dir];
    // When neither `--home` nor `HORIZON_HOME` is set, `LaunchArguments` falls back to
    // the platform default (`~/.local/share/horizon`), which may not exist after moving
    // the data folder (#19709). Hold that default only when it exists: nothing leases a
    // folder that is not there yet, and the game creates it as it starts. An explicit
    // home is always held instead — an explicit `HORIZON_HOME` is created and held in
    // `shared`, and a missing explicit `--home` fails there naming the folder.
    let env = |key: &str| {
        override_value(&game, key).map_or_else(
            || std::env::var_os(key),
            |value| value.map(std::ffi::OsStr::to_owned),
        )
    };
    let default_home = std::path::absolute(cwd)?.join(data_dir_with(env).join("horizon"));
    let home_exists = selection.context.home.try_exists().map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "{}: {error}",
                crate::backend::plain(selection.context.home.clone()).display()
            ),
        )
    })?;
    if home_exists || selection.context.home != default_home {
        paths.push(selection.context.home);
    }
    // A wrapper can read another version's data (`wrapper --resources <B> -- game…`): hold
    // every folder its words name too.
    paths.extend(resources().into_iter().filter(|path| path.is_dir()));
    paths.extend(
        selection
            .rest
            .into_iter()
            .filter_map(|argument| match argument {
                Argument::Value(flag, value) if flag == "--resources" => Some(cwd.join(value)),
                _ => None,
            }),
    );
    Ok(paths)
}

/// Whether `path` is inside the launcher's data or build folder.
fn launcher_owned(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    [crate::backend::data_dir(), crate::backend::build_dir()]
        .into_iter()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| path.starts_with(root))
}

/// [`Path::canonicalize`], its error naming the folder.
fn canonical(path: &Path) -> Result<std::path::PathBuf, Error> {
    path.canonicalize()
        .map_err(|error| naming(path, Error::from(error)))
}

/// [`crate::storage::mark_used`], its error naming the folder.
fn stamp(path: &Path) -> Result<(), Error> {
    crate::storage::mark_used(path).map_err(|error| naming(path, error))
}

/// An I/O error at `path`, with the path: the bare OS error says nothing a player can act on.
fn naming(path: &Path, error: Error) -> Error {
    match error {
        Error::Io(error) => Error::Io(std::io::Error::new(
            error.kind(),
            format!(
                "{}: {error}",
                crate::backend::plain(path.to_owned()).display()
            ),
        )),
        error => error.on(path),
    }
}

#[cfg(test)]
mod tests;

pub(crate) const GAME: &str = "HORIZON_LAUNCHER_GAME_COMMAND";

/// Preserve the engine-owned argument grammar before wrappers obscure it.
pub(crate) fn snapshot(command: &mut Command) {
    // Only Horizon's game ([`mark`]ed) has that grammar: Minecraft: Java Edition's arguments
    // read as Horizon's fail to pair up (#17950).
    if !is_horizon(command) {
        return;
    }
    let words: Vec<_> = std::iter::once(command.get_program().to_owned())
        .chain(command.get_args().map(std::ffi::OsStr::to_owned))
        .collect();
    // serde serializes OsString as a primitive platform enum and integer/string sequence;
    // Vec<OsString> contains no fallible custom serializers or map keys.
    command.env(
        GAME,
        serde_json::to_string(&words).expect("OS string serialization"),
    );
}

/// How long a game may take to answer the launcher. macOS checks all of a new program before its
/// first start: about 3 s for the game's 220 MB on a fast Mac, over 10 s on a busy one. A game
/// that ends instead is noticed at once.
#[cfg(unix)]
const ANSWER: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(target_os = "macos") { 60 } else { 10 });

/// Unix holder owns the wrapped program; Windows retains its existing launch path. Once `stop` is
/// set, a game that has not answered yet is given up (`ErrorKind::Interrupted`).
pub(crate) fn spawn(
    command: &mut Command,
    piped: bool,
    stop: Option<&AtomicBool>,
) -> std::io::Result<std::process::Child> {
    spawn_captured(command, piped, stop).map(|(child, _)| child)
}

/// Like [`spawn`], also returning the holder's `run-records/<nonce>` capture directory when the
/// child runs behind a Unix holder with piped stdio (whose `Capture::install` redirects fds 1/2
/// into `{stdout,stderr}.log` inside that directory).
pub(crate) fn spawn_captured(
    command: &mut Command,
    piped: bool,
    stop: Option<&AtomicBool>,
) -> std::io::Result<(std::process::Child, Option<std::path::PathBuf>)> {
    spawn_inner(command, piped, stop).map_err(|error| {
        if error.kind() == std::io::ErrorKind::Interrupted && stopped(stop) {
            return error;
        }
        let said = said(&error);
        match write_launch_failure(&crate::backend::data_dir().join("logs"), command, &error) {
            Ok(path) => std::io::Error::new(
                error.kind(),
                format!("{said}; diagnostic log: {}", path.display()),
            ),
            Err(log_error) => std::io::Error::new(
                error.kind(),
                format!("{said}; could not write launcher diagnostic log: {log_error}"),
            ),
        }
    })
}

/// What the player reads of a failed launch: in their language when the game ended before it
/// answered.
#[cfg(not(target_os = "android"))]
fn said(error: &std::io::Error) -> String {
    use horizon_platform::mod_package::holder::Ended;
    match error.get_ref().and_then(|error| error.downcast_ref()) {
        Some(Ended(status)) => crate::i18n::trf(
            "the game ended while it was starting ({status})",
            &[("status", &status.to_string())],
        ),
        None => error.to_string(),
    }
}

/// Android's launcher starts no game itself: the app opens it as an activity.
#[cfg(target_os = "android")]
fn said(error: &std::io::Error) -> String {
    error.to_string()
}

fn write_launch_failure(
    directory: &Path,
    command: &Command,
    error: &std::io::Error,
) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    fs::create_dir_all(directory)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let path = directory.join(format!("launch-failure-{}-{nonce}.log", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    // Values can contain tokens (including custom wrapper arguments). Keep argument positions
    // and switch names, but never persist credentials or the private holder bootstrap env.
    let args: Vec<_> = command
        .get_args()
        .map(|arg| {
            let value = arg.to_string_lossy();
            if value.starts_with("--") && !value.contains('=') {
                value.into_owned()
            } else {
                "<redacted>".to_owned()
            }
        })
        .collect();
    writeln!(
        file,
        "program: {:?}\narguments (values redacted): {args:?}\ncwd: {:?}\nerror: {error}",
        command.get_program(),
        command.get_current_dir()
    )?;
    record_launch_path(&mut file, "program", Path::new(command.get_program()))?;
    let cwd = std::path::absolute(command.get_current_dir().unwrap_or(Path::new(".")))?;
    record_launch_path(&mut file, "working directory", &cwd)?;
    // Snapshotting may fail before exec: report completion-marker candidates, not only
    // the executable whose name used to hide all of these distinct failures.
    let image = cwd.join(command.get_program());
    let data = crate::backend::data_dir();
    for parent in image
        .ancestors()
        .skip(1)
        .take_while(|path| path.starts_with(&data))
    {
        record_launch_path(
            &mut file,
            "completion marker candidate",
            &parent.join(".installed"),
        )?;
    }
    #[cfg(target_os = "macos")]
    record_launch_path(
        &mut file,
        "control socket fallback parent",
        Path::new("/private/tmp"),
    )?;
    #[cfg(all(unix, not(target_os = "macos")))]
    record_launch_path(
        &mut file,
        "control socket fallback parent",
        Path::new("/tmp"),
    )?;
    for key in ["XDG_RUNTIME_DIR", "TMPDIR"] {
        let value = override_value(command, key).map_or_else(
            || std::env::var_os(key),
            |value| value.map(std::ffi::OsStr::to_owned),
        );
        writeln!(file, "{key}: {value:?}")?;
        if let Some(value) = value {
            record_launch_path(&mut file, key, Path::new(&value))?;
        }
    }
    Ok(path)
}

fn record_launch_path(file: &mut fs::File, role: &str, path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    match fs::metadata(path) {
        Ok(metadata) => writeln!(
            file,
            "{role}: {}: exists=true is-dir={} permissions={:?}",
            path.display(),
            metadata.is_dir(),
            metadata.permissions()
        ),
        Err(error) => writeln!(file, "{role}: {}: stat failed: {error}", path.display()),
    }
}

fn stopped(stop: Option<&AtomicBool>) -> bool {
    stop.is_some_and(|stop| stop.load(Ordering::Relaxed))
}

fn spawn_inner(
    command: &mut Command,
    piped: bool,
    stop: Option<&AtomicBool>,
) -> std::io::Result<(std::process::Child, Option<std::path::PathBuf>)> {
    #[cfg(any(not(unix), target_os = "android"))]
    let _ = (piped, stop);
    #[cfg(target_os = "android")]
    crate::android::open(command)?;
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use horizon_platform::mod_package::{holder, selection::LaunchArguments};
        let encoded = override_value(command, GAME)
            .flatten()
            .map(std::ffi::OsStr::to_owned);
        if let Some(encoded) = encoded {
            let words: Vec<std::ffi::OsString> =
                serde_json::from_str(encoded.to_str().ok_or(std::io::ErrorKind::InvalidData)?)?;
            let image = words.first().ok_or(std::io::ErrorKind::InvalidData)?;
            let cwd = std::path::absolute(command.get_current_dir().unwrap_or(Path::new(".")))?;
            let image = cwd.join(image);
            let executable = image.canonicalize().map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("resolve game executable {}: {error}", image.display()),
                )
            })?;
            if holder::capable(&executable)? {
                let mut game = Command::new(&executable);
                game.args(&words[1..]).current_dir(&cwd);
                let mut environment: std::collections::BTreeMap<_, _> =
                    std::env::vars_os().collect();
                for (key, value) in command.get_envs() {
                    if let Some(value) = value {
                        environment.insert(key.to_owned(), value.to_owned());
                    } else {
                        environment.remove(key);
                    }
                    match value {
                        Some(value) => {
                            game.env(key, value);
                        }
                        None => {
                            game.env_remove(key);
                        }
                    }
                }
                environment.remove(std::ffi::OsStr::new(GAME));
                let selection = LaunchArguments::for_command(&game)?;
                let data = crate::backend::data_dir().canonicalize()?;
                let trees = holder::managed_lease_paths(&executable, &selection, &data, &cwd)?;
                let program = holder::Program {
                    executable: command.get_program().to_owned(),
                    arguments: command.get_args().map(std::ffi::OsStr::to_owned).collect(),
                    environment: environment.into_iter().collect(),
                    directory: cwd,
                    raw_windows: None,
                };
                let prepared =
                    holder::Prepared::new(data.clone(), trees, program, &selection.context)?;
                let capture_dir = piped.then(|| prepared.record_dir().to_owned());
                let marker = horizon_platform::mod_package::local_control::Marker::runtime()?;
                let mut holder_command = Command::new(executable);
                // Private bootstrap ignores arguments; retaining the final command's arguments
                // also permits receiver harnesses whose process entry parses test filters first.
                holder_command.args(command.get_args());
                // Spawn inherits the caller's chosen pipe/terminal configuration.
                // Transfer stdio through the original Command is not possible; callers set
                // the same policy on the holder via the explicit mode below.
                if piped {
                    holder_command
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped());
                }
                if piped {
                    use std::os::unix::process::CommandExt;
                    holder_command.process_group(0);
                }
                return match holder::launch_while(
                    holder_command,
                    &marker,
                    &prepared,
                    std::time::Instant::now() + ANSWER,
                    || match stopped(stop) {
                        true => Err(std::io::ErrorKind::Interrupted.into()),
                        false => Ok(()),
                    },
                )? {
                    holder::Started::Holder { child } => Ok((child, capture_dir)),
                    holder::Started::Legacy(mut legacy) => {
                        if piped {
                            legacy
                                .stdin(std::process::Stdio::piped())
                                .stdout(std::process::Stdio::piped())
                                .stderr(std::process::Stdio::piped());
                            use std::os::unix::process::CommandExt;
                            legacy.process_group(0);
                        }
                        spawn_program(&mut legacy).map(|child| (child, None))
                    }
                };
            }
        }
    }
    command.env_remove(GAME);
    spawn_program(command).map(|child| (child, None))
}

fn spawn_program(command: &mut Command) -> std::io::Result<std::process::Child> {
    let cwd = std::path::absolute(command.get_current_dir().unwrap_or(Path::new(".")))?;
    command.spawn().map_err(|error| {
        if let Err(cwd_error) = fs::metadata(&cwd) {
            return std::io::Error::new(
                cwd_error.kind(),
                format!("open working directory {}: {cwd_error}", cwd.display()),
            );
        }
        std::io::Error::new(
            error.kind(),
            format!(
                "execute {} (working directory {}): {error}",
                Path::new(command.get_program()).display(),
                cwd.display()
            ),
        )
    })
}

/// Publish stable tree lock inodes before completing a newly installed unit.
pub(crate) fn publish(path: &Path) -> Result<(), Error> {
    let path = canonical(path)?;
    let registry = Registry::open()?;
    let data_dir = crate::backend::data_dir();
    let data = canonical(&data_dir)?;
    if !path.starts_with(&data) {
        return Ok(());
    }
    let mut units: Vec<_> = path
        .ancestors()
        .take_while(|unit| *unit != data)
        .map(Path::to_owned)
        .collect();
    for relative in [
        ".local/horizon-client/26.3",
        "resources",
        ".horizon-cache",
        "wasm-cache",
        "cache",
        "logs",
        "crash-reports",
    ] {
        let child = path.join(relative);
        if child.try_exists()? {
            units.extend(
                child
                    .ancestors()
                    .take_while(|unit| *unit != path)
                    .map(Path::to_owned),
            );
        }
    }
    for unit in units {
        let directory = Dir::open_ambient_dir(&unit, cap_std::ambient_authority())
            .map_err(|error| naming(&unit, Error::from(error)))?;
        drop(
            registry
                .lock(&directory, LockMode::Shared)
                .map_err(|error| error.on(&unit))?,
        );
    }
    Ok(())
}

/// Register older installations before startup can offer cleanup. Never scan Cargo artifacts.
pub(crate) fn publish_existing() -> Result<(), Error> {
    let data = crate::backend::data_dir();
    if !data.try_exists()? {
        return Ok(());
    }
    let mut units = vec![crate::backend::build_dir().join("native/target")];
    for collection in [
        data.join("versions"),
        data.join("instances"),
        crate::backend::build_dir().join("native/server-builds"),
    ] {
        match fs::read_dir(collection) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        let path = entry.path();
                        units.push(path.clone());
                        for relative in [
                            ".local/horizon-client/26.3",
                            "resources",
                            ".horizon-cache",
                            "wasm-cache",
                            "cache",
                            "logs",
                            "crash-reports",
                        ] {
                            units.push(path.join(relative));
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for profile in ["debug", "release", "fast", "developer"] {
        units.push(
            crate::backend::build_dir()
                .join("native/target")
                .join(profile),
        );
    }
    for unit in units {
        if unit.try_exists()? {
            publish(&unit)?;
        }
    }
    Ok(())
}

/// Held from before an executable becomes visible through its completion publication.
pub(crate) fn installation(
) -> Result<horizon_platform::mod_package::runtime_leases::Publication, Error> {
    use horizon_platform::mod_package::{
        locks::{LockMode, Release},
        runtime_leases::Registry,
    };
    let data = crate::backend::data_dir();
    Registry::with_release(&data, Release::Close)
        .map_err(|error| Error::from(error).on(&data))?
        .publication(LockMode::Shared)
        .map_err(Into::into)
}

pub(crate) mod control;
