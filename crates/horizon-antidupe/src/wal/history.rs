use super::{
    Batch, Limits, RecordKind, WAL_FILE, atomic_write, invalid, scan, scan_prefix, sync_dir,
};
use horizon_core::provenance::Report;
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, RwLock, mpsc},
    thread::{self, JoinHandle},
    time::SystemTime,
};

pub(super) fn archive(dir: &Path, generation: u64) -> io::Result<()> {
    let history = dir.join("history");
    fs::create_dir_all(&history)?;
    sync_dir(dir)?;
    match fs::hard_link(
        dir.join(WAL_FILE),
        history.join(format!("{generation}.wal")),
    ) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    sync_dir(&history)
}

#[derive(Clone)]
struct Segment {
    generation: u64,
    bytes: u64,
    age: std::time::Duration,
}

#[derive(Clone)]
pub(super) struct Catalogue {
    path: Arc<Path>,
    segments: Arc<Mutex<Vec<Segment>>>,
    pending: Arc<(Mutex<usize>, Condvar)>,
    readers: Arc<RwLock<()>>,
}

impl Catalogue {
    fn path(&self, generation: u64, ext: &str) -> PathBuf {
        self.path.join(format!("{generation}.{ext}"))
    }

    fn list(&self) -> io::Result<Vec<Segment>> {
        let entries = match fs::read_dir(&self.path) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let mut segments = Vec::new();
        for entry in entries {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(generation) = filename
                .to_str()
                .and_then(|name| name.strip_suffix(".wal"))
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            let meta = entry.metadata()?;
            let bytes = meta.len()
                + fs::metadata(self.path(generation, "idx")).map_or(0, |meta| meta.len());
            let age = SystemTime::now()
                .duration_since(meta.modified()?)
                .unwrap_or_default();
            segments.push(Segment {
                generation,
                bytes,
                age,
            });
        }
        segments.sort_unstable_by_key(|segment| segment.generation);
        Ok(segments)
    }

    fn refresh(&self, limits: Limits) -> io::Result<()> {
        let _exclusive = self.readers.write().unwrap();
        self.refresh_locked(limits)
    }

    fn refresh_locked(&self, limits: Limits) -> io::Result<()> {
        let mut segments = self.list()?;
        let mut total: u64 = segments.iter().map(|segment| segment.bytes).sum();
        segments.retain(|segment| {
            if total <= limits.history && segment.age <= limits.age {
                return true;
            }
            match fs::remove_file(self.path(segment.generation, "wal")) {
                Ok(()) => {
                    if let Err(err) = fs::remove_file(self.path(segment.generation, "idx"))
                        && err.kind() != io::ErrorKind::NotFound
                    {
                        log::error!(
                            "prune anti-dupe history index {}: {err}",
                            segment.generation
                        );
                    }
                    total -= segment.bytes;
                    false
                }
                Err(err) => {
                    log::error!(
                        "prune anti-dupe history segment {}: {err}",
                        segment.generation
                    );
                    true
                }
            }
        });
        let mut added_index_bytes = false;
        for segment in &segments {
            if !self.path(segment.generation, "idx").try_exists()? {
                let mut ids = BTreeSet::new();
                scan(
                    &mut File::open(self.path(segment.generation, "wal"))?,
                    None,
                    |_, record| {
                        record.ids(|id| {
                            ids.insert(id);
                        });
                    },
                )?;
                let bytes: Vec<_> = ids
                    .into_iter()
                    .filter(|id| *id != 0)
                    .flat_map(u64::to_le_bytes)
                    .collect();
                atomic_write(&self.path, &format!("{}.idx", segment.generation), &bytes)?;
                added_index_bytes |= !bytes.is_empty();
            }
        }
        if added_index_bytes {
            return self.refresh_locked(limits);
        }
        if self.path.is_dir() {
            for entry in fs::read_dir(&self.path)? {
                let entry = entry?;
                let filename = entry.file_name();
                if let Some(generation) = filename
                    .to_str()
                    .and_then(|name| {
                        name.strip_suffix(".idx")
                            .or_else(|| name.strip_suffix(".idx.tmp"))
                    })
                    .and_then(|name| name.parse::<u64>().ok())
                    && !self.path(generation, "wal").try_exists()?
                {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        *self.segments.lock().unwrap() = segments;
        Ok(())
    }

    fn lookup(
        &self,
        segments: &[Segment],
        active: &mut io::Result<ActiveWal>,
        id: u64,
        output: &mut TraceOutput,
        collect_children: bool,
    ) -> Option<u64> {
        let mut parent = None;
        let mut visit = |recent: &mut TraceOutput, segment: &str, batch, record| {
            if let RecordKind::Mint {
                id: child, entry, ..
            }
            | RecordKind::Split {
                id: child, entry, ..
            }
            | RecordKind::Move { id: child, entry } = &record
            {
                if collect_children && entry.parent == id {
                    recent.child(*child);
                }
                if *child == id && entry.parent != 0 {
                    parent = Some(entry.parent);
                }
            }
            recent.event(segment, id, batch, &record);
        };
        let generation = active.as_ref().ok().map(|wal| wal.generation);
        let mut recent = TraceOutput::default();
        let active_error = match active {
            Ok(wal) => wal
                .file
                .rewind()
                .and_then(|()| {
                    scan_prefix(&mut wal.file, wal.bytes, None, |batch, record| {
                        visit(&mut recent, "active", batch, record)
                    })
                })
                .err()
                .map(|err| err.to_string()),
            Err(err) => collect_children.then(|| err.to_string()),
        };
        output.merge_events(recent);
        if let Some(err) = active_error {
            output.line(format!("active WAL unavailable: {err}"));
        }
        // Prefer the active WAL, then retained segments from newest to oldest.
        for segment in segments
            .iter()
            .rev()
            .filter(|segment| generation.is_none_or(|g| segment.generation < g))
        {
            let generation = segment.generation;
            let mut recent = TraceOutput::default();
            let result = (|| {
                let mut index = File::open(self.path(generation, "idx"))?;
                if index_has(&mut index, id)? {
                    let label = format!("history {generation}");
                    scan(
                        &mut File::open(self.path(generation, "wal"))?,
                        None,
                        |batch, record| {
                            visit(&mut recent, &label, batch, record);
                        },
                    )?;
                }
                Ok::<_, io::Error>(())
            })();
            output.merge_events(recent);
            if let Err(err) = result {
                output.line(format!("history {generation} unavailable: {err}"));
            }
        }
        parent
    }
}

fn index_has(file: &mut File, id: u64) -> io::Result<bool> {
    let bytes = file.metadata()?.len();
    if !bytes.is_multiple_of(8) {
        return Err(invalid("invalid anti-dupe history index length"));
    }
    let (mut low, mut high) = (0, bytes / 8);
    while low < high {
        let mid = low + (high - low) / 2;
        file.seek(SeekFrom::Start(mid * 8))?;
        let mut word = [0; 8];
        file.read_exact(&mut word)?;
        match u64::from_le_bytes(word).cmp(&id) {
            std::cmp::Ordering::Equal => return Ok(true),
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
        }
    }
    Ok(false)
}

const TRACE_LINES: usize = 64;
const TRACE_BYTES: usize = 16 * 1024;
pub(crate) const TRACE_CHILDREN: usize = 32;
const TRACE_QUEUE: usize = 16;
const TRUNCATED: &str = "... truncated";
const TRACE_EVENT_BYTES: usize = TRACE_BYTES - TRUNCATED.len() - 1;

#[derive(Default)]
struct TraceOutput {
    lines: VecDeque<String>,
    bytes: usize,
    children: BTreeSet<u64>,
    truncated: bool,
}

impl TraceOutput {
    fn fits(&self, bytes: usize) -> bool {
        self.lines.len() < TRACE_LINES - 1 && bytes <= TRACE_EVENT_BYTES - self.bytes
    }

    fn line(&mut self, line: String) {
        let bytes = line.len() + 1;
        if self.fits(bytes) {
            self.bytes += bytes;
            self.lines.push_back(line);
        } else {
            self.truncated = true;
        }
    }

    fn event(&mut self, segment: &str, id: u64, batch: Batch, record: &RecordKind) {
        if !record.references(id) {
            return;
        }
        let detail = record.describe();
        let line = format!(
            "{segment} #{id:#018x} tick {} actor {:?} cause {:?} mint {:?}: {detail}",
            batch.tick, batch.actor, batch.cause, batch.mint,
        );
        let bytes = line.len() + 1;
        if bytes > TRACE_EVENT_BYTES {
            self.truncated = true;
            return;
        }
        // WAL frames are written oldest first. Keep only the most recent
        // matching events in each file before merging it into the report.
        while !self.fits(bytes) {
            let Some(old) = self.lines.pop_front() else {
                self.truncated = true;
                return;
            };
            self.bytes = self.bytes.saturating_sub(old.len().saturating_add(1));
            self.truncated = true;
        }
        self.line(line);
    }

    fn merge_events(&mut self, recent: Self) {
        for line in recent.lines.into_iter().rev() {
            self.line(line);
        }
        for child in recent.children {
            self.child(child);
        }
        self.truncated |= recent.truncated;
    }

    fn child(&mut self, id: u64) {
        if self.children.len() < TRACE_CHILDREN {
            self.children.insert(id);
        } else if !self.children.contains(&id) {
            self.truncated = true;
        }
    }

    fn finish(mut self) -> Report {
        if !self.children.is_empty() {
            self.line(format!(
                "children: {}",
                self.children
                    .iter()
                    .map(|id| format!("{id:#018x}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if self.truncated {
            self.lines.push_back(TRUNCATED.into());
        }
        if self.lines.is_empty() {
            self.lines
                .push_back("No matching events in the WAL or retained history.".into());
        }
        Report {
            lines: self.lines.into_iter().collect(),
            done: true,
        }
    }
}

pub(crate) fn trace_summary(lines: Vec<String>, done: bool) -> Report {
    let mut output = TraceOutput::default();
    for line in lines {
        output.line(line);
    }
    Report {
        done,
        ..output.finish()
    }
}

pub(super) struct ActiveWal {
    pub(super) file: File,
    pub(super) bytes: u64,
    pub(super) generation: u64,
}

pub(crate) struct TraceRequest {
    pub(crate) ticket: u64,
    pub(crate) id: u64,
    pub(crate) parents: Vec<(u64, u64)>,
    pub(crate) children: Vec<u64>,
}

struct Trace {
    request: TraceRequest,
    active: io::Result<ActiveWal>,
}

type Reports = Vec<(u64, Report)>;
type Completed = Arc<Mutex<VecDeque<(u64, Report)>>>;

fn complete(out: &Completed, ticket: u64, report: Report) {
    let mut out = out.lock().unwrap();
    if out.len() == TRACE_QUEUE {
        out.pop_front();
    }
    out.push_back((ticket, report));
}

#[derive(Clone)]
pub(crate) struct History {
    catalogue: Catalogue,
    request: mpsc::SyncSender<Trace>,
    completed: Completed,
}

impl History {
    pub(super) fn start(path: PathBuf) -> io::Result<Self> {
        let catalogue = Catalogue {
            path: path.into(),
            segments: Arc::default(),
            pending: Arc::default(),
            readers: Arc::default(),
        };
        // Include recoverable segments in status even if the writer is rebuilding indexes.
        *catalogue.segments.lock().unwrap() = catalogue.list()?;
        let (request, requests) = mpsc::sync_channel::<Trace>(TRACE_QUEUE);
        let completed: Completed = Arc::default();
        let worker_catalogue = catalogue.clone();
        let worker_completed = completed.clone();
        thread::Builder::new()
            .name("horizon-antidupe-trace".into())
            .spawn(move || {
                while let Ok(Trace {
                    request,
                    mut active,
                }) = requests.recv()
                {
                    let (pending, ready) = &*worker_catalogue.pending;
                    let guard = pending.lock().unwrap();
                    drop(ready.wait_while(guard, |pending| *pending != 0).unwrap());
                    // Hold the pin across index selection and every parent hop.
                    let _reader = worker_catalogue.readers.read().unwrap();
                    let segments = worker_catalogue.segments.lock().unwrap().clone();
                    let mut output = TraceOutput::default();
                    for child in request.children {
                        output.child(child);
                    }
                    let mut seen = HashSet::new();
                    let mut id = request.id;
                    for depth in 0..=16 {
                        if !seen.insert(id) {
                            output.line(format!("parent cycle at {id:#018x}"));
                            break;
                        }
                        let archived_parent = worker_catalogue.lookup(
                            &segments,
                            &mut active,
                            id,
                            &mut output,
                            depth == 0,
                        );
                        if depth == 16 {
                            break;
                        }
                        let Some(parent) = request
                            .parents
                            .iter()
                            .find(|&&(child, _)| child == id)
                            .map(|&(_, parent)| parent)
                            .or(archived_parent)
                        else {
                            break;
                        };
                        output.line(format!("{id:#018x} parent {parent:#018x}"));
                        id = parent;
                    }
                    complete(&worker_completed, request.ticket, output.finish());
                }
            })?;
        Ok(Self {
            catalogue,
            request,
            completed,
        })
    }

    pub(super) fn index_writer(&self, limits: Limits) -> io::Result<IndexWriter> {
        let catalogue = self.catalogue.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("horizon-antidupe-index".into())
            .spawn(move || {
                while receive.recv().is_ok() {
                    if let Err(err) = catalogue.refresh(limits) {
                        log::error!("maintain anti-dupe WAL history: {err}");
                    }
                    let (pending, ready) = &*catalogue.pending;
                    let mut count = pending.lock().unwrap();
                    *count = count.saturating_sub(1);
                    ready.notify_all();
                }
            })?;
        let writer = IndexWriter {
            send: Some(send),
            join: Some(join),
            catalogue: self.catalogue.clone(),
        };
        writer.refresh();
        Ok(writer)
    }

    pub(crate) fn stats(&self) -> (usize, u64) {
        let segments = self.catalogue.segments.lock().unwrap();
        (
            segments.len(),
            segments.iter().map(|segment| segment.bytes).sum(),
        )
    }

    pub(super) fn submit(&self, request: TraceRequest, active: io::Result<ActiveWal>) {
        let ticket = request.ticket;
        if self.request.try_send(Trace { request, active }).is_err() {
            complete(
                &self.completed,
                ticket,
                Report {
                    lines: vec!["Anti-dupe history queries are busy. Retry shortly.".into()],
                    done: true,
                },
            );
        }
    }

    pub(crate) fn reports(&self, out: &mut Reports) {
        out.extend(self.completed.lock().unwrap().drain(..));
    }
}

pub(super) struct IndexWriter {
    send: Option<mpsc::SyncSender<()>>,
    join: Option<JoinHandle<()>>,
    catalogue: Catalogue,
}

impl IndexWriter {
    pub(super) fn refresh(&self) {
        let mut pending = self.catalogue.pending.0.lock().unwrap();
        if self
            .send
            .as_ref()
            .is_some_and(|send| send.try_send(()).is_ok())
        {
            *pending = pending.saturating_add(1);
        }
    }
}

impl Drop for IndexWriter {
    fn drop(&mut self) {
        self.send.take();
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            log::error!("anti-dupe history index writer panicked");
            *self.catalogue.pending.0.lock().unwrap() = 0;
            self.catalogue.pending.1.notify_all();
        }
    }
}

impl RecordKind {
    fn ids(&self, mut visit: impl FnMut(u64)) {
        match self {
            Self::Minted(mint) => {
                visit(mint.id.raw());
                if let horizon_core::provenance::Location::Nested { within, .. } = mint.at {
                    visit(within.raw());
                }
            }
            Self::Mint { id, entry, .. }
            | Self::Split { id, entry, .. }
            | Self::Move { id, entry } => {
                visit(*id);
                visit(entry.parent);
                if let crate::ledger::LocationKey::Nested(parent, _) = entry.home {
                    visit(parent);
                }
            }
            Self::Merge { id, into } => {
                visit(*id);
                visit(*into);
            }
            Self::Load { ids, .. } | Self::Seal { ids, .. } => ids.iter().copied().for_each(visit),
            Self::Taint(id) | Self::Release(id) => visit(*id),
            Self::Consume { id }
            | Self::Retire { id }
            | Self::Pending { id, .. }
            | Self::ClearPending { id }
            | Self::ClearCandidate { id, .. } => visit(*id),
        }
    }

    fn references(&self, target: u64) -> bool {
        match self {
            Self::Load { ids, .. } | Self::Seal { ids, .. } => ids.contains(&target),
            _ => {
                let mut found = false;
                self.ids(|id| found |= id == target);
                found
            }
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Load {
                place, unloaded, ..
            } => format!("load/unload {place:?} unloaded={unloaded}"),
            Self::Seal { place, .. } => format!("seal {place:?}"),
            _ => format!("{self:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_trace_bounds_lines_bytes_children_and_completed_reports() {
        let mut many = TraceOutput::default();
        for n in 0..100 {
            many.line(format!("event {n}"));
        }
        let report = many.finish();
        assert_eq!(report.lines.len(), TRACE_LINES);
        assert_eq!(report.lines.last().unwrap(), TRUNCATED);

        let mut long = TraceOutput::default();
        for _ in 0..10 {
            long.line("x".repeat(2048));
        }
        let report = long.finish();
        assert_eq!(report.lines.len(), 8);
        assert_eq!(report.lines.last().unwrap(), TRUNCATED);
        assert!(
            report
                .lines
                .iter()
                .map(|line| line.len() + 1)
                .sum::<usize>()
                <= TRACE_BYTES
        );

        let mut children = TraceOutput::default();
        for id in 1..=100 {
            children.child(id);
        }
        let report = children.finish();
        assert_eq!(report.lines[0].matches("0x").count(), TRACE_CHILDREN);
        assert_eq!(report.lines.last().unwrap(), TRUNCATED);

        let completed = Completed::default();
        for ticket in 1..=100 {
            complete(
                &completed,
                ticket,
                Report {
                    lines: Vec::new(),
                    done: true,
                },
            );
        }
        let completed = completed.lock().unwrap();
        assert_eq!(completed.len(), TRACE_QUEUE);
        assert_eq!(completed.back().unwrap().0, 100);
    }
}
