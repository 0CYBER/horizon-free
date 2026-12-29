//! Selected-game holder bootstrap; production IO/signals are wired by the next layer.
use crate::{
    local_control::{Channel, Marker, connect},
    locks::LockMode,
    runtime_leases::{Claim, Registry, open_directory},
};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    sync::OnceLock,
    time::{Duration, Instant},
};
pub const ENV: &str = "HORIZON_RUNTIME_HOLDER";
pub const ENTRY: &str = "HORIZON_RUNTIME_ENTRY";
// Keep the scanner's wire bytes contiguous even when release optimization lowers
// comparisons to several immediate constants (notably on Apple Silicon).
#[used]
pub static CAPABILITY: [u8; 26] = *b"horizon-private-holder-v2;";
static LAUNCHER_DOWNLOAD: OnceLock<&'static str> = OnceLock::new();
/// The page where a player gets the newest launcher, named when the game refuses a folder the
/// launcher never registered. The product gives it (docs/layers.md#built-in-addresses); without
/// it the refusal names no site. A second call keeps the first page.
pub fn set_launcher_download(page: &'static str) {
    let _ = LAUNCHER_DOWNLOAD.set(page);
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tree {
    #[serde(
        serialize_with = "crate::local_control::path_out",
        deserialize_with = "crate::local_control::path_in"
    )]
    path: PathBuf,
    identity: [u64; 2],
    complete: Option<[u64; 2]>,
}
/// Retained descriptions prevent inode reuse between GUI snapshot and holder acknowledgment.
struct Snapshot {
    tree: Tree,
    directory: Dir,
    _complete: Option<File>,
}
fn identity(directory: &Dir) -> io::Result<[u64; 2]> {
    let meta = directory.dir_metadata()?;
    Ok([meta.dev(), meta.ino()])
}
fn completion(directory: &Dir) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = File::from_std(crate::runtime_leases::retained(
        directory.open_with(".installed", &options)?.into_std(),
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}
fn token(file: &File) -> io::Result<[u64; 2]> {
    let meta = file.metadata()?;
    Ok([meta.dev(), meta.ino()])
}
impl Snapshot {
    fn capture(path: &Path, complete: bool) -> io::Result<Self> {
        let directory = open_directory(path).map_err(|error| {
            let error = lease_error(error);
            io::Error::new(
                error.kind(),
                format!("open lease directory {}: {error}", path.display()),
            )
        })?;
        let file = complete
            .then(|| completion(&directory))
            .transpose()
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "open installation completion marker {}: {error}",
                        path.join(".installed").display()
                    ),
                )
            })?;
        let tree = Tree {
            path: path.to_owned(),
            identity: identity(&directory)?,
            complete: file.as_ref().map(token).transpose()?,
        };
        Ok(Self {
            tree,
            directory,
            _complete: file,
        })
    }
}
/// `data` is the folder whose `run-leases` registry `registry` opened, named in refusals.
fn acquire_snapshots(
    registry: &std::sync::Arc<Registry>,
    data: &Path,
    snapshots: &[Snapshot],
) -> io::Result<Vec<Claim>> {
    let claims = snapshots
        .iter()
        .map(|snapshot| {
            registry
                .lock(&snapshot.directory, LockMode::Shared)
                .map_err(|error| match error {
                    // The launcher never registered it: a launcher from before Windows runtime
                    // slots were registered (0.2.69 and older), or a start without its Play
                    // (a shortcut, or the executable under versions/).
                    crate::runtime_leases::Error::Io(error)
                        if error.kind() == io::ErrorKind::NotFound =>
                    {
                        refusal(
                            io::ErrorKind::NotFound,
                            unregistered(
                                &snapshot.tree.path,
                                data,
                                LAUNCHER_DOWNLOAD.get().copied(),
                            ),
                        )
                    }
                    crate::runtime_leases::Error::Busy => {
                        refusal(io::ErrorKind::WouldBlock, busy(Some(&snapshot.tree.path)))
                    }
                    error => lease_error(error),
                })
        })
        .collect::<io::Result<Vec<_>>>()?;
    for snapshot in snapshots {
        snapshot.tree.recheck()?;
    }
    Ok(claims)
}

impl Tree {
    fn snapshot(&self) -> io::Result<Snapshot> {
        let snapshot = Snapshot::capture(&self.path, self.complete.is_some())?;
        if snapshot.tree.identity != self.identity || snapshot.tree.complete != self.complete {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(snapshot)
    }
    fn recheck(&self) -> io::Result<Dir> {
        self.snapshot().map(|snapshot| snapshot.directory)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub executable: OsString,
    pub arguments: Vec<OsString>,
    pub environment: Vec<(OsString, OsString)>,
    #[serde(
        serialize_with = "crate::local_control::path_out",
        deserialize_with = "crate::local_control::path_in"
    )]
    pub directory: PathBuf,
    /// Lossless cmd.exe syntax from its owning wrapper planner, never recovered from args.
    pub raw_windows: Option<OsString>,
}
impl Program {
    fn command(&self) -> io::Result<Command> {
        let mut command = Command::new(&self.executable);
        if self.raw_windows.is_some() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        command.args(&self.arguments);
        command
            .current_dir(&self.directory)
            .env_clear()
            .envs(self.environment.iter().cloned());
        command.env_remove(ENV).env_remove(ENTRY);
        Ok(command)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    #[serde(deserialize_with = "crate::local_control::version")]
    version: u8,
    #[serde(
        serialize_with = "crate::local_control::path_out",
        deserialize_with = "crate::local_control::path_in"
    )]
    data: PathBuf,
    trees: Vec<Tree>,
}
/// Independently opened tree and completion objects prevent identity reuse for this process.
pub struct Acquired {
    _record: Option<File>,
    _capture: Option<Dir>,
    _claims: Vec<Claim>,
    _snapshots: Vec<Snapshot>,
}
impl Entry {
    fn validate(&self, maximum: usize) -> io::Result<()> {
        if self.trees.is_empty()
            || self.trees.len() > maximum
            || !self.trees.iter().any(|tree| tree.complete.is_some())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
    /// Strictly noncreating, gate before trees; used by holder and independent game entry.
    pub fn acquire(&self) -> io::Result<Acquired> {
        self.validate(16)?;
        let registry = Registry::existing(&self.data).map_err(lease_error)?;
        let snapshots = self
            .trees
            .iter()
            .map(Tree::snapshot)
            .collect::<io::Result<Vec<_>>>()?;
        let claims = acquire_snapshots(&registry, &self.data, &snapshots)?;
        self.check_image(&std::env::current_exe()?)?;
        Ok(Acquired {
            _record: None,
            _capture: None,
            _claims: claims,
            _snapshots: snapshots,
        })
    }
    fn check_image(&self, executable: &Path) -> io::Result<()> {
        let directory = open_directory(executable.parent().ok_or(io::ErrorKind::InvalidInput)?)
            .map_err(lease_error)?;
        let expected = identity(&directory)?;
        if !self.trees.iter().any(|tree| tree.identity == expected) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
    fn recheck(&self) -> io::Result<()> {
        self.trees
            .iter()
            .try_for_each(|tree| tree.recheck().map(drop))
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    entry: Entry,
    program: Program,
    record: record::Reference,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Reply {
    Acquired,
    Commit,
}
fn run(encoded: OsString, claims: &mut Option<Acquired>) -> io::Result<ExitStatus> {
    let marker: Marker = serde_json::from_str(encoded.to_str().ok_or(io::ErrorKind::InvalidData)?)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    // SAFETY: earliest-main private mode precedes threads and never resumes normal startup.
    unsafe {
        std::env::remove_var(ENV);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = connect(&marker, deadline)?;
    let channel = Channel::authenticate(stream, &marker, false, deadline)?;
    let (channel, request) = channel.receive::<Request>()?;
    *claims = Some(request.entry.acquire()?);
    request.entry.recheck()?;
    let channel = channel.send(&Reply::Acquired)?;
    let (channel, reply) = channel.receive::<Reply>()?;
    if !matches!(reply, Reply::Commit) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    request.entry.recheck()?;
    drop(channel);
    let mut command = request.program.command()?;
    command.env(ENTRY, request.record.encode()?);
    command.status().map_err(|error| {
        let program = Path::new(&request.program.executable).display();
        io::Error::new(error.kind(), format!("cannot start {program}: {error}"))
    })
}
/// Retain the contiguous capability marker without entering private holder mode.
#[inline(never)]
pub fn retain_capability() {
    // An address escaping through an opaque operation retains the actual static,
    // including under linker dead stripping.
    std::hint::black_box(&CAPABILITY);
}

/// Does nothing for ordinary startup. Private startup can never reach the normal game path.
pub fn enter() {
    retain_capability();
    let Some(encoded) = std::env::var_os(ENV) else {
        return;
    };
    let mut claims = None;
    let result = run(encoded, &mut claims);
    // The launcher shows the run's last line beside the exit code: without this one, a refusal
    // here, such as a wrapper that can't start, left only "exit status: 78".
    use io::Write;
    let code = match result {
        Err(error) => {
            let _ = writeln!(io::stderr(), "Horizon: {error}");
            78
        }
        Ok(status) => {
            #[cfg(unix)]
            if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
                let _ = writeln!(io::stderr(), "Horizon: {status}");
                std::process::exit(128 + signal);
            }
            status.code().unwrap_or(1)
        }
    };
    // These claims are deliberately still owned when ExitProcess/exit closes the process.
    std::process::exit(code);
}
/// A refusal the player reads as it is: the game prints it without the generic lease prefix.
#[derive(Debug)]
struct Refusal(String);
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}
fn refusal(kind: io::ErrorKind, text: String) -> io::Error {
    io::Error::new(kind, Refusal(text))
}
fn is_refusal(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Refusal>())
}
/// A path as the player knows it: canonical Windows paths lose their `\\?\` prefix.
fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    text.strip_prefix(r"\\?\")
        .map_or_else(|| text.clone(), str::to_owned)
}
fn unregistered(path: &Path, data: &Path, download: Option<&str>) -> String {
    let update = download.map_or_else(
        || "update it".to_owned(),
        |page| format!("install it from {page}"),
    );
    format!(
        "{} isn't registered in {}. If your launcher isn't the newest, {update}, then start \
         Horizon with its Play button.",
        shown(path),
        shown(&data.join("run-leases"))
    )
}
fn busy(path: Option<&Path>) -> String {
    let what = path.map_or_else(
        || "The game's folders are".to_owned(),
        |path| format!("{} is", shown(path)),
    );
    format!(
        "{what} being cleaned up by the launcher. Wait for it to finish, then start Horizon again."
    )
}
fn lease_error(error: crate::runtime_leases::Error) -> io::Error {
    match error {
        crate::runtime_leases::Error::Busy => refusal(io::ErrorKind::WouldBlock, busy(None)),
        crate::runtime_leases::Error::Io(error) => error,
        _ => io::ErrorKind::InvalidInput.into(),
    }
}
mod controller;
#[cfg(test)]
mod entry_tests;
mod record;
pub use controller::{Ended, Prepared, Started, capable, launch, launch_while};
mod game_entry;
pub use game_entry::{acquire, acquire_entry, lease_paths, managed_lease_paths};
#[cfg(test)]
mod tests;
