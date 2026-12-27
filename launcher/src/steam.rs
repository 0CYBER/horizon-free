//! Native Linux Steam shortcuts. SteamOS owns live imports. Editing an existing
//! entry (including removal) requires exiting Steam in Desktop Mode first.
mod vdf;

use crate::i18n::{tr, trf};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use horizon_platform::mod_package::locks::{locked, LockMode, Locked};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Problem>;

#[derive(Debug)]
enum Problem {
    Missing,
    Running,
    Format,
    Conflict,
    Path,
    Io(io::Error),
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Problem {
    fn message(self) -> String {
        match self {
            Self::Missing => tr("Open Steam and sign in on this desktop first.").into(),
            Self::Running => tr("Exit Steam in Desktop Mode, then try again.").into(),
            Self::Format => tr("Unrecognized Steam shortcuts file. Horizon left it alone.").into(),
            Self::Conflict => {
                tr("Steam shortcuts changed or conflict. Check the library and try again.").into()
            }
            Self::Path => {
                tr("Move Horizon to a folder without shell or control characters first.").into()
            }
            Self::Io(error) => trf(
                "Could not save the Steam shortcut. {error}",
                &[("error", &error.to_string())],
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Launcher,
    Instance { id: String, name: String },
}

struct Entry {
    name: String,
    exe: String,
    start: String,
    icon: String,
    options: String,
}

impl Target {
    fn entry(&self, exe: &Path, dir: &Path) -> Result<Entry> {
        // Steam may pass launch options through a shell. Only a fixed flag
        // and a URL-safe, unpadded encoding enter that command. Display
        // names are data, never arguments or filenames.
        let (name, options) = match self {
            Self::Launcher => ("Horizon Launcher".into(), "--steam-launcher".into()),
            Self::Instance { id, name } => (
                format!("Horizon — {}", name.replace(char::is_control, " ")),
                format!("play --steam-instance={}", URL_SAFE_NO_PAD.encode(id)),
            ),
        };
        let path = exe.to_str().ok_or(Problem::Path)?;
        if !exe.is_absolute()
            || path
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '`' | '$' | '\\' | '%'))
        {
            return Err(Problem::Path);
        }
        let icon = dir.join("horizon.png");
        Ok(Entry {
            name,
            exe: crate::desktop::quote(exe),
            start: crate::desktop::quote(exe.parent().ok_or(Problem::Path)?),
            icon: icon
                .to_str()
                .filter(|s| !s.contains(char::is_control))
                .ok_or(Problem::Path)?
                .into(),
            options,
        })
    }
}

/// A deleted id must never fall back to a display name or the current selection.
pub fn instance(encoded: &str) -> std::result::Result<crate::instances::Instance, String> {
    let id = URL_SAFE_NO_PAD
        .decode(encoded)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| tr("Invalid Steam shortcut. Add the instance again.").to_string())?;
    crate::instances::for_launch_id(&id)
}

/// Steam hides stderr. Only surface a pre-launch failure when the shell
/// never reached the handoff to the wrapper or game. Preserve game exit codes.
pub fn play(
    cmd: std::process::Command,
    launch: &crate::launch::Launch,
    run: impl FnOnce(std::process::Command) -> std::result::Result<i32, String>,
) -> std::result::Result<i32, String> {
    if launch.pre_launch.trim().is_empty() {
        return run(crate::launch::wrap(cmd, launch)?);
    }
    let dir = std::path::absolute(std::env::temp_dir())
        .and_then(tempfile::tempdir_in)
        .map_err(|error| {
            trf(
                "Could not check the pre-launch command. {error}",
                &[("error", &error.to_string())],
            )
        })?;
    let ready = dir.path().join("ready");
    let cmd = crate::launch::wrap_with_report(
        cmd,
        launch,
        &std::sync::atomic::AtomicBool::new(false),
        Some(&ready),
    )?;
    let code = run(cmd)?;
    if code != 0 && !ready.exists() {
        return Err(trf(
            "The pre-launch command failed (exit {code}). Check the instance settings.",
            &[("code", &code.to_string())],
        ));
    }
    Ok(code)
}

fn profiles(home: &Path) -> Result<Vec<PathBuf>> {
    let mut users = Vec::new();
    let mut roots = Vec::new();
    for root in [home.join(".steam/steam"), home.join(".local/share/Steam")] {
        let data = root.join("userdata");
        if !data.try_exists()? {
            continue;
        }
        let data = data.canonicalize()?;
        if roots.contains(&data) {
            continue;
        }
        if !roots.is_empty() {
            return Err(Problem::Conflict);
        }
        roots.push(data.clone());
        for entry in fs::read_dir(data)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                || !entry
                    .file_name()
                    .to_string_lossy()
                    .parse::<u32>()
                    .is_ok_and(|n| n > 0)
            {
                continue;
            }
            let config = entry.path().join("config");
            if config.is_dir() && !config.is_symlink() {
                users.push(config);
            }
        }
    }
    users.sort();
    users.dedup();
    if users.is_empty() {
        return Err(Problem::Missing);
    }
    Ok(users)
}

fn running(home: &Path) -> Result<bool> {
    let pid = home.join(".steam/steam.pid");
    if pid.try_exists()? {
        let pid = fs::read_to_string(pid)?
            .trim()
            .parse::<u32>()
            .map_err(|_| Problem::Running)?;
        if Path::new("/proc").join(pid.to_string()).try_exists()? {
            return Ok(true);
        }
    }
    // Also cover startup and shutdown outside the pid file's lifetime.
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        match fs::read_to_string(entry.path().join("comm")) {
            Ok(name) if matches!(name.trim_end(), "steam" | "steamwebhelper") => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(Problem::Running)
            }
            _ => {}
        }
    }
    Ok(false)
}

const LIMIT: usize = 16 * 1024 * 1024;

fn snapshot(path: &Path) -> Result<Option<Vec<u8>>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(Problem::Format);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(Problem::Format);
    }
    Ok(Some(bytes))
}

fn stage(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn publish(
    dir: &Path,
    before: Option<&[u8]>,
    after: &[u8],
    busy: impl Fn() -> Result<bool>,
) -> Result<()> {
    let path = dir.join("shortcuts.vdf");
    if after.len() > LIMIT {
        return Err(Problem::Format);
    }
    let staged = stage(dir, after)?;
    if let Some(old) = before {
        let mut backup = tempfile::Builder::new()
            .prefix("shortcuts.horizon-")
            .suffix(".bak")
            .tempfile_in(dir)?;
        backup.write_all(old)?;
        backup.as_file().sync_all()?;
        backup.keep().map_err(|e| e.error)?;
        File::open(dir)?.sync_all()?;
    }
    if busy()? {
        return Err(Problem::Running);
    }
    if snapshot(&path)?.as_deref() != before {
        return Err(Problem::Conflict);
    }
    if before.is_none() {
        staged.persist_noclobber(path).map_err(|e| e.error)?;
    } else {
        staged.persist(path).map_err(|e| e.error)?;
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// Only return account numbers for an explicit choice. Never pick the first
/// directory or infer a login from timestamps.
pub enum Outcome {
    Choose(Vec<String>),
    Note(String),
}

pub fn change(
    target: &Target,
    remove: bool,
    user: Option<&str>,
) -> std::result::Result<Outcome, String> {
    let home = dirs::home_dir().ok_or_else(|| Problem::Missing.message())?;
    Library {
        home: &home,
        exe: &crate::desktop::target(&crate::backend::update_target()),
        dir: &crate::backend::data_dir().join("steam"),
    }
    .change(target, remove, user, || running(&home), import)
    .map_err(Problem::message)
}

fn import(path: &Path) -> Result<()> {
    // The same OS action as Dolphin. It handles activation and URI encoding.
    let result = std::process::Command::new("steamos-add-to-steam")
        .arg(path)
        .output();
    match result {
        Ok(out) if out.status.success() => Ok(()),
        _ => Err(Problem::Running),
    }
}

// A concurrent fork can keep a descriptor until exec. Explicitly unlock at
// the end of the edit so that copy cannot block the next shortcut change.
fn lock_profile(file: File) -> Result<Locked> {
    locked(file, LockMode::Exclusive).map_err(|_| Problem::Conflict)
}

struct Library<'a> {
    home: &'a Path,
    exe: &'a Path,
    dir: &'a Path,
}

impl Library<'_> {
    fn change(
        &self,
        target: &Target,
        remove: bool,
        user: Option<&str>,
        busy: impl Fn() -> Result<bool>,
        send: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Outcome> {
        let users = profiles(self.home)?;
        let multiple = users.len() != 1;
        let number = |p: &Path| {
            p.parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let dir = match user {
            None if multiple => {
                return Ok(Outcome::Choose(users.iter().map(|p| number(p)).collect()))
            }
            Some(id) => users
                .iter()
                .find(|p| number(p) == id)
                .ok_or(Problem::Missing)?,
            None => &users[0],
        };
        let entry = target.entry(self.exe, self.dir)?;
        let lock = lock_profile(File::open(dir)?)?;
        // Address the locked directory even if a symlink is swapped while
        // we work. The Steam path is used only for discovery.
        use std::os::fd::AsRawFd;
        let locked = PathBuf::from(format!("/proc/self/fd/{}", lock.file().as_raw_fd()));
        let old = snapshot(&locked.join("shortcuts.vdf"))?;
        let (changed, present) = vdf::edit(old.as_deref(), &entry, remove)?;
        let live = busy()?;
        if live && (remove || multiple || present && changed.is_some()) {
            return Err(Problem::Running);
        }
        fs::create_dir_all(self.dir)?;
        use sha2::{Digest, Sha256};
        let identity = Sha256::digest(entry.options.as_bytes());
        let request = self
            .dir
            .join(format!("{}-{identity:x}.desktop", number(dir)));
        if !live {
            // An earlier handoff may have been cancelled. Only retry after Steam
            // has flushed its library and the result can be checked.
            if request.try_exists()? {
                fs::remove_file(&request)?;
            }
        }
        let Some(after) = changed else {
            return Ok(Outcome::Note(
                tr("Steam already has the requested state.").into(),
            ));
        };
        if !remove {
            stage(
                self.dir,
                include_bytes!("../../packaging/icons/hicolor/256x256/apps/horizon.png"),
            )?
            .persist(&entry.icon)
            .map_err(|e| e.error)?;
        }
        if live {
            let desktop = format!("[Desktop Entry]\nType=Application\nName={}\nExec={} {}\nIcon={}\nTerminal=false\nCategories=Game;\n",
            entry.name.replace('\\', "\\\\"), entry.exe, entry.options, entry.icon.replace('\\', "\\\\"));
            stage(self.dir, desktop.as_bytes())?
                .persist_noclobber(&request)
                .map_err(|_| Problem::Running)?;
            if let Err(error) = send(&request) {
                let _ = fs::remove_file(request);
                return Err(error);
            }
            Ok(Outcome::Note(
                tr("Request sent. Check your Steam library before trying again.").into(),
            ))
        } else {
            publish(&locked, old.as_deref(), &after, busy)?;
            Ok(Outcome::Note(
                tr("Steam shortcut saved. Open Steam to see the change.").into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests;
