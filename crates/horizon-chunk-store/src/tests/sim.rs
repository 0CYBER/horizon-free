//! An in-memory filesystem that can crash.
//!
//! A real crash test needs to lose what the operating system had not written yet; killing
//! a process does not, since the page cache survives it. `SimVfs` keeps, for every file,
//! the contents as of its last `sync` and the writes made since. [`SimVfs::crash`] builds
//! the filesystem a power loss could leave behind:
//!
//! - each 512-byte sector independently keeps one of its versions since the last sync,
//!   including the synced version; the file length may be any length since the last sync;
//! - creations, renames and removals not followed by `sync_dir` survive only as a prefix
//!   of the order they were made in.
//!
//! This is stricter than most filesystems behave, and that is the point: a store that
//! passes here does not depend on what a particular filesystem happens to do.
//!
//! Faults other than power loss are off by default. [`SimVfs::set_faults`] makes chosen
//! operations fail with a full disk or an I/O error (at the Nth operation, at random, or
//! once a space budget is used up), see [`FaultPlan`]. A failed sync is modelled on
//! Linux's behaviour after a writeback error: each changed sector or length either
//! reached the disk or is lost for good. A file sync reports the error once; the next
//! sync does not bring lost writes back. A directory sync refuses to certify lost file
//! names while they are still visible. Lost writes stay visible to reads unless the
//! plan evicts them.
use crate::vfs::{VFile, Vfs, parent_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const SECTOR: usize = 512;

enum Pending {
    Write { offset: u64, data: Vec<u8> },
    SetLen(u64),
}

#[derive(Default)]
struct FileState {
    unlinked: bool,
    /// What reads see.
    current: Vec<u8>,
    /// The contents as of the last `sync`.
    durable: Vec<u8>,
    /// The changes since then, in order.
    pending: Vec<Pending>,
}

impl FileState {
    fn crash(&self, how: Crash, rng: &mut Rng) -> Vec<u8> {
        match how {
            Crash::LoseAll => return self.durable.clone(),
            Crash::KeepAll => {
                let mut image = self.durable.clone();
                for change in &self.pending {
                    match change {
                        Pending::Write { offset, data } => apply(&mut image, *offset, data),
                        Pending::SetLen(len) => image.resize(*len as usize, 0),
                    }
                }
                return image;
            }
            Crash::Random => {}
        }
        self.resolve_pending(|versions| rng.below(versions) == 0)
    }

    fn resolve_pending(&self, mut lands: impl FnMut(u64) -> bool) -> Vec<u8> {
        let mut image = self.durable.clone();
        if self.pending.is_empty() {
            return image;
        }
        let mut len = image.len();
        let mut crash_len = len;
        let mut lengths_seen = 1;
        for change in &self.pending {
            let next = match change {
                Pending::Write { offset, data } => len.max(*offset as usize + data.len()),
                Pending::SetLen(len) => *len as usize,
            };
            if next != len {
                lengths_seen += 1;
                if lands(lengths_seen) {
                    crash_len = next;
                }
                len = next;
            }
        }
        image.resize(crash_len, 0);
        let mut latest = self.durable.clone();
        let mut seen = vec![1; image.len().div_ceil(SECTOR)];
        for change in &self.pending {
            let range = match change {
                Pending::Write { offset, data } => {
                    apply(&mut latest, *offset, data);
                    *offset as usize..*offset as usize + data.len()
                }
                Pending::SetLen(len) => {
                    let old = latest.len();
                    let len = *len as usize;
                    latest.resize(len, 0);
                    len.min(old)..len.max(old)
                }
            };
            if range.is_empty() {
                continue;
            }
            let limit = range.end.div_ceil(SECTOR).min(seen.len());
            for (sector, versions) in seen
                .iter_mut()
                .enumerate()
                .take(limit)
                .skip(range.start / SECTOR)
            {
                *versions += 1;
                if !lands(*versions) {
                    continue;
                }
                let start = sector * SECTOR;
                let end = (start + SECTOR).min(image.len());
                let written_end = latest.len().clamp(start, end);
                if written_end > start {
                    image[start..written_end].copy_from_slice(&latest[start..written_end]);
                }
                image[written_end..end].fill(0);
            }
        }
        image
    }
}

/// How many more operations that change the filesystem may run. When it reaches zero
/// the machine has stopped: that operation and every later one fail without effect,
/// so a crash can fall in the middle of a store's write or sync.
#[derive(Default)]
struct Power(Mutex<Option<u64>>);
impl Power {
    fn spend(&self) -> io::Result<()> {
        if let Some(left) = &mut *self.0.lock().unwrap() {
            *left = left
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("power lost"))?;
        }
        Ok(())
    }
}

struct SimFile {
    state: Mutex<FileState>,
    power: Arc<Power>,
    faults: Arc<Faults>,
    mutations: Arc<Mutex<()>>,
}

impl SimFile {
    fn unlink(&self) {
        let mut state = self.state.lock().unwrap();
        self.faults.grew(state.current.len() as u64, 0);
        state.unlinked = true;
    }
}

fn apply(image: &mut Vec<u8>, offset: u64, data: &[u8]) {
    let end = offset as usize + data.len();
    if image.len() < end {
        image.resize(end, 0);
    }
    image[offset as usize..end].copy_from_slice(data);
}

impl VFile for SimFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.faults.check(Op::Read, 0)?;
        let state = self.state.lock().unwrap();
        let start = (offset as usize).min(state.current.len());
        let n = buf.len().min(state.current.len() - start);
        buf[..n].copy_from_slice(&state.current[start..start + n]);
        Ok(n)
    }
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let _mutation = self.mutations.lock().unwrap();
        self.power.spend()?;
        let mut state = self.state.lock().unwrap();
        let len = state.current.len() as u64;
        let end = offset + buf.len() as u64;
        let growth = if state.unlinked {
            0
        } else {
            end.saturating_sub(len)
        };
        if let Err(fault) = self.faults.check(Op::Write, growth) {
            // A write that fails may still have put a prefix of whole sectors in place
            // (up to the space that was left, for a full disk).
            let keep = self
                .faults
                .partial(buf.len(), offset, len, !state.unlinked, fault.kind());
            if keep > 0 {
                let part = &buf[..keep];
                apply(&mut state.current, offset, part);
                state.pending.push(Pending::Write {
                    offset,
                    data: part.to_vec(),
                });
                if !state.unlinked {
                    self.faults.grew(len, state.current.len() as u64);
                }
            }
            return Err(fault);
        }
        apply(&mut state.current, offset, buf);
        state.pending.push(Pending::Write {
            offset,
            data: buf.to_vec(),
        });
        if !state.unlinked {
            self.faults.grew(len, state.current.len() as u64);
        }
        Ok(())
    }
    fn len(&self) -> io::Result<u64> {
        self.faults.check(Op::Len, 0)?;
        Ok(self.state.lock().unwrap().current.len() as u64)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        let _mutation = self.mutations.lock().unwrap();
        self.power.spend()?;
        let mut state = self.state.lock().unwrap();
        let old = state.current.len() as u64;
        let growth = if state.unlinked {
            0
        } else {
            len.saturating_sub(old)
        };
        self.faults.check(Op::SetLen, growth)?;
        state.current.resize(len as usize, 0);
        state.pending.push(Pending::SetLen(len));
        if !state.unlinked {
            self.faults.grew(old, len);
        }
        Ok(())
    }
    fn sync(&self) -> io::Result<()> {
        let _mutation = self.mutations.lock().unwrap();
        self.power.spend()?;
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        if let Err(fault) = self.faults.check(Op::Sync, 0) {
            if self.faults.keeps_pending() {
                return Err(fault);
            }
            // Resolved changes are no longer pending, so the next sync has nothing to retry.
            state.durable = state.resolve_pending(|_| self.faults.lands());
            state.pending.clear();
            if self.faults.evicts() {
                let old = state.current.len() as u64;
                state.current = state.durable.clone();
                if !state.unlinked {
                    self.faults.grew(old, state.current.len() as u64);
                }
            }
            return Err(fault);
        }
        for change in state.pending.drain(..) {
            match change {
                Pending::Write { offset, data } => apply(&mut state.durable, offset, &data),
                Pending::SetLen(len) => state.durable.resize(len as usize, 0),
            }
        }
        Ok(())
    }
}

/// An operation a fault can be injected into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Write,
    SetLen,
    Sync,
    SyncDir,
    Rename,
    Create,
    Remove,
    Read,
    Len,
}
impl Op {
    pub const ALL: [Op; 9] = [
        Op::Write,
        Op::SetLen,
        Op::Sync,
        Op::SyncDir,
        Op::Rename,
        Op::Create,
        Op::Remove,
        Op::Read,
        Op::Len,
    ];
    pub const fn bit(self) -> u16 {
        1 << self as u16
    }
    /// Every operation that changes the filesystem.
    pub const CHANGES: u16 = !Op::Read.bit() & 0xFF;
}

/// The error an injected fault returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// `ENOSPC`: `io::ErrorKind::StorageFull`.
    Full,
    /// `EIO`: a plain I/O error.
    Io,
}

/// Which operations fail, and when. The default injects nothing.
#[derive(Clone, Copy, Debug)]
pub struct FaultPlan {
    /// The operations that may fail: a mask of [`Op::bit`].
    pub ops: u16,
    /// Fail from the `nth` operation in `ops` on (1 is the next one); 0 for none.
    pub nth: u64,
    /// How many operations fail from the `nth` on (`u64::MAX`: until the plan changes).
    pub repeat: u64,
    /// The chance that any operation in `ops` fails, in parts per million.
    pub ppm: u32,
    pub kind: FaultKind,
    /// The disk holds this many bytes of file contents: a write or `set_len` that would
    /// grow the files past it fails with `StorageFull`, whatever `ops` says. Shrinking or
    /// removing files gives space back; [`SimVfs::set_space`] raises it.
    /// Space is freed at unlink, not at last close, so full-disk tests do not
    /// cover ENOSPC caused by open replaced files.
    pub space: Option<u64>,
    /// After a failed sync, the chance in percent that each unsynced sector write,
    /// explicit length change or directory change reached disk; the others are lost.
    pub sync_lands: u8,
    /// After a failed sync, reads see the disk again: the lost changes vanish from the
    /// page cache too.
    pub evict: bool,
    /// A failed write leaves a prefix of whole sectors.
    pub partial_writes: bool,
    /// A failed sync or directory sync changes nothing: the changes stay pending and a
    /// retry writes them. What a store may assume if it ignores the Linux behaviour
    /// above; for telling which failures come from that.
    pub sync_keeps_pending: bool,
    /// Seeds the fault generator; independent of the workload's and the crash's.
    pub seed: u64,
}
impl FaultPlan {
    pub const NONE: Self = Self {
        ops: 0,
        nth: 0,
        repeat: 0,
        ppm: 0,
        kind: FaultKind::Io,
        space: None,
        sync_lands: 50,
        evict: false,
        partial_writes: true,
        sync_keeps_pending: false,
        seed: 0,
    };
}
impl Default for FaultPlan {
    fn default() -> Self {
        Self::NONE
    }
}

struct FaultState {
    plan: FaultPlan,
    rng: Rng,
    /// Operations in `plan.ops` seen since the plan was set.
    seen: u64,
    /// Faults of `nth`/`repeat` fired.
    fired: u64,
    /// Faults injected since the filesystem was made.
    injected: u64,
    /// Bytes of file contents, as the program sees them.
    used: u64,
    paused: bool,
}

/// Fault injection shared by a filesystem and its files.
struct Faults(Mutex<FaultState>);
impl Faults {
    fn new(used: u64) -> Self {
        Self(Mutex::new(FaultState {
            plan: FaultPlan::NONE,
            rng: Rng::new(0),
            seen: 0,
            fired: 0,
            injected: 0,
            used,
            paused: false,
        }))
    }
    /// Whether `op`, growing the files by `growth` bytes, fails now.
    fn check(&self, op: Op, growth: u64) -> io::Result<()> {
        let mut f = self.0.lock().unwrap();
        let f = &mut *f;
        if f.paused {
            return Ok(());
        }
        if growth > 0
            && let Some(space) = f.plan.space
            && f.used + growth > space
        {
            f.injected += 1;
            return Err(fault_error(FaultKind::Full));
        }
        if f.plan.ops & op.bit() == 0 {
            return Ok(());
        }
        f.seen += 1;
        let by_count = f.plan.nth > 0 && f.seen >= f.plan.nth && f.fired < f.plan.repeat;
        let by_chance = f.plan.ppm > 0 && f.rng.below(1_000_000) < f.plan.ppm as u64;
        if by_count {
            f.fired += 1;
        }
        if by_count || by_chance {
            f.injected += 1;
            return Err(fault_error(f.plan.kind));
        }
        Ok(())
    }
    /// Bytes of a failed write of `len` bytes at `offset`, in a file of `file_len`, that
    /// reach the file anyway.
    fn partial(
        &self,
        len: usize,
        offset: u64,
        file_len: u64,
        linked: bool,
        kind: io::ErrorKind,
    ) -> usize {
        let mut f = self.0.lock().unwrap();
        if !f.plan.partial_writes || len <= SECTOR {
            return 0;
        }
        let first = SECTOR - (offset as usize % SECTOR);
        let mut most = len;
        if linked
            && kind == io::ErrorKind::StorageFull
            && let Some(space) = f.plan.space
        {
            // Overwritten bytes need no space; growth only up to what is left.
            let inside = file_len.saturating_sub(offset) as usize;
            let gap = offset.saturating_sub(file_len);
            let growth = space.saturating_sub(f.used).saturating_sub(gap);
            most = most.min(inside.saturating_add(growth as usize));
        }
        if most < first {
            return 0;
        }
        let sectors = (most - first) / SECTOR;
        first + SECTOR * f.rng.below(sectors as u64 + 1) as usize
    }
    fn grew(&self, old: u64, new: u64) {
        let mut f = self.0.lock().unwrap();
        f.used = (f.used + new).saturating_sub(old);
    }
    fn lands(&self) -> bool {
        let mut f = self.0.lock().unwrap();
        let percent = f.plan.sync_lands as u64;
        f.rng.below(100) < percent
    }
    fn evicts(&self) -> bool {
        self.0.lock().unwrap().plan.evict
    }
    fn keeps_pending(&self) -> bool {
        self.0.lock().unwrap().plan.sync_keeps_pending
    }
}

fn fault_error(kind: FaultKind) -> io::Error {
    match kind {
        FaultKind::Full => io::Error::new(
            io::ErrorKind::StorageFull,
            "injected: no space left on device",
        ),
        FaultKind::Io => io::Error::other("injected: input/output error"),
    }
}

enum NameOp {
    Mkdir(PathBuf),
    Create(PathBuf, Arc<SimFile>),
    Rename(PathBuf, PathBuf, Arc<SimFile>),
    Remove(PathBuf),
}

#[derive(Default)]
struct Names {
    /// The names as the running program sees them.
    current: BTreeMap<PathBuf, Arc<SimFile>>,
    /// The names as of the last `sync_dir`.
    durable: BTreeMap<PathBuf, Arc<SimFile>>,
    dirs: BTreeSet<PathBuf>,
    durable_dirs: BTreeSet<PathBuf>,
    pending: Vec<NameOp>,
    unresolved: BTreeSet<PathBuf>,
}

fn apply_name(
    names: &mut BTreeMap<PathBuf, Arc<SimFile>>,
    dirs: &mut BTreeSet<PathBuf>,
    op: &NameOp,
) {
    match op {
        NameOp::Mkdir(path) => {
            dirs.insert(path.clone());
        }
        NameOp::Create(path, file) => {
            names.insert(path.clone(), file.clone());
        }
        NameOp::Rename(from, to, file) => {
            names.remove(from);
            names.insert(to.clone(), file.clone());
        }
        NameOp::Remove(path) => {
            names.remove(path);
        }
    }
}

fn has_dir(dirs: &BTreeSet<PathBuf>, path: &Path) -> bool {
    path == Path::new(".") || path.parent().is_none() || dirs.contains(path)
}

pub struct SimVfs {
    names: Mutex<Names>,
    power: Arc<Power>,
    faults: Arc<Faults>,
    mutations: Arc<Mutex<()>>,
}
impl Default for SimVfs {
    fn default() -> Self {
        Self {
            names: Mutex::default(),
            power: Arc::default(),
            faults: Arc::new(Faults::new(0)),
            mutations: Arc::default(),
        }
    }
}

/// A small deterministic generator (xorshift64*), so a failing seed replays exactly.
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// A value below `bound` (which must not be 0).
    pub fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }
    pub fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// How a crash treats the writes that were not synced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crash {
    /// Every unsynced write is lost: the drive held all of them in its cache.
    LoseAll,
    /// Every write survives: a killed process on a machine that stays up.
    KeepAll,
    /// Independently choose a version of every sector and whether the length changed.
    Random,
}

impl SimVfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop the machine after `operations` more operations that change the filesystem
    /// (writes, truncations, syncs, creations, renames, removals): they fail from then
    /// on, until [`Self::crash`] gives the filesystem that is left.
    pub fn lose_power_after(&self, operations: u64) {
        *self.power.0.lock().unwrap() = Some(operations);
    }
    pub(crate) fn restore_power(&self) {
        debug_assert!(!self.power_lost());
        *self.power.0.lock().unwrap() = None;
    }
    /// Whether the machine has stopped.
    pub fn power_lost(&self) -> bool {
        *self.power.0.lock().unwrap() == Some(0)
    }

    /// The filesystem a crash now could leave behind. `self` is not changed, so several
    /// outcomes of the same moment can be explored.
    pub fn crash(&self, how: Crash, rng: &mut Rng) -> SimVfs {
        let _mutation = self.mutations.lock().unwrap();
        let names = self.names.lock().unwrap();
        let mut survivors = names.durable.clone();
        let mut dirs = names.durable_dirs.clone();
        let kept_names = match how {
            Crash::LoseAll => 0,
            Crash::KeepAll => names.pending.len(),
            Crash::Random => rng.below(names.pending.len() as u64 + 1) as usize,
        };
        for op in &names.pending[..kept_names] {
            apply_name(&mut survivors, &mut dirs, op);
        }
        let mut reachable = BTreeSet::new();
        for path in dirs {
            if has_dir(&reachable, parent_dir(&path)) {
                reachable.insert(path);
            }
        }
        let mut after = Names {
            durable_dirs: reachable.clone(),
            dirs: reachable,
            ..Names::default()
        };
        let power = Arc::<Power>::default();
        let mutations = Arc::<Mutex<()>>::default();
        // The machine that comes back has a healthy disk; a caller may set new faults.
        let faults = Arc::new(Faults::new(0));
        for (path, file) in survivors {
            if !has_dir(&after.dirs, parent_dir(&path)) {
                continue;
            }
            let image = file.state.lock().unwrap().crash(how, rng);
            faults.grew(0, image.len() as u64);
            let file = Arc::new(SimFile {
                state: Mutex::new(FileState {
                    durable: image.clone(),
                    current: image,
                    ..FileState::default()
                }),
                power: power.clone(),
                faults: faults.clone(),
                mutations: mutations.clone(),
            });
            after.current.insert(path.clone(), file.clone());
            after.durable.insert(path, file);
        }
        SimVfs {
            names: Mutex::new(after),
            power,
            faults,
            mutations,
        }
    }

    /// Inject faults from now on as `plan` says (`FaultPlan::NONE` stops them). The
    /// fault generator restarts from `plan.seed`.
    pub fn set_faults(&self, plan: FaultPlan) {
        let mut f = self.faults.0.lock().unwrap();
        f.plan = plan;
        f.rng = Rng::new(plan.seed);
        f.seen = 0;
        f.fired = 0;
    }
    /// The plan in force.
    pub fn faults(&self) -> FaultPlan {
        self.faults.0.lock().unwrap().plan
    }
    /// Change only the space budget: space can come back (`None`: unlimited).
    pub fn set_space(&self, space: Option<u64>) {
        self.faults.0.lock().unwrap().plan.space = space;
    }
    /// While paused no fault fires and none is counted, so a test can look at a store
    /// without disturbing the plan.
    pub fn pause_faults(&self, paused: bool) {
        self.faults.0.lock().unwrap().paused = paused;
    }
    /// Faults injected since this filesystem was made.
    pub fn faults_injected(&self) -> u64 {
        self.faults.0.lock().unwrap().injected
    }
    /// Bytes of file contents, as the running program sees them: what the space budget
    /// is measured against.
    pub fn used_bytes(&self) -> u64 {
        self.faults.0.lock().unwrap().used
    }

    /// The bytes of every file, as the running program sees them.
    pub fn total_bytes(&self) -> u64 {
        let names = self.names.lock().unwrap();
        names
            .current
            .values()
            .map(|f| f.state.lock().unwrap().current.len() as u64)
            .sum()
    }

    /// Flip one bit of a file, to test that damage is detected: `position` is taken
    /// modulo the file's length. Returns false for a missing or empty file.
    pub fn corrupt_bit(&self, path: &Path, position: u64) -> bool {
        let names = self.names.lock().unwrap();
        let Some(file) = names.current.get(path) else {
            return false;
        };
        let mut state = file.state.lock().unwrap();
        if state.current.is_empty() {
            return false;
        }
        let at = (position / 8 % state.current.len() as u64) as usize;
        state.current[at] ^= 1 << (position % 8);
        if let Some(byte) = state.durable.get_mut(at) {
            *byte ^= 1 << (position % 8);
        }
        true
    }

    /// The paths of every file.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.names.lock().unwrap().current.keys().cloned().collect()
    }

    pub(crate) fn has_unresolved_names(&self, root: &Path) -> bool {
        self.names
            .lock()
            .unwrap()
            .unresolved
            .iter()
            .any(|name| name.starts_with(root))
    }
}

impl Vfs for SimVfs {
    fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>> {
        let mut names = self.names.lock().unwrap();
        if let Some(file) = names.current.get(path) {
            return Ok(file.clone());
        }
        if names.dirs.contains(path) {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        if !create || !has_dir(&names.dirs, parent_dir(path)) {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.power.spend()?;
        self.faults.check(Op::Create, 0)?;
        let file = Arc::new(SimFile {
            state: Mutex::default(),
            power: self.power.clone(),
            faults: self.faults.clone(),
            mutations: self.mutations.clone(),
        });
        names.current.insert(path.to_path_buf(), file.clone());
        names.unresolved.remove(path);
        names
            .pending
            .push(NameOp::Create(path.to_path_buf(), file.clone()));
        Ok(file)
    }
    fn exists(&self, path: &Path) -> bool {
        let names = self.names.lock().unwrap();
        names.current.contains_key(path) || has_dir(&names.dirs, path)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        self.power.spend()?;
        let mut names = self.names.lock().unwrap();
        if !(names.current.contains_key(path)
            || names.unresolved.contains(path) && names.durable.contains_key(path))
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.faults.check(Op::Remove, 0)?;
        if let Some(file) = names.current.remove(path) {
            file.unlink();
        }
        names.unresolved.remove(path);
        names.pending.push(NameOp::Remove(path.to_path_buf()));
        Ok(())
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if parent_dir(from) != parent_dir(to) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.power.spend()?;
        let mut names = self.names.lock().unwrap();
        if !names.current.contains_key(from) {
            return Err(io::ErrorKind::NotFound.into());
        }
        if names.dirs.contains(to) {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        if from == to {
            return Ok(());
        }
        self.faults.check(Op::Rename, 0)?;
        let file = names.current.remove(from).unwrap();
        if let Some(replaced) = names.current.insert(to.to_path_buf(), file.clone()) {
            replaced.unlink();
        }
        names.unresolved.remove(from);
        names.unresolved.remove(to);
        names
            .pending
            .push(NameOp::Rename(from.to_path_buf(), to.to_path_buf(), file));
        Ok(())
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let names = self.names.lock().unwrap();
        Ok(names
            .current
            .keys()
            .filter(|path| parent_dir(path) == dir)
            .cloned()
            .collect())
    }
    fn create_dir_all(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let mut names = self.names.lock().unwrap();
        let mut missing: Vec<_> = dir
            .ancestors()
            .take_while(|path| !has_dir(&names.dirs, path))
            .collect();
        let mut created = Vec::new();
        while let Some(path) = missing.pop() {
            if names.current.contains_key(path) {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            self.power.spend()?;
            self.faults.check(Op::Create, 0)?;
            names.dirs.insert(path.to_owned());
            names.pending.push(NameOp::Mkdir(path.to_owned()));
            created.push(path.to_owned());
        }
        Ok(created)
    }
    fn sync_dir_entry(&self, name: &Path, _created: bool) -> io::Result<()> {
        {
            let mut names = self.names.lock().unwrap();
            if !has_dir(&names.dirs, name) {
                return Err(io::ErrorKind::NotFound.into());
            }
            if !has_dir(&names.durable_dirs, name)
                && !names
                    .pending
                    .iter()
                    .any(|op| matches!(op, NameOp::Mkdir(path) if path == name))
            {
                self.power.spend()?;
                self.faults.check(Op::Create, 0)?;
                names.pending.push(NameOp::Mkdir(name.to_owned()));
                names.unresolved.remove(name);
            }
        }
        self.sync_names(parent_dir(name), Some(name))
    }
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        self.sync_names(dir, None)
    }
}

impl SimVfs {
    fn sync_names(&self, dir: &Path, entry: Option<&Path>) -> io::Result<()> {
        self.power.spend()?;
        let mut names = self.names.lock().unwrap();
        let names = &mut *names;
        if !has_dir(&names.dirs, dir) {
            return Err(io::ErrorKind::NotFound.into());
        }
        if let Some(path) = names
            .unresolved
            .iter()
            .find(|path| entry.map_or_else(|| parent_dir(path) == dir, |entry| *path == entry))
        {
            return Err(io::Error::other(format!(
                "cannot establish durability of {} after a failed directory sync",
                path.display()
            )));
        }
        // A failed directory sync: a prefix of the directory's changes reached the disk,
        // the rest are lost for good (they stay visible until a crash).
        let fault = self.faults.check(Op::SyncDir, 0).err();
        if let Some(fault) = fault.as_ref().filter(|_| self.faults.keeps_pending()) {
            return Err(io::Error::new(fault.kind(), fault.to_string()));
        }
        let mut landing = true;
        // The operations in `dir` become durable; the others stay pending, in order.
        let mut rest = Vec::new();
        let mut lost = BTreeSet::new();
        for op in names.pending.drain(..) {
            let path = match &op {
                NameOp::Mkdir(path)
                | NameOp::Create(path, _)
                | NameOp::Remove(path)
                | NameOp::Rename(path, _, _) => path,
            };
            if parent_dir(path) == dir {
                landing = landing && (fault.is_none() || self.faults.lands());
                if landing {
                    apply_name(&mut names.durable, &mut names.durable_dirs, &op);
                } else {
                    match op {
                        NameOp::Mkdir(path) | NameOp::Create(path, _) | NameOp::Remove(path) => {
                            lost.insert(path);
                        }
                        NameOp::Rename(from, to, _) => {
                            lost.extend([from, to]);
                        }
                    }
                }
            } else {
                rest.push(op);
            }
        }
        names.pending = rest;
        names.unresolved.extend(lost.into_iter().filter(|path| {
            if names.dirs.contains(path) && !names.durable_dirs.contains(path) {
                return true;
            }
            match (names.current.get(path), names.durable.get(path)) {
                (Some(current), Some(durable)) => !Arc::ptr_eq(current, durable),
                (None, None) => false,
                _ => true,
            }
        }));
        match fault {
            Some(fault) => Err(fault),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_world() -> SimVfs {
        let vfs = SimVfs::new();
        vfs.create_dir_all_durable(Path::new("/w")).unwrap();
        vfs
    }

    #[test]
    fn padding_longer_than_a_classified_write_is_refused() {
        use crate::vfs::WriteClass;

        let vfs = with_world();
        let file = vfs.open(Path::new("/w/file"), true).unwrap();
        assert_eq!(
            file.write_classified(b"ab", 0, WriteClass::SectorPayload, 3)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(file.len().unwrap(), 0);
    }

    #[test]
    fn review_empty_write_past_eof_has_no_effect() {
        let vfs = with_world();
        let path = Path::new("/w/file");
        let file = vfs.open(path, true).unwrap();
        vfs.sync_dir(Path::new("/w")).unwrap();
        file.write_at(&[], 1024).unwrap();
        assert_eq!(file.len().unwrap(), 0);
        assert_eq!(vfs.used_bytes(), 0);
        assert_eq!(
            vfs.crash(Crash::KeepAll, &mut Rng::new(1))
                .open(path, false)
                .unwrap()
                .len()
                .unwrap(),
            0
        );
        vfs.set_space(Some(0));
        file.write_at(&[], 2048).unwrap();
    }

    #[test]
    fn review_only_one_concurrent_growth_fits_the_disk() {
        use std::{sync::Barrier, thread};

        let vfs = with_world();
        let left = vfs.open(Path::new("/w/left"), true).unwrap();
        let right = vfs.open(Path::new("/w/right"), true).unwrap();
        vfs.set_space(Some(1));
        let start = Barrier::new(2);
        let finish = Barrier::new(2);
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                (0..256)
                    .map(|_| {
                        start.wait();
                        let result = left.write_at(b"x", 0);
                        finish.wait();
                        result
                    })
                    .collect::<Vec<_>>()
            });
            let mut results = Vec::new();
            for _ in 0..256 {
                left.set_len(0).unwrap();
                right.set_len(0).unwrap();
                start.wait();
                results.push(right.set_len(1));
                finish.wait();
            }
            for (write, resize) in worker.join().unwrap().into_iter().zip(results) {
                let error = match (write, resize) {
                    (Ok(()), Err(error)) | (Err(error), Ok(())) => error,
                    other => panic!("expected one successful growth: {other:?}"),
                };
                assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            }
        });
    }

    #[test]
    fn review_maximum_power_budget_does_not_cut_power() {
        let vfs = with_world();
        vfs.lose_power_after(u64::MAX);
        assert!(!vfs.power_lost());
        let file = vfs.open(Path::new("/w/file"), true).unwrap();
        file.write_at(b"x", 0).unwrap();
        assert!(!vfs.power_lost());
    }

    #[test]
    fn review_crash_does_not_mix_file_states_from_different_times() {
        use std::{sync::Barrier, thread};

        let vfs = with_world();
        let first = Path::new("/w/a");
        let last = Path::new("/w/z");
        let early = vfs.open(first, true).unwrap();
        let late = vfs.open(last, true).unwrap();
        let middle = vfs.open(Path::new("/w/middle"), true).unwrap();
        middle.set_len(2 * 1024 * 1024).unwrap();
        middle.sync().unwrap();
        vfs.sync_dir(Path::new("/w")).unwrap();
        let start = Barrier::new(2);
        let finish = Barrier::new(2);
        let consistent = thread::scope(|scope| {
            scope.spawn(|| {
                for len in 1..=64 {
                    start.wait();
                    early.set_len(len).unwrap();
                    late.set_len(len).unwrap();
                    finish.wait();
                }
            });
            let mut consistent = true;
            let mut rng = Rng::new(0);
            for _ in 0..64 {
                start.wait();
                let image = vfs.crash(Crash::KeepAll, &mut rng);
                let early = image.open(first, false).unwrap().len().unwrap();
                let late = image.open(last, false).unwrap().len().unwrap();
                consistent &= late <= early;
                finish.wait();
            }
            consistent
        });
        assert!(
            consistent,
            "crash recovered a later write without the earlier one"
        );
    }

    #[test]
    fn review_detached_handles_do_not_change_linked_file_capacity() {
        for replace in [false, true] {
            let vfs = with_world();
            vfs.set_space(Some(8));
            let old = Path::new("/w/old");
            let survivor = Path::new("/w/survivor");
            let detached = vfs.open(old, true).unwrap();
            detached.set_len(6).unwrap();
            let linked = vfs.open(survivor, true).unwrap();
            linked.set_len(2).unwrap();
            if replace {
                vfs.rename(survivor, old).unwrap();
            } else {
                vfs.remove(old).unwrap();
            }
            detached.set_len(0).unwrap();
            assert_eq!(
                linked.set_len(9).unwrap_err().kind(),
                io::ErrorKind::StorageFull
            );
            linked.set_len(8).unwrap();
            detached.write_at(b"data", 0).unwrap();
            assert_eq!(detached.len().unwrap(), 4);
            assert_eq!(vfs.used_bytes(), 8);
        }
    }

    #[test]
    fn review_sync_dir_entry_does_not_create_a_missing_directory() {
        let vfs = with_world();
        let path = Path::new("/w/missing");
        assert_eq!(
            vfs.sync_dir_entry(path, false).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!vfs.crash(Crash::KeepAll, &mut Rng::new(1)).exists(path));
    }

    #[test]
    fn review_sync_existing_names_does_not_duplicate_a_lost_rename() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let from = dir.join("a");
        let to = dir.join("b");
        vfs.open(&from, true).unwrap();
        vfs.sync_dir(dir).unwrap();
        vfs.rename(&from, &to).unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(dir).is_err());
        assert!(vfs.sync_existing_file_names(dir).is_err());
        assert_eq!(
            vfs.crash(Crash::KeepAll, &mut Rng::new(1))
                .list(dir)
                .unwrap(),
            [from]
        );
    }

    #[test]
    fn lost_rename_source_is_not_forgotten_by_a_second_rename() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let source = dir.join("source");
        let intermediate = dir.join("intermediate");
        let dest = dir.join("dest");
        vfs.open(&source, true).unwrap();
        vfs.sync_dir(dir).unwrap();
        vfs.rename(&source, &intermediate).unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(dir).is_err());
        vfs.rename(&intermediate, &dest).unwrap();
        assert!(vfs.sync_dir(dir).is_err());
        let after = vfs.crash(Crash::LoseAll, &mut Rng::new(1));
        assert_eq!(after.list(dir).unwrap(), [source]);
    }

    #[test]
    fn lost_removal_prevents_successful_directory_sync() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let path = dir.join("record");
        vfs.open(&path, true).unwrap();
        vfs.sync_dir(dir).unwrap();
        vfs.remove(&path).unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(dir).is_err());
        assert!(vfs.sync_dir(dir).is_err());
        assert!(vfs.crash(Crash::LoseAll, &mut Rng::new(1)).exists(&path));
        vfs.remove(&path).unwrap();
        vfs.sync_dir(dir).unwrap();
        assert!(!vfs.crash(Crash::LoseAll, &mut Rng::new(1)).exists(&path));
    }

    #[test]
    fn unsynced_writes_are_lost_and_synced_ones_kept() {
        let vfs = with_world();
        let path = Path::new("/w/a");
        let file = vfs.open(path, true).unwrap();
        file.write_at(b"durable", 0).unwrap();
        file.sync().unwrap();
        vfs.sync_dir(Path::new("/w")).unwrap();
        file.write_at(b"VOLATILE", 0).unwrap();

        let after = vfs.crash(Crash::LoseAll, &mut Rng::new(1));
        let mut buf = [0; 8];
        let n = after
            .open(path, false)
            .unwrap()
            .read_at(&mut buf, 0)
            .unwrap();
        assert_eq!(&buf[..n], b"durable");

        let after = vfs.crash(Crash::KeepAll, &mut Rng::new(1));
        let n = after
            .open(path, false)
            .unwrap()
            .read_at(&mut buf, 0)
            .unwrap();
        assert_eq!(&buf[..n], b"VOLATILE");
    }

    #[test]
    fn a_file_whose_directory_was_not_synced_can_vanish() {
        let vfs = with_world();
        let file = vfs.open(Path::new("/w/a"), true).unwrap();
        file.write_at(b"x", 0).unwrap();
        file.sync().unwrap();
        let after = vfs.crash(Crash::LoseAll, &mut Rng::new(1));
        assert!(!after.exists(Path::new("/w/a")));
    }

    #[test]
    fn a_crash_can_keep_an_intermediate_file_length() {
        let vfs = with_world();
        let path = Path::new("/w/a");
        let file = vfs.open(path, true).unwrap();
        vfs.sync_dir(Path::new("/w")).unwrap();
        file.sync().unwrap();
        file.set_len(4096).unwrap();
        file.write_at(&[1; 4096], 4096).unwrap();

        let lengths: BTreeSet<_> = (0..128)
            .map(|seed| {
                let after = vfs.crash(Crash::Random, &mut Rng::new(seed));
                after.open(path, false).unwrap().len().unwrap()
            })
            .collect();
        assert_eq!(lengths, BTreeSet::from([0, 4096, 8192]));
    }

    #[test]
    fn a_crash_can_tear_a_write_and_keep_a_later_write() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let path = dir.join("a");
        let file = vfs.open(&path, true).unwrap();
        vfs.sync_dir(dir).unwrap();
        file.write_at(&[1; 3 * SECTOR], 0).unwrap();
        file.sync().unwrap();
        file.write_at(&[2; 2 * SECTOR], 0).unwrap();
        file.write_at(&[3; SECTOR], (2 * SECTOR) as u64).unwrap();

        let mut torn = false;
        let mut suffix = false;
        let mut reordered = false;
        for seed in 0..128 {
            let after = vfs.crash(Crash::Random, &mut Rng::new(seed));
            let mut buf = [0; 3 * SECTOR];
            assert_eq!(
                after
                    .open(&path, false)
                    .unwrap()
                    .read_at(&mut buf, 0)
                    .unwrap(),
                buf.len()
            );
            let sectors: Vec<_> = buf
                .as_chunks::<SECTOR>()
                .0
                .iter()
                .map(|sector| {
                    assert!(sector.iter().all(|&byte| byte == sector[0]));
                    sector[0]
                })
                .collect();
            assert!(matches!(sectors.as_slice(), [1 | 2, 1 | 2, 1 | 3]));
            torn |= sectors.starts_with(&[2, 1]);
            suffix |= sectors.starts_with(&[1, 2]);
            reordered |= sectors == [1, 1, 3];
        }
        assert!(torn, "no crash tore the first write at a sector boundary");
        assert!(suffix, "no crash kept only the suffix of the first write");
        assert!(reordered, "no crash kept the later write without the first");
    }

    #[test]
    fn a_short_write_can_tear_across_an_absolute_sector_boundary() {
        let vfs = with_world();
        let path = Path::new("/w/a");
        let file = vfs.open(path, true).unwrap();
        file.write_at(&[1; 2 * SECTOR], 0).unwrap();
        file.sync().unwrap();
        vfs.sync_dir(Path::new("/w")).unwrap();
        let offset = (SECTOR - 1) as u64;
        file.write_at(&[2, 2], offset).unwrap();
        file.write_at(&[3], offset).unwrap();
        let mut outcomes = BTreeSet::new();
        for seed in 0..128 {
            let after = vfs.crash(Crash::Random, &mut Rng::new(seed));
            let mut buf = [0; 2];
            assert_eq!(
                after
                    .open(path, false)
                    .unwrap()
                    .read_at(&mut buf, offset)
                    .unwrap(),
                2
            );
            outcomes.insert(buf);
        }
        assert_eq!(
            outcomes,
            BTreeSet::from([[1, 1], [1, 2], [2, 1], [2, 2], [3, 1], [3, 2]])
        );
    }

    #[test]
    fn a_nested_store_root_needs_every_parent_synced() {
        let vfs = with_world();
        let outer = Path::new("/w/outer");
        let root = outer.join("store");
        let path = root.join("record");
        assert_eq!(
            vfs.create_dir_all(&root).unwrap(),
            [outer.to_owned(), root.clone()]
        );
        let file = vfs.open(&path, true).unwrap();
        file.write_at(b"saved", 0).unwrap();
        file.sync().unwrap();
        vfs.sync_dir(&root).unwrap();
        vfs.sync_dir(outer).unwrap();
        let mut rng = Rng::new(0);
        let after = vfs.crash(Crash::LoseAll, &mut rng);
        assert!(!after.exists(&root));
        assert!(!after.exists(&path));
        assert!(!after.exists(outer));

        vfs.sync_dir(Path::new("/w")).unwrap();
        let after = vfs.crash(Crash::LoseAll, &mut rng);
        assert_eq!(after.list(&root).unwrap(), [path]);
    }

    #[test]
    fn a_cross_directory_rename_is_rejected() {
        let vfs = with_world();
        vfs.create_dir_all_durable(Path::new("/w/other")).unwrap();
        let from = Path::new("/w/source");
        let to = Path::new("/w/other/target");
        vfs.open(from, true).unwrap();
        assert_eq!(
            vfs.rename(from, to).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(vfs.exists(from));
        assert!(!vfs.exists(to));
    }

    #[test]
    fn a_crash_keeps_only_a_prefix_of_directory_changes() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let first = dir.join("a");
        let second = dir.join("b");
        let old = dir.join("old");
        vfs.open(&old, true).unwrap();
        vfs.sync_dir(dir).unwrap();
        vfs.open(&first, true).unwrap();
        vfs.rename(&first, &second).unwrap();
        vfs.remove(&old).unwrap();

        let mut seen = [false; 4];
        for seed in 0..128 {
            let after = vfs.crash(Crash::Random, &mut Rng::new(seed));
            let names = (
                after.exists(&first),
                after.exists(&second),
                after.exists(&old),
            );
            let prefix = match names {
                (false, false, true) => 0,
                (true, false, true) => 1,
                (false, true, true) => 2,
                (false, true, false) => 3,
                _ => panic!("not a directory prefix: {names:?}"),
            };
            seen[prefix] = true;
        }
        assert_eq!(seen, [true; 4]);
        vfs.sync_dir(dir).unwrap();
        let after = vfs.crash(Crash::LoseAll, &mut Rng::new(0));
        assert_eq!(after.list(dir).unwrap(), [second]);
    }

    #[test]
    fn no_faults_by_default() {
        let vfs = with_world();
        let file = vfs.open(Path::new("/w/a"), true).unwrap();
        for i in 0..100u64 {
            file.write_at(&[1; 600], i * 600).unwrap();
            file.sync().unwrap();
        }
        assert_eq!(vfs.faults_injected(), 0);
        assert_eq!(vfs.used_bytes(), 60_000);
    }

    #[test]
    fn the_nth_operation_fails_then_the_fault_clears() {
        let vfs = with_world();
        let file = vfs.open(Path::new("/w/a"), true).unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::Write.bit(),
            nth: 3,
            repeat: 2,
            partial_writes: false,
            ..FaultPlan::NONE
        });
        let results: Vec<_> = (0..6)
            .map(|i| file.write_at(b"x", i).map_err(|error| error.kind()))
            .collect();
        let fault = Err(io::ErrorKind::Other);
        assert_eq!(results, [Ok(()), Ok(()), fault, fault, Ok(()), Ok(())]);
        assert_eq!(vfs.faults_injected(), 2);
        // Syncs were not in the plan.
        file.sync().unwrap();
        let mut buf = [0u8; 6];
        file.read_at(&mut buf, 0).unwrap();
        assert_eq!(&buf, b"xx\0\0xx");
    }

    #[test]
    fn a_full_disk_fails_growth_until_space_comes_back() {
        let vfs = with_world();
        vfs.set_faults(FaultPlan {
            space: Some(10_000),
            partial_writes: false,
            ..FaultPlan::NONE
        });
        let file = vfs.open(Path::new("/w/a"), true).unwrap();
        file.write_at(&[1; 8000], 0).unwrap();
        let e = file.write_at(&[2; 4000], 8000).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull);
        // Overwriting needs no space; shrinking frees some.
        file.write_at(&[3; 4000], 4000).unwrap();
        file.set_len(5000).unwrap();
        file.write_at(&[4; 4000], 5000).unwrap();
        assert_eq!(vfs.used_bytes(), 9000);
        assert!(file.set_len(20_000).is_err());
        vfs.set_space(None);
        file.set_len(20_000).unwrap();
    }

    #[test]
    fn a_full_disk_leaves_a_prefix_of_a_failed_write() {
        let vfs = with_world();
        let file = vfs.open(Path::new("/w/a"), true).unwrap();
        for seed in 0..20 {
            file.set_len(0).unwrap();
            vfs.set_faults(FaultPlan {
                space: Some(5000),
                seed,
                ..FaultPlan::NONE
            });
            assert_eq!(
                file.write_at(&[7; 8192], 0).unwrap_err().kind(),
                io::ErrorKind::StorageFull
            );
            let len = file.len().unwrap();
            assert!(
                (512..=5000).contains(&len) && len.is_multiple_of(512),
                "{len}"
            );
            let mut bytes = vec![0; len as usize];
            assert_eq!(file.read_at(&mut bytes, 0).unwrap(), bytes.len());
            assert!(bytes.iter().all(|&byte| byte == 7));
        }
    }

    #[test]
    fn a_failed_sync_loses_writes_for_good_but_reads_still_see_them() {
        for evict in [false, true] {
            let vfs = with_world();
            let dir = Path::new("/w");
            let path = dir.join("a");
            let file = vfs.open(&path, true).unwrap();
            vfs.sync_dir(dir).unwrap();
            file.write_at(b"old", 0).unwrap();
            file.sync().unwrap();
            file.write_at(b"new", 0).unwrap();
            vfs.set_faults(FaultPlan {
                ops: Op::Sync.bit(),
                nth: 1,
                repeat: 1,
                sync_lands: 0,
                evict,
                ..FaultPlan::NONE
            });
            assert!(file.sync().is_err());
            let mut buf = [0u8; 3];
            file.read_at(&mut buf, 0).unwrap();
            assert_eq!(&buf, if evict { b"old" } else { b"new" });
            // Reported once: the retry succeeds, and has nothing left to write.
            file.sync().unwrap();
            let after = vfs.crash(Crash::KeepAll, &mut Rng::new(1));
            after
                .open(&path, false)
                .unwrap()
                .read_at(&mut buf, 0)
                .unwrap();
            assert_eq!(&buf, b"old");
        }
    }

    #[test]
    fn a_failed_sync_tears_at_absolute_sector_boundaries() {
        let mut torn = false;
        for seed in 0..32 {
            let vfs = with_world();
            let path = Path::new("/w/a");
            let file = vfs.open(path, true).unwrap();
            vfs.sync_dir(Path::new("/w")).unwrap();
            file.set_len((2 * SECTOR) as u64).unwrap();
            file.sync().unwrap();
            let offset = (SECTOR - 1) as u64;
            file.write_at(&[1, 2], offset).unwrap();
            vfs.set_faults(FaultPlan {
                ops: Op::Sync.bit(),
                nth: 1,
                repeat: 1,
                evict: true,
                seed,
                ..FaultPlan::NONE
            });
            assert!(file.sync().is_err());
            let mut resolved = [0; 2];
            assert_eq!(file.read_at(&mut resolved, offset).unwrap(), 2);
            torn |= matches!(resolved, [1, 0] | [0, 2]);

            file.sync().unwrap();
            let after = vfs.crash(Crash::LoseAll, &mut Rng::new(seed));
            let mut recovered = [0; 2];
            let reopened = after.open(path, false).unwrap();
            assert_eq!(reopened.read_at(&mut recovered, offset).unwrap(), 2);
            assert_eq!(recovered, resolved);
        }
        assert!(
            torn,
            "no failed sync split the write at the sector boundary"
        );
    }

    #[test]
    fn review_lost_creation_blocks_retry_until_removed() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let file = vfs.open(&dir.join("a"), true).unwrap();
        file.write_at(b"x", 0).unwrap();
        file.sync().unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(dir).is_err());
        assert!(vfs.sync_dir(dir).is_err());
        assert!(vfs.sync_existing_file_names(dir).is_err());
        assert!(vfs.exists(&dir.join("a")));
        let after = vfs.crash(Crash::KeepAll, &mut Rng::new(1));
        assert!(!after.exists(&dir.join("a")));
        vfs.remove(&dir.join("a")).unwrap();
        vfs.sync_dir(dir).unwrap();
    }

    #[test]
    fn a_rename_is_all_or_nothing() {
        let vfs = with_world();
        let dir = Path::new("/w");
        for (name, content) in [("a", b"old"), ("a.tmp", b"new")] {
            let file = vfs.open(&dir.join(name), true).unwrap();
            file.write_at(content, 0).unwrap();
            file.sync().unwrap();
        }
        vfs.sync_dir(dir).unwrap();
        vfs.rename(&dir.join("a.tmp"), &dir.join("a")).unwrap();
        for seed in 0..50 {
            let after = vfs.crash(Crash::Random, &mut Rng::new(seed));
            let mut buf = [0; 3];
            after
                .open(&dir.join("a"), false)
                .unwrap()
                .read_at(&mut buf, 0)
                .unwrap();
            assert!(&buf == b"old" || &buf == b"new");
        }
    }

    #[test]
    fn replacement_lands_even_if_the_source_name_was_lost() {
        let vfs = with_world();
        let dir = Path::new("/w");
        let staging = dir.join("staging");
        let dest = dir.join("dest");
        let old = vfs.open(&dest, true).unwrap();
        old.write_at(b"old", 0).unwrap();
        old.sync().unwrap();
        vfs.sync_dir(dir).unwrap();
        let new = vfs.open(&staging, true).unwrap();
        new.write_at(b"new", 0).unwrap();
        new.sync().unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(dir).is_err());
        vfs.rename(&staging, &dest).unwrap();
        vfs.sync_dir(dir).unwrap();
        let reboot = vfs.crash(Crash::LoseAll, &mut Rng::new(0));
        let mut bytes = [0; 3];
        reboot
            .open(&dest, false)
            .unwrap()
            .read_at(&mut bytes, 0)
            .unwrap();
        assert_eq!(&bytes, b"new");
        assert!(!reboot.exists(&staging));
    }

    #[test]
    fn failed_sync_cannot_recover_an_impossible_sector_image() {
        let mut saw_intermediate = false;
        for seed in 0..32 {
            let vfs = with_world();
            let path = Path::new("/w/sector");
            let file = vfs.open(path, true).unwrap();
            vfs.sync_dir(Path::new("/w")).unwrap();
            file.write_at(&[0, 0], 0).unwrap();
            file.sync().unwrap();
            file.write_at(&[1], 0).unwrap();
            file.write_at(&[2], 1).unwrap();
            vfs.set_faults(FaultPlan {
                ops: Op::Sync.bit(),
                nth: 1,
                repeat: 1,
                evict: true,
                seed,
                ..FaultPlan::NONE
            });
            assert!(file.sync().is_err());
            let mut bytes = [0; 2];
            file.read_at(&mut bytes, 0).unwrap();
            assert!(
                matches!(bytes, [0, 0] | [1, 0] | [1, 2]),
                "seed {seed}: {bytes:?}"
            );
            saw_intermediate |= bytes == [1, 0];
            vfs.set_faults(FaultPlan::NONE);
            file.sync().unwrap();
            let mut retried = [0; 2];
            let reboot = vfs.crash(Crash::LoseAll, &mut Rng::new(0));
            reboot
                .open(path, false)
                .unwrap()
                .read_at(&mut retried, 0)
                .unwrap();
            assert_eq!(retried, bytes, "seed {seed}");
        }
        assert!(saw_intermediate, "no intermediate version reached disk");
    }

    #[test]
    fn lost_mkdir_cannot_be_synced_without_reissuing_it() {
        let vfs = with_world();
        let parent = Path::new("/w");
        let child = Path::new("/w/sub");
        vfs.create_dir_all(child).unwrap();
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            sync_lands: 0,
            ..FaultPlan::NONE
        });
        assert!(vfs.sync_dir(parent).is_err());
        vfs.set_faults(FaultPlan::NONE);
        assert!(vfs.sync_dir(parent).is_err());
        let reboot = vfs.crash(Crash::LoseAll, &mut Rng::new(0));
        assert!(!reboot.exists(child));
        vfs.sync_dir_entry(child, false).unwrap();
        let reboot = vfs.crash(Crash::LoseAll, &mut Rng::new(0));
        assert!(reboot.exists(child));
    }

    #[test]
    fn partial_write_charges_the_gap_before_its_prefix() {
        let vfs = with_world();
        let file = vfs.open(Path::new("/w/sparse"), true).unwrap();
        vfs.set_faults(FaultPlan {
            space: Some(700),
            partial_writes: true,
            ..FaultPlan::NONE
        });
        assert_eq!(
            file.write_at(&[1; 1024], 512).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert!(vfs.used_bytes() <= 700, "used {} bytes", vfs.used_bytes());
        assert_eq!(file.len().unwrap(), 0);
    }
}
