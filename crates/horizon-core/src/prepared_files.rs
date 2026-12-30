//! `horizon-data.bin`: the prepared folder's small files in one file.
//!
//! A start reads about 22,000 files of the prepared folder (recipes, tags,
//! models, textures...). Each costs a path lookup and an open, a seek on a hard
//! disk and, on Windows, a Defender scan: about 1 ms a file after a signature
//! update, over a minute at the first start (#1961). This file holds the same
//! bytes, written from the folder itself on the owner's machine (never
//! published), and is read through one open handle.
//!
//! A reader asks it first and falls back to the folder for what it doesn't hold
//! (sounds, the top-level tables), and for everything when it is missing,
//! written for another root (a resource pack's or a content mod's mirror of
//! this one) that did not [`adopt`] it, from another preparation (its copy of `horizon-resources.json`
//! differs), or damaged. `HORIZON_NO_DATA_FILE=1` turns it off. A mirror's folders
//! that only link to this root's are read through it too, once [`share`] says so.
//!
//! Small reads go through a few cached blocks (`BLOCK`) rather than one read
//! each: the entries are in name order, the order a start reads them in, so a
//! block serves the files sharing it. On an HDD that is one sequential read
//! instead of a seek per file, and on any disk it is fewer calls.
//!
//! Layout, little-endian, every part 8-aligned:
//! - `HZDATA\0\0`, the version (u32), the file count (u32), the lengths (u64)
//!   of the root's path, of `horizon-resources.json` and of the name pool;
//! - the root's canonical path and the bytes of `horizon-resources.json`;
//! - the entries, in name order: name offset (u32) and length (u32) in the
//!   pool, data offset (u64, from the start of the file) and length (u64);
//! - the name pool: `/`-separated paths from the root;
//! - the files' bytes.
use std::{
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

/// The file, in the prepared folder's root.
pub const FILE_NAME: &str = "horizon-data.bin";
/// Beside a file written for another root: the canonical path of this one, which may use it
/// ([`adopt`]). Any other folder it is linked or copied into, a mirror's say, is not that path.
const ADOPTED: &str = "horizon-data.bin.root";
/// The file it checks its preparation against.
const SOURCE: &str = "horizon-resources.json";
/// The folders it holds, with their subfolders: the resources, and the
/// structure templates world generation loads one by one.
const FOLDERS: [&str; 3] = ["data", "assets", "worldgen/structure"];
const MAGIC: [u8; 8] = *b"HZDATA\0\0";
/// 2: `worldgen/structure` joined the folders (a version 1 file lacks it).
const VERSION: u32 = 2;
const HEADER: usize = 40;
const ENTRY: usize = 24;
/// The bytes of the data file read at a time: a read smaller than this takes
/// its blocks from a shared cache instead of the file.
const BLOCK: u64 = 256 << 10;
/// Blocks kept for the readers. A start loads several tables at once, each
/// reading its own run of the file's name order, so a few blocks per reader
/// stay warm while the whole cache stays small.
const BLOCKS: usize = 16;

/// Whether `name` (from the root) is a file this holds: under its folders,
/// and not a sound (hundreds of MB, read one at a time while playing).
fn holds_file(name: &str) -> bool {
    holds_folder(name) && !name.ends_with(".ogg")
}

/// Whether `dir` (from the root) is one of the folders this holds, or under one.
fn holds_folder(dir: &str) -> bool {
    FOLDERS
        .iter()
        .any(|f| dir == *f || dir.strip_prefix(f).is_some_and(|r| r.starts_with('/')))
}

struct Entry {
    name: (u32, u32),
    data: (u64, u64),
}

/// An open `horizon-data.bin`.
pub struct PreparedFiles {
    file: File,
    names: Box<str>,
    entries: Box<[Entry]>,
    /// The file's length: a block at its end reads what it holds.
    size: u64,
    blocks: Mutex<Blocks>,
}

/// Blocks of the data file read recently, each kept until its room is needed.
#[derive(Default)]
struct Blocks {
    /// Block number, its last use, and the bytes.
    held: Vec<(u64, u64, Arc<[u8]>)>,
    /// Counts uses, so the least recently used block goes first.
    clock: u64,
}
impl Blocks {
    fn get(&mut self, block: u64) -> Option<Arc<[u8]>> {
        let i = self.held.iter().position(|(at, _, _)| *at == block)?;
        self.clock += 1;
        self.held[i].1 = self.clock;
        Some(self.held[i].2.clone())
    }
    fn put(&mut self, block: u64, bytes: Arc<[u8]>) {
        self.clock += 1;
        // Two readers can finish the same cold block: keep one copy, refreshed.
        if let Some(i) = self.held.iter().position(|(at, _, _)| *at == block) {
            self.held[i] = (block, self.clock, bytes);
            return;
        }
        if self.held.len() == BLOCKS {
            let oldest = (0..BLOCKS)
                .min_by_key(|&i| self.held[i].1)
                .unwrap_or_default();
            self.held.swap_remove(oldest);
        }
        self.held.push((block, self.clock, bytes));
    }
}

impl PreparedFiles {
    fn name(&self, entry: &Entry) -> &str {
        &self.names[entry.name.0 as usize..][..entry.name.1 as usize]
    }
    /// The bytes of `name` (`/`-separated, from the root); `None` when this
    /// doesn't hold it (read it from the folder).
    pub fn read(&self, name: &str) -> Option<io::Result<Vec<u8>>> {
        self.read_head(name, u64::MAX)
    }
    /// At most the first `max` bytes of `name`, as [`PreparedFiles::read`].
    pub fn read_head(&self, name: &str, max: u64) -> Option<io::Result<Vec<u8>>> {
        let i = self
            .entries
            .binary_search_by(|e| self.name(e).cmp(name))
            .ok()?;
        let (offset, len) = self.entries[i].data;
        Some(self.read_range(offset, len.min(max)))
    }
    /// `len` bytes at `offset`: through the block cache for a small read,
    /// whose neighbours a later read is likely to want, and straight from the
    /// file for one as large as a block, which would only push the small
    /// files' blocks out.
    fn read_range(&self, offset: u64, len: u64) -> io::Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if len >= BLOCK {
            let mut bytes = vec![0; len as usize];
            return read_at(&self.file, &mut bytes, offset).map(|()| bytes);
        }
        let mut bytes = Vec::with_capacity(len as usize);
        let end = offset + len;
        let mut at = offset;
        while at < end {
            let block = self.block(at / BLOCK)?;
            let start = (at % BLOCK) as usize;
            let take = ((end - at) as usize).min(block.len().saturating_sub(start));
            if take == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            bytes.extend_from_slice(&block[start..start + take]);
            at += take as u64;
        }
        Ok(bytes)
    }
    /// Block `block` of the file, read once and kept a while.
    fn block(&self, block: u64) -> io::Result<Arc<[u8]>> {
        let mut held = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bytes) = held.get(block) {
            return Ok(bytes);
        }
        drop(held);
        let start = block * BLOCK;
        let len = BLOCK.min(self.size.saturating_sub(start));
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut bytes = vec![0; len as usize];
        read_at(&self.file, &mut bytes, start)?;
        let bytes: Arc<[u8]> = bytes.into();
        self.blocks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(block, bytes.clone());
        Ok(bytes)
    }
    /// The files under `dir` (`/`-separated, from the root) and its
    /// subfolders, in name order, by their names from the root; `None` when
    /// this doesn't hold that folder or has no file in it (list the folder).
    pub fn list(&self, dir: &str) -> Option<Vec<&str>> {
        if !holds_folder(dir) {
            return None;
        }
        let prefix = format!("{dir}/");
        let start = self
            .entries
            .partition_point(|e| self.name(e) < prefix.as_str());
        let names: Vec<&str> = self.entries[start..]
            .iter()
            .map(|e| self.name(e))
            .take_while(|n| n.starts_with(&prefix))
            .collect();
        (!names.is_empty()).then_some(names)
    }
    fn open(root: &Path) -> io::Result<Option<Self>> {
        Self::open_as(root, fs::canonicalize(root)?.as_os_str().as_encoded_bytes())
    }
    /// [`PreparedFiles::open`] for a `root` whose canonical path is, or will be, `canonical`.
    fn open_as(root: &Path, canonical: &[u8]) -> io::Result<Option<Self>> {
        let path = root.join(FILE_NAME);
        // A mirror's link to another root's file.
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Ok(None);
        }
        let mut file = File::open(&path)?;
        let size = file.metadata()?.len();
        let mut header = [0; HEADER];
        file.read_exact(&mut header)?;
        let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
        if header[..8] != MAGIC || u32_at(8) != VERSION {
            return Ok(None);
        }
        let (count, root_len, source_len, pool_len) =
            (u32_at(12) as u64, u64_at(16), u64_at(24), u64_at(32));
        let index_len = count * ENTRY as u64;
        // The header is attacker-controlled (a pack's or mod's mirror root):
        // every length is checked before it sizes a read or a split, and any
        // overflow or overrun refuses the file instead of panicking.
        let (Some(root_pad), Some(source_pad), Some(pool_pad)) = (
            root_len.checked_next_multiple_of(8),
            source_len.checked_next_multiple_of(8),
            pool_len.checked_next_multiple_of(8),
        ) else {
            return Ok(None);
        };
        let Some(index_end) = (HEADER as u64)
            .checked_add(root_pad)
            .and_then(|end| end.checked_add(source_pad))
            .and_then(|end| end.checked_add(index_len))
            .and_then(|end| end.checked_add(pool_pad))
        else {
            return Ok(None);
        };
        if index_end > size {
            return Ok(None);
        }
        let mut index = vec![0; (index_end - HEADER as u64) as usize];
        file.read_exact(&mut index)?;
        let (written_root, rest) = index.split_at(root_pad as usize);
        let (source, rest) = rest.split_at(source_pad as usize);
        let (raw_entries, pool) = rest.split_at(index_len as usize);
        if (written_root[..root_len as usize] != *canonical
            && fs::read(root.join(ADOPTED)).ok().as_deref() != Some(canonical))
            || source[..source_len as usize] != *fs::read(root.join(SOURCE))?
        {
            return Ok(None);
        }
        let Ok(names) = std::str::from_utf8(&pool[..pool_len as usize]) else {
            return Ok(None);
        };
        let entries: Box<[Entry]> = raw_entries
            .as_chunks::<ENTRY>()
            .0
            .iter()
            .map(|e| {
                let at = |i: usize, n: usize| {
                    let mut b = [0; 8];
                    b[..n].copy_from_slice(&e[i..i + n]);
                    u64::from_le_bytes(b)
                };
                Entry {
                    name: (at(0, 4) as u32, at(4, 4) as u32),
                    data: (at(8, 8), at(16, 8)),
                }
            })
            .collect();
        let files = Self {
            file,
            names: names.into(),
            entries,
            size,
            blocks: Mutex::new(Blocks::default()),
        };
        // Every name in the pool, in strict order; every file's bytes inside the file.
        let mut last: Option<&str> = None;
        for e in files.entries.iter() {
            let (at, len) = (e.name.0 as usize, e.name.1 as usize);
            let name = files.names.get(at..at + len);
            let in_file = e
                .data
                .0
                .checked_add(e.data.1)
                .is_some_and(|end| end <= size);
            if name.is_none_or(|n| last.is_some_and(|l| l >= n)) || !in_file {
                return Ok(None);
            }
            last = name;
        }
        Ok(Some(files))
    }
}

/// Roots whose folders link to another root's: the root, the folder, the root it links to.
static SHARED: RwLock<Vec<(PathBuf, &'static str, PathBuf)>> = RwLock::new(Vec::new());

/// Lets readers under `root`, a finished mirror of `base`, use `base`'s file for each of its
/// folders that is a link to `base`'s own. A folder that is real in `root` holds files of its
/// own, so it is read from the disk. Call it again when `root` was built anew.
pub fn share(root: &Path, base: &Path) {
    let linked = FOLDERS.into_iter().filter(|folder| {
        let ours = fs::canonicalize(root.join(folder));
        ours.is_ok_and(|ours| {
            fs::canonicalize(base.join(folder)).is_ok_and(|theirs| ours == theirs)
        })
    });
    let linked: Vec<_> = linked
        .map(|folder| (root.to_owned(), folder, base.to_owned()))
        .collect();
    let mut shared = SHARED.write().unwrap_or_else(PoisonError::into_inner);
    shared.retain(|(mirror, ..)| mirror != root);
    shared.extend(linked);
}

/// The root whose file holds `rel` of `root`: the one [`share`] named for its folder, or itself.
fn holder(root: &Path, rel: &str) -> PathBuf {
    let shared = SHARED.read().unwrap_or_else(PoisonError::into_inner);
    shared
        .iter()
        .find(|(mirror, folder, _)| Path::new(rel).starts_with(folder) && mirror == root)
        .map_or_else(|| root.to_owned(), |(.., base)| base.clone())
}

/// Whether `root` has a file its readers can use. Unlike [`open`], keeps nothing open.
pub fn usable(root: &Path) -> bool {
    matches!(PreparedFiles::open(root), Ok(Some(_)))
}

/// Gives `staged`, a copy of the root `from` that will be renamed to `root`, the file of `from` by
/// `place(from's file, staged's file)`: a hard link costs no space, as [`write`] replaces the file
/// and nothing changes it in place. Before the rename, so that nothing reads, writes or adds to
/// `root` meanwhile. Returns whether `root` will be able to use it; when it won't, `staged` is
/// left without one. The file answers for the folders, so one that doesn't match them is refused:
/// it has to hold exactly the files `staged` has, byte for byte, which `readers` threads compare.
pub fn adopt(
    staged: &Path,
    root: &Path,
    from: &Path,
    readers: usize,
    place: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    let (shared, file, adopted) = (
        from.join(FILE_NAME),
        staged.join(FILE_NAME),
        staged.join(ADOPTED),
    );
    // `from`'s own, copied along when it adopted its file too.
    let _ = fs::remove_file(&adopted);
    if !usable(from) {
        return Ok(false);
    }
    let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
        return Ok(false);
    };
    let canonical = fs::canonicalize(parent)?.join(name);
    let canonical = canonical.as_os_str().as_encoded_bytes();
    let placed = fs::write(&adopted, canonical)
        .and_then(|()| place(&shared, &file))
        .and_then(|()| holds_the_files_of(staged, canonical, readers));
    if !matches!(placed, Ok(true)) {
        let _ = fs::remove_file(&file);
        let _ = fs::remove_file(&adopted);
    }
    placed
}

/// Whether the file placed in `staged` holds exactly `staged`'s files. The placed file is read, not
/// the one it came from, which can be replaced meanwhile: damage in it would reach every version.
fn holds_the_files_of(staged: &Path, canonical: &[u8], readers: usize) -> io::Result<bool> {
    let Some(files) = PreparedFiles::open_as(staged, canonical)? else {
        return Ok(false);
    };
    let listed = listed(staged)?;
    let held = files.entries.iter().map(|e| (files.name(e), e.data.1));
    if !listed
        .iter()
        .map(|(name, _, len)| (name.as_str(), *len))
        .eq(held)
    {
        return Ok(false);
    }
    for batch in listed.chunks(READ_BATCH) {
        for ((name, ..), bytes) in batch.iter().zip(read_listed(batch, readers)?) {
            if !matches!(files.read(name), Some(Ok(held)) if held == bytes) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `root`'s file, opened once per process; `None` when it has no usable one.
pub fn open(root: &Path) -> Option<Arc<PreparedFiles>> {
    type Opened = Vec<(PathBuf, Option<Arc<PreparedFiles>>)>;
    static OPENED: Mutex<Opened> = Mutex::new(Vec::new());
    let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, files)) = opened.iter().find(|(r, _)| r == root) {
        return files.clone();
    }
    let files = if std::env::var_os("HORIZON_NO_DATA_FILE").is_some() {
        None
    } else {
        match PreparedFiles::open(root) {
            Ok(files) => files.map(Arc::new),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                eprintln!("Horizon: {} not used: {e}", root.join(FILE_NAME).display());
                None
            }
        }
    };
    opened.push((root.to_owned(), files.clone()));
    files
}

/// The file holding `path` (a file or folder under a prepared root) and
/// `path` from that root; `None` when no root above it has a usable file.
pub fn find(path: &Path) -> Option<(Arc<PreparedFiles>, String)> {
    path.ancestors().skip(1).find_map(|root| {
        // Only a root holding one of the folders: no lookup for other paths.
        let rel = path.strip_prefix(root).ok()?;
        let rel = rel.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
        holds_folder(&rel).then_some(())?;
        Some((open(&holder(root, &rel))?, rel))
    })
}

/// `path`'s bytes: from its prepared root's data file when that holds it,
/// where a file the data file doesn't have is missing (`NotFound`, without
/// asking the disk: a texture's `.mcmeta` or LabPBR maps, mostly absent);
/// else from the disk.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    match find(path) {
        Some((files, rel)) if holds_file(&rel) => files
            .read(&rel)
            .unwrap_or_else(|| Err(io::ErrorKind::NotFound.into())),
        _ => fs::read(path),
    }
}

/// The files under `dir` (a folder of a prepared root) and its subfolders, as
/// `/`-separated paths from `dir` in name order, from the root's data file
/// without listing the disk: empty when it holds none there. `None` when no
/// data file holds `dir` (walk the folder).
pub fn files_under(dir: &Path) -> Option<Vec<String>> {
    let (files, rel) = find(dir)?;
    let names = files.list(&rel).unwrap_or_default();
    Some(
        names
            .into_iter()
            .map(|name| name[rel.len() + 1..].to_owned())
            .collect(),
    )
}

/// At most the first `max` bytes of `path`, from where [`read`] takes them:
/// a header, without reading the whole file.
pub fn read_head(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    match find(path) {
        Some((files, rel)) if holds_file(&rel) => files
            .read_head(&rel, max)
            .unwrap_or_else(|| Err(io::ErrorKind::NotFound.into())),
        _ => {
            let mut bytes = Vec::new();
            io::Read::read_to_end(&mut io::Read::take(File::open(path)?, max), &mut bytes)?;
            Ok(bytes)
        }
    }
}

/// [`read`] as UTF-8 text.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write `root`'s file from its folders: through a temporary file renamed
/// into place, so a reader sees the old file or the new one. Nothing is
/// written for a root without `horizon-resources.json`.
pub fn write(root: &Path) -> io::Result<()> {
    write_with_readers(root, 1)
}

/// [`write`], reading the folders' files on `readers` threads: a virus scanner
/// delays each file's first open, and scans several at once when several are
/// asked for. The threads run at normal priority: not for a game being played.
pub fn write_with_readers(root: &Path, readers: usize) -> io::Result<()> {
    // A background writer must not publish a snapshot across a repair, even
    // when the new manifest is identical. A stopped repair leaves its marker.
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".horizon-prepare.lock"))?;
    lock.try_lock()?;
    if root.join("horizon-data.bin.preparing").try_exists()? {
        return Err(io::Error::other("unfinished preparation"));
    }
    let source = fs::read(root.join(SOURCE))?;
    let canonical = fs::canonicalize(root)?;
    let root_bytes = canonical.as_os_str().as_encoded_bytes();
    let files = listed(root)?;
    let pool_len: usize = files.iter().map(|(n, _, _)| n.len()).sum();
    let data_start = HEADER as u64
        + pad(root_bytes.len() as u64)
        + pad(source.len() as u64)
        + (files.len() * ENTRY) as u64
        + pad(pool_len as u64);
    let tmp = root.join(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    remove_abandoned(root);
    let result = (|| {
        let mut out = BufWriter::new(File::create(&tmp)?);
        out.write_all(&MAGIC)?;
        out.write_all(&VERSION.to_le_bytes())?;
        out.write_all(
            &u32::try_from(files.len())
                .map_err(io::Error::other)?
                .to_le_bytes(),
        )?;
        for len in [root_bytes.len(), source.len(), pool_len] {
            out.write_all(&(len as u64).to_le_bytes())?;
        }
        write_padded(&mut out, root_bytes)?;
        write_padded(&mut out, &source)?;
        let (mut name_at, mut data_at) = (0u32, data_start);
        for (name, _, len) in &files {
            out.write_all(&name_at.to_le_bytes())?;
            out.write_all(&(name.len() as u32).to_le_bytes())?;
            out.write_all(&data_at.to_le_bytes())?;
            out.write_all(&len.to_le_bytes())?;
            name_at += name.len() as u32;
            data_at += len;
        }
        write_padded(
            &mut out,
            files
                .iter()
                .flat_map(|(n, _, _)| n.bytes())
                .collect::<Vec<_>>()
                .as_slice(),
        )?;
        for batch in files.chunks(READ_BATCH) {
            for bytes in read_listed(batch, readers)? {
                out.write_all(&bytes)?;
            }
        }
        out.into_inner()
            .map_err(io::IntoInnerError::into_error)?
            .sync_all()?;
        fs::rename(&tmp, root.join(FILE_NAME))?;
        // It names this root itself now.
        let _ = fs::remove_file(root.join(ADOPTED));
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The files of `root`'s [`FOLDERS`], in name order.
fn listed(root: &Path) -> io::Result<Vec<(String, PathBuf, u64)>> {
    let mut files = Vec::new();
    for folder in FOLDERS {
        walk(&root.join(folder), folder, &mut files)?;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// How many files [`write_with_readers`] and [`adopt`] hold in memory at once.
const READ_BATCH: usize = 512;

/// `files`' bytes in their order, read on `readers` threads.
fn read_listed(files: &[(String, PathBuf, u64)], readers: usize) -> io::Result<Vec<Vec<u8>>> {
    if readers <= 1 {
        return files.iter().map(read_listed_file).collect();
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..readers)
            .map(|_| {
                scope.spawn(|| -> io::Result<Vec<(usize, Vec<u8>)>> {
                    let mut read = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(file) = files.get(at) else {
                            return Ok(read);
                        };
                        read.push((at, read_listed_file(file)?));
                    }
                })
            })
            .collect();
        let mut bytes = vec![Vec::new(); files.len()];
        for worker in workers {
            let read = worker
                .join()
                .map_err(|_| io::Error::other("a reader stopped"))??;
            for (at, file) in read {
                bytes[at] = file;
            }
        }
        Ok(bytes)
    })
}

fn read_listed_file((_, path, len): &(String, PathBuf, u64)) -> io::Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    // Changed since it was listed: the offsets would be wrong.
    if bytes.len() as u64 != *len {
        return Err(io::Error::other(format!("{} changed", path.display())));
    }
    Ok(bytes)
}

/// Removes the temporary files of writers that stopped midway (the game or the
/// launcher closed). One still being written on Windows can't be removed; on
/// Unix its writer's rename fails, and a later start writes the file.
fn remove_abandoned(root: &Path) {
    let prefix = format!("{FILE_NAME}.");
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".tmp"))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The files under `dir` (named `name` from the root) this holds, with their
/// paths and sizes.
fn walk(dir: &Path, name: &str, out: &mut Vec<(String, PathBuf, u64)>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            // A name a reader of the file couldn't ask for: list the folder instead.
            return Err(io::Error::other(format!("{} is not UTF-8", path.display())));
        };
        let child = format!("{name}/{file_name}");
        let meta = fs::metadata(&path)?;
        if meta.is_dir() {
            walk(&path, &child, out)?;
        } else if holds_file(&child) {
            out.push((child, path, meta.len()));
        }
    }
    Ok(())
}

fn pad(len: u64) -> u64 {
    len.next_multiple_of(8)
}

fn write_padded(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(bytes)?;
    out.write_all(&[0; 8][..(pad(bytes.len() as u64) as usize - bytes.len())])
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}
#[cfg(windows)]
fn read_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
#[cfg(not(any(unix, windows)))]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::io::Seek;
    static LOCK: Mutex<()> = Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut file = file;
    file.seek(io::SeekFrom::Start(offset))?;
    file.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crafted header whose lengths overflow or overrun the file is refused
    /// (`Ok(None)`), never a panic: the file can come from a pack's or mod's
    /// mirror root, so its header fields are attacker-controlled.
    #[test]
    fn a_crafted_header_is_refused_not_a_panic() {
        let root = root("crafted");
        let header = |count: u32, root_len: u64, source_len: u64, pool_len: u64| {
            let mut bytes = Vec::with_capacity(HEADER);
            bytes.extend_from_slice(&MAGIC);
            bytes.extend_from_slice(&VERSION.to_le_bytes());
            bytes.extend_from_slice(&count.to_le_bytes());
            bytes.extend_from_slice(&root_len.to_le_bytes());
            bytes.extend_from_slice(&source_len.to_le_bytes());
            bytes.extend_from_slice(&pool_len.to_le_bytes());
            bytes
        };
        for bytes in [
            // The padded lengths wrap back under the file size in release.
            header(0, 1 << 63, 1 << 63, 0),
            // `pad` itself overflows.
            header(0, u64::MAX, 0, 0),
            // The entry index alone overruns the file.
            header(u32::MAX, 0, 0, 0),
        ] {
            fs::write(root.join(FILE_NAME), &bytes).unwrap();
            assert!(PreparedFiles::open_as(&root, b"crafted").unwrap().is_none());
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// A second root with the same files shares the first one's file; a folder that only got
    /// the files copied, or one from another preparation, does not.
    #[test]
    fn a_root_adopts_the_file_of_one_with_the_same_files() {
        fn copy(from: &Path, to: &Path) {
            fs::create_dir_all(to).unwrap();
            for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
                let target = to.join(entry.file_name());
                if entry.path().is_dir() {
                    copy(&entry.path(), &target);
                } else {
                    fs::copy(entry.path(), target).unwrap();
                }
            }
        }
        let first = root("adopt-from");
        let second = first.with_file_name(format!("hz-prepared-adopt-to-{}", std::process::id()));
        let mirror = first.with_file_name(format!("hz-prepared-adopt-mi-{}", std::process::id()));
        for dir in [&second, &mirror] {
            let _ = fs::remove_dir_all(dir);
        }
        copy(&first, &second);
        let link = |from: &Path, to: &Path| fs::hard_link(from, to);
        let staged = first.with_file_name(format!("hz-prepared-adopt-st-{}", std::process::id()));
        let _ = fs::remove_dir_all(&staged);
        let adopt = |from: &Path| {
            let _ = fs::remove_dir_all(&staged);
            fs::rename(&second, &staged).unwrap();
            let adopted = adopt(&staged, &second, from, 2, link).unwrap();
            assert_eq!(staged.join(FILE_NAME).exists(), adopted);
            assert_eq!(staged.join(ADOPTED).exists(), adopted);
            assert!(!usable(&staged), "it is for the folder it gets renamed to");
            fs::rename(&staged, &second).unwrap();
            adopted
        };
        assert!(!adopt(&first), "nothing to share");
        write(&first).unwrap();

        // The folder got a file, or another version of one, that the data file doesn't have.
        let added = second.join("data/minecraft/recipe/added.json");
        fs::write(&added, "{}").unwrap();
        assert!(!adopt(&first), "a file it lacks");
        fs::remove_file(&added).unwrap();
        let logs = "data/minecraft/tags/item/logs.json";
        fs::write(second.join(logs), "[1]").unwrap();
        assert!(!adopt(&first), "a file of another size");
        fs::write(second.join(logs), "[1,2,3]").unwrap();
        // One byte of the data file's last entry is wrong; its index and the folders are fine.
        let mut damaged = fs::read(first.join(FILE_NAME)).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(first.join(FILE_NAME), &damaged).unwrap();
        assert!(usable(&first), "nothing else notices");
        assert!(!adopt(&first), "a file of another content");
        write(&first).unwrap();

        assert!(adopt(&first));
        assert!(usable(&second));

        // Read through the shared file: the folder's own copy is gone.
        let recipe = "data/minecraft/recipe/stick.json";
        fs::remove_file(second.join(recipe)).unwrap();
        assert_eq!(read(&second.join(recipe)).unwrap(), b"{\"stick\":1}");

        // Another folder with the same files, `ADOPTED` included, is not the root it names.
        copy(&second, &mirror);
        assert!(!usable(&mirror));
        // Writing puts a file of its own there and leaves the first root's alone.
        let shared = fs::read(first.join(FILE_NAME)).unwrap();
        write(&mirror).unwrap();
        assert!(usable(&mirror) && !mirror.join(ADOPTED).exists());
        assert_eq!(fs::read(first.join(FILE_NAME)).unwrap(), shared);

        // Another preparation refuses it and keeps neither file.
        fs::remove_file(mirror.join(FILE_NAME)).unwrap();
        fs::write(mirror.join(SOURCE), "{\"client_sha256\":\"b\"}").unwrap();
        assert!(!super::adopt(&mirror, &mirror, &first, 1, link).unwrap());
        assert!(!mirror.join(FILE_NAME).exists() && !mirror.join(ADOPTED).exists());

        // The first root can go while the second's file is open.
        let open = PreparedFiles::open(&second).unwrap().unwrap();
        fs::remove_dir_all(&first).unwrap();
        assert!(!first.exists());
        assert_eq!(open.read(recipe).unwrap().unwrap(), b"{\"stick\":1}");
        drop(open);
        for dir in [&second, &mirror] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The first root's file is replaced by a damaged one just as it is placed: the placed one is
    /// checked, so the version goes without it and reads its own files.
    #[test]
    fn a_file_swapped_while_it_is_placed_is_refused() {
        let (from, staged, to) = (root("swap-from"), root("swap-staged"), root("swap-to"));
        fs::remove_dir_all(&to).unwrap();
        write(&from).unwrap();
        let mut damaged = fs::read(from.join(FILE_NAME)).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        let adopted = adopt(&staged, &to, &from, 2, |shared, file| {
            let new = shared.with_extension("new");
            fs::write(&new, &damaged)?;
            fs::rename(&new, shared)?;
            fs::hard_link(shared, file)
        });
        assert!(usable(&from), "nothing else notices");
        assert!(!adopted.unwrap());
        assert!(!staged.join(FILE_NAME).exists() && !staged.join(ADOPTED).exists());
        fs::rename(&staged, &to).unwrap();
        for name in [
            "data/minecraft/recipe/stick.json",
            "data/minecraft/tags/item/logs.json",
        ] {
            assert_eq!(
                read(&to.join(name)).unwrap(),
                fs::read(to.join(name)).unwrap()
            );
        }
        for dir in [&from, &to] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A prepared root with a few files, as `horizon-prepare` leaves it.
    fn root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hz-prepared-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (name, bytes) in [
            (SOURCE, &b"{\"client_sha256\":\"a\"}"[..]),
            ("data/minecraft/recipe/stick.json", b"{\"stick\":1}"),
            ("data/minecraft/recipe/brewing/awkward.json", b"{}"),
            ("data/minecraft/tags/item/logs.json", b"[1,2,3]"),
            ("assets/minecraft/textures/block/stone.png", b"\x89PNG..."),
            ("assets/minecraft/sounds/ambient/cave1.ogg", b"OggS"),
            (
                "worldgen/structure/minecraft/fossil/spine_1.nbt",
                b"\x1f\x8b",
            ),
            ("worldgen/biomes.json", b"{}"),
            ("facts.json", b"{}"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        root
    }

    /// A writer that stopped midway leaves its temporary file: the next write
    /// removes it, and nothing else.
    #[test]
    fn a_write_removes_what_a_stopped_writer_left() {
        let root = root("abandoned");
        let left = root.join(format!("{FILE_NAME}.1.tmp"));
        let other = root.join("other.tmp");
        fs::write(&left, b"cut short").unwrap();
        fs::write(&other, b"not ours").unwrap();
        write(&root).unwrap();
        assert!(!left.exists());
        assert!(other.exists());
        assert!(PreparedFiles::open(&root).unwrap().is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Several readers write the same file as one, past a batch's worth of files.
    #[test]
    fn readers_write_the_file_one_reader_writes() {
        let root = root("readers");
        for at in 0..READ_BATCH + 3 {
            let name = root.join(format!("data/minecraft/recipe/r{at}.json"));
            fs::write(name, format!("{{\"at\":{at}}}")).unwrap();
        }
        write(&root).unwrap();
        let one = fs::read(root.join(FILE_NAME)).unwrap();
        write_with_readers(&root, 4).unwrap();
        assert!(one == fs::read(root.join(FILE_NAME)).unwrap());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A file that can't be read is an error however many readers there are.
    #[test]
    fn a_reader_error_stops_the_write() {
        let root = root("reader-error");
        let gone = root.join("gone");
        let listed = [("gone".to_owned(), gone, 1)];
        assert!(read_listed(&listed, 1).is_err());
        assert!(read_listed(&listed, 4).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Every file of its folders reads back as the folder has it; the sounds
    /// and the top-level tables are left to the folder.
    #[test]
    fn the_file_reads_and_lists_what_the_folders_hold() {
        let root = root("reads");
        write(&root).unwrap();
        let files = PreparedFiles::open(&root).unwrap().unwrap();
        for name in [
            "data/minecraft/recipe/stick.json",
            "data/minecraft/recipe/brewing/awkward.json",
            "data/minecraft/tags/item/logs.json",
            "assets/minecraft/textures/block/stone.png",
        ] {
            assert_eq!(
                files.read(name).unwrap().unwrap(),
                fs::read(root.join(name)).unwrap()
            );
        }
        assert!(
            files
                .read("assets/minecraft/sounds/ambient/cave1.ogg")
                .is_none()
        );
        assert!(files.read("facts.json").is_none());
        assert!(files.read("worldgen/biomes.json").is_none());
        assert_eq!(
            files
                .read("worldgen/structure/minecraft/fossil/spine_1.nbt")
                .unwrap()
                .unwrap(),
            b"\x1f\x8b"
        );
        assert!(files.read("data/minecraft/recipe/missing.json").is_none());
        assert_eq!(
            files.list("data/minecraft/recipe").unwrap(),
            [
                "data/minecraft/recipe/brewing/awkward.json",
                "data/minecraft/recipe/stick.json"
            ]
        );
        // `recipe` is not a prefix of `recipes`.
        assert!(files.list("data/minecraft/recipes").is_none());
        assert!(files.list("worldgen").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// Neighbouring reads share their blocks instead of reading the file
    /// once each, and a read as large as a block skips the cache.
    #[test]
    fn small_reads_share_blocks_and_a_large_one_skips_them() {
        let root = root("blocks");
        let quarter = vec![7u8; (BLOCK / 4) as usize];
        for at in 0..8 {
            let path = root.join(format!("data/minecraft/recipe/run{at}.json"));
            fs::write(path, quarter.as_slice()).unwrap();
        }
        let large = vec![9u8; BLOCK as usize + 1];
        fs::write(
            root.join("data/minecraft/recipe/zz_large.json"),
            large.as_slice(),
        )
        .unwrap();
        write(&root).unwrap();
        let files = PreparedFiles::open(&root).unwrap().unwrap();
        let held = || files.blocks.lock().unwrap().held.len();
        for at in 0..8 {
            let name = format!("data/minecraft/recipe/run{at}.json");
            assert_eq!(files.read(&name).unwrap().unwrap(), quarter);
        }
        // Eight reads of a quarter block are two blocks' worth of bytes
        // (three when the run straddles a boundary): not one per file.
        assert!(held() <= 3, "{} blocks for eight adjacent reads", held());
        let before = held();
        files
            .read("data/minecraft/recipe/run0.json")
            .unwrap()
            .unwrap();
        assert_eq!(held(), before, "a block read again is not read again");
        assert_eq!(
            files
                .read("data/minecraft/recipe/zz_large.json")
                .unwrap()
                .unwrap(),
            large
        );
        assert_eq!(held(), before, "a read as large as a block takes no block");
        let _ = fs::remove_dir_all(&root);
    }

    /// Two readers that finish the same cold block keep one copy of it.
    #[test]
    fn a_block_finished_twice_is_kept_once() {
        let mut blocks = Blocks::default();
        blocks.put(7, Arc::from(&b"first"[..]));
        blocks.put(7, Arc::from(&b"second"[..]));
        assert_eq!(blocks.held.len(), 1);
        assert_eq!(&*blocks.get(7).unwrap(), b"second");
    }

    /// A file from another preparation, damaged, or a link from another
    /// root's mirror is not used: the folder is read instead.
    #[test]
    fn a_file_that_does_not_match_its_root_is_not_used() {
        let root = root("stale");
        write(&root).unwrap();
        fs::write(root.join(SOURCE), b"{\"client_sha256\":\"b\"}").unwrap();
        assert!(
            PreparedFiles::open(&root).unwrap().is_none(),
            "another preparation"
        );

        write(&root).unwrap();
        let bin = root.join(FILE_NAME);
        let bytes = fs::read(&bin).unwrap();
        fs::write(&bin, &bytes[..bytes.len() - 3]).unwrap();
        assert!(PreparedFiles::open(&root).unwrap().is_none(), "cut short");

        write(&root).unwrap();
        // A mirror of the root (a resource pack's, a content mod's) holding a
        // copy of its file and its horizon-resources.json.
        let mirror =
            std::env::temp_dir().join(format!("hz-prepared-mirror-{}", std::process::id()));
        let _ = fs::remove_dir_all(&mirror);
        fs::create_dir_all(&mirror).unwrap();
        fs::copy(&bin, mirror.join(FILE_NAME)).unwrap();
        fs::copy(root.join(SOURCE), mirror.join(SOURCE)).unwrap();
        assert!(
            PreparedFiles::open(&mirror).unwrap().is_none(),
            "another root's copy"
        );
        #[cfg(unix)]
        {
            fs::remove_file(mirror.join(FILE_NAME)).unwrap();
            std::os::unix::fs::symlink(&bin, mirror.join(FILE_NAME)).unwrap();
            assert!(
                PreparedFiles::open(&mirror).unwrap().is_none(),
                "another root's link"
            );
        }
        let _ = fs::remove_dir_all(&mirror);
        let _ = fs::remove_dir_all(&root);
    }

    /// A folder a mirror holds itself is read from the disk. The client's content root tests
    /// have one that links to the base's.
    #[test]
    fn a_mirror_shares_no_file_for_a_folder_of_its_own() {
        let base = root("share-base");
        write(&base).unwrap();
        let mirror = root("share-mirror");
        let stick = mirror.join("data/minecraft/recipe/stick.json");
        fs::write(&stick, b"the mod's").unwrap();
        share(&mirror, &base);
        assert_eq!(read(&stick).unwrap(), b"the mod's");
        let _ = fs::remove_dir_all(&mirror);
        let _ = fs::remove_dir_all(&base);
    }

    /// A folder's files come from the file, without the disk: one added since
    /// isn't listed (as `read` doesn't find it), and a folder it holds nothing
    /// in is empty. Outside its folders, the disk is walked.
    #[test]
    fn files_under_lists_a_folder_from_the_file() {
        let root = root("under");
        write(&root).unwrap();
        fs::write(root.join("assets/minecraft/textures/block/added.png"), b"x").unwrap();
        assert_eq!(
            files_under(&root.join("assets/minecraft/textures")).unwrap(),
            ["block/stone.png"]
        );
        assert_eq!(
            files_under(&root.join("worldgen/structure")).unwrap(),
            ["minecraft/fossil/spine_1.nbt"]
        );
        assert!(
            files_under(&root.join("assets/minecraft/textures/entity"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(files_under(&root.join("worldgen")), None);
        let _ = fs::remove_dir_all(&root);
    }

    /// `find` gives the file and the path from its root for a folder under a
    /// root that has one, and nothing elsewhere.
    #[test]
    fn find_walks_up_to_the_root_with_a_file() {
        let root = root("find");
        write(&root).unwrap();
        let (_, rel) = find(&root.join("data/minecraft/recipe")).unwrap();
        assert_eq!(rel, "data/minecraft/recipe");
        let (_, rel) = find(&root.join("worldgen/structure/minecraft")).unwrap();
        assert_eq!(rel, "worldgen/structure/minecraft");
        // The top-level tables beside the structures stay on the disk.
        assert!(find(&root.join("worldgen")).is_none());
        assert!(find(&root.join("worldgen/biomes.json")).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// Under a root with a file, a file it holds reads from it and a file it
    /// doesn't is missing even when the disk has one now; a file outside its
    /// folders, or a sound, reads from the disk.
    #[test]
    fn read_takes_the_file_for_what_it_holds() {
        let root = root("read");
        write(&root).unwrap();
        let stick = root.join("data/minecraft/recipe/stick.json");
        fs::write(&stick, b"changed on disk").unwrap();
        assert_eq!(read(&stick).unwrap(), b"{\"stick\":1}");
        let added = root.join("assets/minecraft/textures/block/stone_n.png");
        fs::write(&added, b"added after").unwrap();
        assert_eq!(read(&added).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(read(&root.join("facts.json")).unwrap(), b"{}");
        let sound = root.join("assets/minecraft/sounds/ambient/cave1.ogg");
        assert_eq!(read(&sound).unwrap(), b"OggS");
        assert_eq!(read_to_string(&stick).unwrap(), "{\"stick\":1}");
        // A header: from the file for what it holds, from the disk for the rest.
        assert_eq!(read_head(&stick, 4).unwrap(), b"{\"st");
        assert_eq!(read_head(&stick, 100).unwrap(), b"{\"stick\":1}");
        assert_eq!(read_head(&sound, 2).unwrap(), b"Og");
        assert_eq!(
            read_head(&added, 2).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let _ = fs::remove_dir_all(&root);
    }
}
