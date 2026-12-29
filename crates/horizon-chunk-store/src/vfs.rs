//! The file operations a store may use, and their implementation on the real filesystem.
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// The purpose of a write, for measuring bytes at the filesystem boundary.
#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum WriteClass {
    SectorPayload,
    SectorPadding,
    SectorRelocation,
    SectorIndex,
    SectorRoot,
    SectorCommit,
}

const WRITE_CLASSES: [WriteClass; 6] = [
    WriteClass::SectorPayload,
    WriteClass::SectorPadding,
    WriteClass::SectorRelocation,
    WriteClass::SectorIndex,
    WriteClass::SectorRoot,
    WriteClass::SectorCommit,
];

pub trait VFile: Send + Sync {
    /// Read at `offset` until `buf` is full or the file ends; returns the bytes read.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
    /// Write all of `buf` at `offset`, growing the file as needed.
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()>;
    /// Count a write by purpose. For a coalesced sector payload write, `padding`
    /// counts the zeros between records. Other writes pass zero. Padding longer
    /// than `buf` is `InvalidInput`, and nothing is written.
    fn write_classified(
        &self,
        buf: &[u8],
        offset: u64,
        _class: WriteClass,
        padding: usize,
    ) -> io::Result<()> {
        if padding > buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "padding longer than the write",
            ));
        }
        self.write_at(buf, offset)
    }
    /// Last modification time when the filesystem exposes it.
    fn modified(&self) -> Option<std::time::SystemTime> {
        None
    }
    fn len(&self) -> io::Result<u64>;
    fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }
    fn set_len(&self, len: u64) -> io::Result<()>;
    /// Make the file's contents and length durable.
    fn sync(&self) -> io::Result<()>;
}

pub trait Vfs: Send + Sync {
    /// Open for reading and writing. `create` makes a missing file; otherwise a missing
    /// file is `NotFound`.
    fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>>;
    /// Create a new regular file for reading and writing, failing with `AlreadyExists`
    /// if an entry already exists at `path`. On the real filesystem, never follows a
    /// symlink.
    fn create_new(&self, path: &Path) -> io::Result<Arc<dyn VFile>> {
        if self.exists(path) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.open(path, true)
    }
    /// Open an existing regular file for reading only, without requesting write access
    /// or following symlinks on the real filesystem.
    fn open_read_only(&self, path: &Path) -> io::Result<Arc<dyn VFile>> {
        self.open(path, false)
    }
    fn exists(&self, path: &Path) -> bool;
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// Replace `to` with `from` in the same directory, atomically with respect to a
    /// crash. A cross-directory rename returns `InvalidInput`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// The files directly in `dir`, sorted. A missing directory is empty.
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;
    /// Create missing directories and return their paths, outermost first. Each new
    /// directory's name is volatile until its parent is synced.
    fn create_dir_all(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;
    /// Establish each name in the directory chain before creating its descendants.
    /// An existing name may still be volatile, for example after an interrupted open.
    fn create_dir_all_durable(&self, dir: &Path) -> io::Result<()> {
        create_dir_chain(self, dir)
    }
    /// Make a directory's name durable, or fail if an earlier sync may have discarded
    /// the update and it cannot be safely reissued. `created` identifies a fresh name.
    fn sync_dir_entry(&self, name: &Path, _created: bool) -> io::Result<()> {
        self.sync_dir(parent_dir(name))
    }
    /// Establish the file names seen on open, or fail if a previous sync may have
    /// discarded one and it cannot be safely reissued.
    fn sync_existing_file_names(&self, dir: &Path) -> io::Result<()> {
        self.sync_dir(dir)
    }
    /// Make the creations, renames and removals in `dir` durable.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

#[cfg(test)]
thread_local! {
    pub(crate) static DIRECTORY_CREATE_CONTENTION: std::cell::Cell<Option<std::sync::mpsc::Sender<bool>>> =
        const { std::cell::Cell::new(None) };
}

fn lock_directory_creation() -> std::sync::MutexGuard<'static, ()> {
    static CREATE: Mutex<()> = Mutex::new(());
    #[cfg(test)]
    if let Some(observer) = DIRECTORY_CREATE_CONTENTION.take() {
        match CREATE.try_lock() {
            Ok(guard) => return guard,
            Err(std::sync::TryLockError::Poisoned(err)) => return err.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => observer.send(true).unwrap(),
        }
    }
    CREATE.lock().unwrap_or_else(|err| err.into_inner())
}

fn create_dir_chain(vfs: &(impl Vfs + ?Sized), dir: &Path) -> io::Result<()> {
    let _guard = lock_directory_creation();
    let names: Vec<_> = dir
        .ancestors()
        .filter(|path| path.parent().is_some() && !path.as_os_str().is_empty())
        .filter(|path| *path != Path::new("."))
        .collect();
    for name in names.into_iter().rev() {
        let created = vfs.create_dir_all(name)?;
        vfs.sync_dir_entry(name, !created.is_empty())?;
    }
    Ok(())
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Read exactly `buf.len()` bytes at `offset`, or fail with `UnexpectedEof`.
pub fn read_exact_at(file: &dyn VFile, buf: &mut [u8], offset: u64) -> io::Result<()> {
    if file.read_at(buf, offset)? == buf.len() {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

/// What `VFile::sync` asks of the operating system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// No sync at all: how fast the path is when durability is not asked for.
    None,
    /// `fsync(2)`. Durable on Linux; on macOS the drive may still hold the data in its
    /// volatile cache.
    Fsync,
    /// macOS `F_BARRIERFSYNC`: ordering without waiting for the drive's cache flush.
    /// Elsewhere the same as `Full`.
    Barrier,
    /// What Rust's `File::sync_data` does: `fdatasync` on Linux, `F_FULLFSYNC` on macOS.
    /// This is what Horizon's `RegionFile::sync` calls.
    Full,
}

/// What the store asked of the filesystem, counted for write amplification and syscall
/// budgets.
#[derive(Default, Debug)]
pub struct IoCounters {
    pub reads: AtomicU64,
    pub read_bytes: AtomicU64,
    pub writes: AtomicU64,
    pub written_bytes: AtomicU64,
    pub syncs: AtomicU64,
    pub opens: AtomicU64,
    classified_bytes: [AtomicU64; WRITE_CLASSES.len()],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoSnapshot {
    pub reads: u64,
    pub read_bytes: u64,
    pub writes: u64,
    pub written_bytes: u64,
    pub syncs: u64,
    pub opens: u64,
    classified_bytes: [u64; WRITE_CLASSES.len()],
}
impl IoSnapshot {
    pub fn classified_bytes(&self) -> impl Iterator<Item = (WriteClass, u64)> + '_ {
        WRITE_CLASSES.into_iter().zip(self.classified_bytes)
    }
}
impl IoCounters {
    pub fn snapshot(&self) -> IoSnapshot {
        IoSnapshot {
            reads: self.reads.load(Ordering::Relaxed),
            read_bytes: self.read_bytes.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
            written_bytes: self.written_bytes.load(Ordering::Relaxed),
            syncs: self.syncs.load(Ordering::Relaxed),
            opens: self.opens.load(Ordering::Relaxed),
            classified_bytes: std::array::from_fn(|i| {
                self.classified_bytes[i].load(Ordering::Relaxed)
            }),
        }
    }
}
impl std::ops::Sub for IoSnapshot {
    type Output = IoSnapshot;
    fn sub(self, before: IoSnapshot) -> IoSnapshot {
        IoSnapshot {
            reads: self.reads - before.reads,
            read_bytes: self.read_bytes - before.read_bytes,
            writes: self.writes - before.writes,
            written_bytes: self.written_bytes - before.written_bytes,
            syncs: self.syncs - before.syncs,
            opens: self.opens - before.opens,
            classified_bytes: std::array::from_fn(|i| {
                self.classified_bytes[i] - before.classified_bytes[i]
            }),
        }
    }
}

/// The real filesystem, with reads and writes at explicit offsets.
pub struct RealVfs {
    mode: SyncMode,
    pub counters: Arc<IoCounters>,
    #[cfg(all(test, any(unix, windows)))]
    fail_dir_sync: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Creation {
    Pending,
    Unresolved,
}

/// Not covered: if both a directory sync and its cleanup fail, restarting the
/// process without rebooting forgets which names may exist only in cache. A reopened
/// store can then report a successful sync and still lose the name on a power cut.
static CREATIONS: Mutex<BTreeMap<PathBuf, Creation>> = Mutex::new(BTreeMap::new());

fn canonical_entry(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(parent_dir(path).canonicalize()?.join(name))
}

fn tracked_entry(creations: &BTreeMap<PathBuf, Creation>, name: &Path) -> Option<PathBuf> {
    if creations.contains_key(name) {
        return Some(name.to_owned());
    }
    let mut siblings = creations
        .keys()
        .filter(|candidate| parent_dir(candidate) == parent_dir(name))
        .peekable();
    siblings.peek()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let metadata = std::fs::symlink_metadata(name).ok()?;
        if !metadata.is_dir() {
            return None;
        }
        siblings
            .find(|candidate| {
                std::fs::symlink_metadata(candidate).is_ok_and(|other| {
                    other.is_dir() && (metadata.dev(), metadata.ino()) == (other.dev(), other.ino())
                })
            })
            .cloned()
    }
    #[cfg(windows)]
    {
        if std::fs::symlink_metadata(name)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return None;
        }
        let canonical = name.canonicalize().ok()?;
        siblings
            .find(|candidate| {
                std::fs::symlink_metadata(candidate)
                    .is_ok_and(|metadata| !metadata.file_type().is_symlink())
                    && candidate.canonicalize().is_ok_and(|path| path == canonical)
            })
            .cloned()
    }
    #[cfg(not(any(unix, windows)))]
    None
}

#[cfg(unix)]
fn open_dir(dir: &Path) -> io::Result<File> {
    File::open(dir)
}

#[cfg(windows)]
fn open_dir(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
}

#[cfg(all(test, unix))]
#[test]
fn a_directory_case_alias_cannot_bypass_an_unresolved_creation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let name = dir.join("World");
    let alias = dir.join("world");
    let mut vfs = RealVfs::new(SyncMode::Full);
    vfs.create_dir_all(&name)?;
    vfs.fail_dir_sync = Some(dir.clone());
    assert!(vfs.sync_dir(&dir).is_err());
    if alias.exists() {
        assert!(
            RealVfs::new(SyncMode::Full)
                .sync_dir_entry(&alias, false)
                .is_err()
        );
    } else {
        std::fs::create_dir(&alias)?;
        RealVfs::new(SyncMode::Full).sync_dir_entry(&alias, false)?;
    }
    CREATIONS.lock().unwrap().remove(&name);
    Ok(())
}

impl RealVfs {
    pub fn new(mode: SyncMode) -> Self {
        Self {
            mode,
            counters: Arc::default(),
            #[cfg(all(test, any(unix, windows)))]
            fail_dir_sync: None,
        }
    }

    fn tracks_names(&self) -> bool {
        cfg!(any(unix, windows)) && self.mode != SyncMode::None
    }

    /// The outer result covers opening the parent; only the inner result can lose
    /// pending name updates.
    fn sync_names(
        &self,
        creations: &mut BTreeMap<PathBuf, Creation>,
        dir: &Path,
        entry: Option<(&Path, bool)>,
    ) -> io::Result<io::Result<()>> {
        if let Some((path, _)) = creations.iter().find(|(path, state)| {
            **state == Creation::Unresolved
                && match entry {
                    // Windows may spell the same directory name with different casing.
                    Some((name, _)) if !cfg!(windows) => *path == name,
                    _ => parent_dir(path) == dir,
                }
        }) {
            return Err(io::Error::other(format!(
                "cannot establish durability of {} after a failed directory sync",
                path.display()
            )));
        }
        self.counters.syncs.fetch_add(1, Ordering::Relaxed);
        #[cfg(any(unix, windows))]
        let file = match open_dir(dir) {
            Ok(file) => file,
            // A standard Windows user cannot open some system ancestors for writing.
            // Assume an untracked, existing name there predates us and is durable.
            // Check the whole parent so an alias of a tracked name cannot get a pass.
            #[cfg(windows)]
            Err(error)
                if matches!(entry, Some((_, false)))
                    && error.raw_os_error() == Some(5)
                    && !creations.keys().any(|path| parent_dir(path) == dir) =>
            {
                return Ok(Ok(()));
            }
            Err(error) => return Err(error),
        };
        #[cfg(any(unix, windows))]
        let synced = {
            if !file.metadata()?.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            self.flush_directory(dir, &file)
        };
        #[cfg(not(any(unix, windows)))]
        let synced: io::Result<()> = Ok(());
        creations.retain(|path, state| {
            if parent_dir(path) != dir || *state != Creation::Pending {
                return true;
            }
            if synced.is_err() {
                *state = Creation::Unresolved;
                return true;
            }
            false
        });
        Ok(synced)
    }

    #[cfg(any(unix, windows))]
    fn flush_directory(&self, _dir: &Path, file: &File) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_dir_sync.as_deref() == Some(_dir) {
            return Err(io::Error::other("injected directory flush failure"));
        }
        #[cfg(unix)]
        let synced = sync_file(file, self.mode);
        #[cfg(windows)]
        let synced = file.sync_all();
        synced
    }
}

struct RealFile {
    file: File,
    mode: SyncMode,
    counters: Arc<IoCounters>,
}

#[cfg(unix)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}
#[cfg(unix)]
fn pwrite(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}
#[cfg(windows)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}
#[cfg(windows)]
fn pwrite(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    write_all_at(buf, offset, |buf, offset| {
        std::os::windows::fs::FileExt::seek_write(file, buf, offset)
    })
}

#[cfg(any(test, windows))]
fn write_all_at(
    mut buf: &[u8],
    mut offset: u64,
    mut write: impl FnMut(&[u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    while !buf.is_empty() {
        match write(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                buf = &buf[written..];
                offset += written as u64;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[test]
fn positional_write_reports_zero_progress() {
    let mut lengths = [Ok(2), Ok(0), Ok(1)].into_iter();
    assert_eq!(
        write_all_at(b"abc", 5, |_, _| lengths.next().unwrap())
            .unwrap_err()
            .kind(),
        io::ErrorKind::WriteZero
    );
}

fn sync_file(file: &File, mode: SyncMode) -> io::Result<()> {
    match mode {
        SyncMode::None => Ok(()),
        SyncMode::Full => file.sync_data(),
        #[cfg(unix)]
        SyncMode::Fsync => {
            use std::os::fd::AsRawFd;
            // SAFETY: `fsync` on a descriptor this `File` owns.
            if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(target_vendor = "apple")]
        SyncMode::Barrier => {
            use std::os::fd::AsRawFd;
            // SAFETY: `fcntl` with a command that takes no argument, on an owned descriptor.
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[allow(unreachable_patterns)]
        _ => file.sync_data(),
    }
}

impl VFile for RealFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            match pread(&self.file, &mut buf[done..], offset + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.counters.reads.fetch_add(1, Ordering::Relaxed);
        self.counters
            .read_bytes
            .fetch_add(done as u64, Ordering::Relaxed);
        Ok(done)
    }
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        pwrite(&self.file, buf, offset)?;
        self.counters.writes.fetch_add(1, Ordering::Relaxed);
        self.counters
            .written_bytes
            .fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(())
    }
    fn write_classified(
        &self,
        buf: &[u8],
        offset: u64,
        class: WriteClass,
        padding: usize,
    ) -> io::Result<()> {
        let payload = buf.len().checked_sub(padding).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "padding longer than the write")
        })?;
        self.write_at(buf, offset)?;
        self.counters.classified_bytes[class as usize].fetch_add(payload as u64, Ordering::Relaxed);
        if padding > 0 {
            self.counters.classified_bytes[WriteClass::SectorPadding as usize]
                .fetch_add(padding as u64, Ordering::Relaxed);
        }
        Ok(())
    }
    // Windows can defer the last-write timestamp until all write handles close.
    // Keep the conservative default while a region is open there.
    #[cfg(not(windows))]
    fn modified(&self) -> Option<std::time::SystemTime> {
        self.file.metadata().ok()?.modified().ok()
    }
    fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.counters.syncs.fetch_add(1, Ordering::Relaxed);
        sync_file(&self.file, self.mode)
    }
}

impl Vfs for RealVfs {
    fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let file = if create && self.tracks_names() {
            let name = canonical_entry(path)?;
            let mut creations = CREATIONS.lock().unwrap();
            match options.clone().create_new(true).open(path) {
                Ok(file) => {
                    creations.insert(name, Creation::Pending);
                    file
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => options.open(path)?,
                Err(error) => return Err(error),
            }
        } else {
            options.create(create).truncate(false).open(path)?
        };
        self.counters.opens.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(RealFile {
            file,
            mode: self.mode,
            counters: self.counters.clone(),
        }))
    }
    fn create_new(&self, path: &Path) -> io::Result<Arc<dyn VFile>> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        let file = if self.tracks_names() {
            let name = canonical_entry(path)?;
            let mut creations = CREATIONS.lock().unwrap();
            let file = options.open(path)?;
            creations.insert(name, Creation::Pending);
            file
        } else {
            options.open(path)?
        };
        self.counters.opens.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(RealFile {
            file,
            mode: self.mode,
            counters: self.counters.clone(),
        }))
    }
    fn open_read_only(&self, path: &Path) -> io::Result<Arc<dyn VFile>> {
        if !std::fs::symlink_metadata(path)?.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "path is not a regular file",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "path is not a regular file",
            ));
        }
        self.counters.opens.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(RealFile {
            file,
            mode: self.mode,
            counters: self.counters.clone(),
        }))
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        if !cfg!(any(unix, windows)) {
            return std::fs::remove_file(path);
        }
        let name = canonical_entry(path)?;
        let mut creations = CREATIONS.lock().unwrap();
        #[cfg(windows)]
        let name = tracked_entry(&creations, &name).unwrap_or(name);
        let removed = std::fs::remove_file(path);
        if removed.is_ok()
            || removed
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            creations.remove(&name);
        }
        removed
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let dir = parent_dir(from).canonicalize()?;
        if dir != parent_dir(to).canonicalize()? {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.tracks_names() || from == to {
            return std::fs::rename(from, to);
        }
        let from_name = dir.join(from.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        let to_name = dir.join(to.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        if from_name == to_name {
            return std::fs::rename(from, to);
        }
        let mut creations = CREATIONS.lock().unwrap();
        std::fs::rename(from, to)?;
        if creations.remove(&from_name).is_some() || creations.contains_key(&to_name) {
            creations.insert(to_name, Creation::Pending);
        }
        Ok(())
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                files.push(entry.path());
            }
        }
        files.sort();
        Ok(files)
    }
    fn create_dir_all(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let mut missing: Vec<_> = dir
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && !path.is_dir())
            .collect();
        let mut created = Vec::new();
        while let Some(path) = missing.pop() {
            if path.file_name().is_none() && path.is_dir() {
                continue;
            }
            let tracking = if self.tracks_names() {
                Some((CREATIONS.lock().unwrap(), canonical_entry(path)?))
            } else {
                None
            };
            match std::fs::create_dir(path) {
                Ok(()) => {
                    if let Some((mut creations, name)) = tracking {
                        creations.insert(name, Creation::Pending);
                    }
                    created.push(path.to_owned());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {}
                Err(error) => return Err(error),
            }
        }
        Ok(created)
    }
    fn create_dir_all_durable(&self, dir: &Path) -> io::Result<()> {
        if self.tracks_names() && !dir.is_absolute() && !dir.as_os_str().is_empty() {
            create_dir_chain(self, &std::path::absolute(dir)?)
        } else {
            create_dir_chain(self, dir)
        }
    }
    fn sync_dir_entry(&self, name: &Path, created: bool) -> io::Result<()> {
        if !self.tracks_names() {
            if self.mode != SyncMode::None {
                self.counters.syncs.fetch_add(1, Ordering::Relaxed);
            }
            return Ok(());
        }
        let dir = parent_dir(name).canonicalize()?;
        let name = match name.file_name() {
            Some(segment) => dir.join(segment),
            None => name.canonicalize()?,
        };
        if std::fs::symlink_metadata(&name)?.file_type().is_symlink() {
            name.canonicalize()?;
            let target = dir.join(std::fs::read_link(&name)?);
            let names: Vec<_> = target
                .ancestors()
                .filter(|path| path.parent().is_some())
                .collect();
            for name in names.into_iter().rev() {
                self.sync_dir_entry(name, false)?;
            }
        }
        let mut creations = CREATIONS.lock().unwrap();
        let tracked = tracked_entry(&creations, &name).unwrap_or_else(|| name.clone());
        let pending = creations.get(&tracked) == Some(&Creation::Pending);
        let synced = self.sync_names(&mut creations, &dir, Some((&tracked, created)))?;
        if synced.is_err() && pending && std::fs::remove_dir(&name).is_ok() {
            creations.remove(&tracked);
        }
        synced
    }
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        if self.tracks_names() {
            let dir = dir.canonicalize()?;
            return self.sync_names(&mut CREATIONS.lock().unwrap(), &dir, None)?;
        }
        if self.mode != SyncMode::None {
            self.counters.syncs.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[test]
fn removing_a_case_alias_clears_the_failed_windows_creation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut vfs = RealVfs::new(SyncMode::Full);
    vfs.fail_dir_sync = Some(root.clone());
    let file = root.join("Region");
    let alias = root.join("region");
    vfs.open(&file, true)?;
    assert!(vfs.sync_dir(&root).is_err());
    let durable = RealVfs::new(SyncMode::Full);
    if alias.exists() {
        durable.remove(&alias)?;
    } else {
        std::fs::write(&alias, [])?;
        durable.remove(&alias)?;
        assert!(durable.sync_dir(&root).is_err());
        durable.remove(&file)?;
    }
    durable.sync_dir(&root)?;
    assert!(!file.exists());
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
#[test]
#[ignore = "daily"]
fn relative_durable_mkdir_syncs_the_working_directory_name() -> io::Result<()> {
    const CHILD: &str = "HORIZON_TEST_RELATIVE_DURABLE_MKDIR_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let cwd = std::env::current_dir()?.canonicalize()?;
        let mut vfs = RealVfs::new(SyncMode::Full);
        vfs.fail_dir_sync = Some(parent_dir(&cwd).to_owned());
        assert!(vfs.create_dir_all_durable(Path::new("world")).is_err());
        assert!(!Path::new("world").exists());
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let cwd = temp.path().join("parent/cwd");
    std::fs::create_dir_all(&cwd)?;
    let result = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "--include-ignored",
            "vfs::relative_durable_mkdir_syncs_the_working_directory_name",
        ])
        .env(CHILD, "1")
        .current_dir(cwd)
        .output()?;
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn review_durable_mkdir_stops_before_creating_descendants_on_sync_failure() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = temp.path().canonicalize()?;
    let child = parent.join("world/region");
    let mut vfs = RealVfs::new(SyncMode::Full);
    vfs.fail_dir_sync = Some(parent);
    assert_eq!(
        vfs.create_dir_all_durable(&child).unwrap_err().kind(),
        io::ErrorKind::Other
    );
    assert!(!child.exists());
    RealVfs::new(SyncMode::Full).create_dir_all_durable(&child)?;
    assert!(child.is_dir());
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn review_durable_mkdir_syncs_the_target_and_intermediate_link_parents() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let target_parent = root.join("target-parent");
    let intermediate = root.join("intermediate");
    std::fs::create_dir_all(target_parent.join("target"))?;
    std::fs::create_dir(&intermediate)?;
    symlink(target_parent.join("target"), intermediate.join("link"))?;
    symlink("intermediate/link", root.join("alias"))?;
    let child = root.join("alias/world");
    for parent in [target_parent.clone(), intermediate] {
        let mut vfs = RealVfs::new(SyncMode::Full);
        vfs.fail_dir_sync = Some(parent);
        assert_eq!(
            vfs.create_dir_all_durable(&child).unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert!(!child.exists());
    }
    RealVfs::new(SyncMode::Full).create_dir_all_durable(&child)?;
    assert!(target_parent.join("target/world").is_dir());
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn review_unsynced_remove_clears_a_failed_creation_for_other_instances() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let file = root.join("file");
    let mut vfs = RealVfs::new(SyncMode::Full);
    vfs.fail_dir_sync = Some(root.clone());
    vfs.open(&file, true)?;
    assert!(vfs.sync_dir(&root).is_err());
    let durable = RealVfs::new(SyncMode::Full);
    assert!(durable.sync_dir(&root).is_err());
    RealVfs::new(SyncMode::None).remove(&file)?;
    durable.sync_dir(&root)?;
    assert!(!file.exists());
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn round_three_mkdir_is_tracked_before_the_parent_can_sync() {
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child");
    let vfs = RealVfs::new(SyncMode::Full);
    assert_eq!(
        vfs.create_dir_all(&child).unwrap(),
        std::slice::from_ref(&child)
    );
    let name = canonical_entry(&child).unwrap();
    assert!(
        CREATIONS.lock().unwrap().get(&name) == Some(&Creation::Pending),
        "mkdir did not register the child before the parent could sync"
    );
    vfs.sync_dir(temp.path()).unwrap();
    assert!(!CREATIONS.lock().unwrap().contains_key(&name));
    vfs.sync_dir_entry(&child, true).unwrap();
    assert!(!CREATIONS.lock().unwrap().contains_key(&name));
}

#[cfg(all(test, unix))]
#[test]
fn round_two_parent_open_failure_does_not_block_existing_directory() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("parent");
    let existing = parent.join("existing");
    fs::create_dir_all(&existing).unwrap();
    let vfs = RealVfs::new(SyncMode::Full);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o300)).unwrap();
    let parent_open = File::open(&parent);
    let first = vfs.sync_dir_entry(&existing, false);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    if parent_open.is_ok() {
        return;
    }
    assert_eq!(
        parent_open.unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(first.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    vfs.create_dir_all_durable(&existing.join("world")).unwrap();
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::{
        Key, RecordStore,
        sector::{SectorOptions, SectorStore},
    };

    #[test]
    fn flush_directory_and_report_missing_directory() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = RealVfs::new(SyncMode::Full);
        vfs.sync_dir(temp.path()).unwrap();
        assert_eq!(
            vfs.sync_dir(&temp.path().join("missing"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn durable_directory_chain_clears_name_tracking() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("saves");
        let root = outer.join("world");
        let vfs = RealVfs::new(SyncMode::Full);
        vfs.create_dir_all_durable(&root).unwrap();
        let creations = CREATIONS.lock().unwrap();
        for dir in [&outer, &root] {
            assert!(dir.is_dir());
            assert!(!creations.contains_key(&canonical_entry(dir).unwrap()));
        }
    }

    #[test]
    fn access_denied_is_only_ignored_for_existing_ancestors() {
        let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
            return;
        };
        let parent = profile.parent().unwrap();
        let vfs = RealVfs::new(SyncMode::Full);
        if let Err(error) = vfs.sync_dir(parent) {
            assert_eq!(error.raw_os_error(), Some(5));
            vfs.sync_dir_entry(&profile, false).unwrap();
            assert_eq!(
                vfs.sync_dir_entry(&profile, true)
                    .unwrap_err()
                    .raw_os_error(),
                Some(5)
            );
        }
    }

    #[test]
    fn removed_file_can_be_recreated_while_old_handle_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("region");
        let vfs = RealVfs::new(SyncMode::Full);
        let old = vfs.open(&path, true).unwrap();
        old.write_at(b"old", 0).unwrap();
        vfs.sync_dir(temp.path()).unwrap();
        vfs.remove(&path).unwrap();
        let new = vfs.open(&path, true).unwrap();
        assert_eq!(new.len().unwrap(), 0);
        new.write_at(b"new", 0).unwrap();
        let mut bytes = [0; 3];
        read_exact_at(old.as_ref(), &mut bytes, 0).unwrap();
        assert_eq!(&bytes, b"old");
        vfs.sync_dir(temp.path()).unwrap();
    }

    #[test]
    fn reopen_after_deleting_the_last_record_in_a_region() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Arc::new(RealVfs::new(SyncMode::Full));
        let open =
            || SectorStore::open(vfs.clone(), temp.path(), SectorOptions::default()).unwrap();
        let key = Key::chunk(32, 0);
        let store = open();
        store.write(&[(key, Some(b"old"))]).unwrap();
        store.sync().unwrap();
        store.write(&[(key, None)]).unwrap();
        store.sync().unwrap();
        drop(store);
        let store = open();
        assert_eq!(store.read(key).unwrap(), None);
        store.write(&[(key, Some(b"new"))]).unwrap();
        store.sync().unwrap();
        drop(store);
        assert_eq!(
            open().read(key).unwrap().as_deref(),
            Some(b"new".as_slice())
        );
    }
}
