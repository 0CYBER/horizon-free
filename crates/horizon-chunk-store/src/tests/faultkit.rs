//! Test a store under full disks and I/O errors, alone and combined with
//! power loss, judged by the same rules as [`testkit::crash_check`].
//!
//! A run drives a store through random writes, syncs, maintenance, reads and reopens on a
//! [`SimVfs`] that injects faults ([`FaultPlan`]) for a stretch of operations and then
//! stops (space comes back, the disk recovers). At the end of each of three rounds the
//! power goes, and everything the store returns is checked against what was written.
//!
//! The campaign applies the [`RecordStore`] contract with these rules:
//!
//! - a fault is reported: an operation in which a fault fired does not return `Ok`;
//! - no wrong bytes: every read is a version written for that key, or an error;
//! - nothing synced is lost: after a successful sync, each key holds at least the
//!   version a read returned at that moment, through faults, reopens and power loss;
//! - after the fault clears the store either works or refuses (counted, both allowed);
//! - after a reopen or a power loss it opens on a healthy disk.
//!
//! A failed write, sync or maintenance call can roll back all writes since the last
//! successful sync. A later successful sync must preserve the observed live value
//! or complete that rollback. A read fault alone does not make writes ambiguous.
use crate::{
    Key, RecordStore,
    sim::{Crash, FaultKind, FaultPlan, Op, Rng, SimVfs},
    testkit::{CrashReport, Factory, History, record, synced_floor_requires_read, verify},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Arc,
};

/// `FAULTKIT_TRACE=1`: print every operation, fault plan and power loss to stderr, for
/// replaying one seed.
fn trace() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("FAULTKIT_TRACE").is_some())
}

/// What a campaign varies.
#[derive(Clone, Copy, Debug)]
pub struct FaultCampaign {
    /// What a power loss does to unsynced writes.
    pub how: Crash,
    /// The power may also go in the middle of an operation, while faults fire.
    pub power_loss_inside: bool,
    /// The store is closed and reopened on the same filesystem (no power loss) at
    /// random: a reopen in the same boot.
    pub reopen: bool,
    /// Faults fire while the store opens after a power loss.
    pub faults_in_recovery: bool,
    /// Plans that fill the disk.
    pub space: bool,
    /// Plans that fail chosen operations with an I/O error or a full disk.
    pub errors: bool,
    /// Plans that fail syncs, losing unsynced changes for good.
    pub lost_syncs: bool,
    /// Reads fail too.
    pub reads: bool,
    /// A failed sync loses the unsynced changes for good, as Linux does (else they stay
    /// pending and a retried sync writes them).
    pub sync_loses: bool,
}
impl FaultCampaign {
    /// All fault classes, with same-boot reopens only once the disk is healthy.
    pub const ALL: Self = Self {
        how: Crash::Random,
        power_loss_inside: true,
        reopen: true,
        faults_in_recovery: true,
        space: true,
        errors: true,
        lost_syncs: true,
        reads: true,
        sync_loses: true,
    };
    /// Faults alone: no reopen in the same boot, no power loss inside operations.
    pub const FAULTS_ONLY: Self = Self {
        how: Crash::Random,
        power_loss_inside: false,
        reopen: false,
        faults_in_recovery: false,
        space: true,
        errors: true,
        lost_syncs: true,
        reads: true,
        sync_loses: true,
    };
}

/// What a fault campaign found.
#[derive(Clone, Debug, Default)]
pub struct FaultReport {
    /// Power losses and what they left (`unrecoverable` counts every failure to open on
    /// a healthy disk, and every operation that failed with no fault behind it).
    pub crash: CrashReport,
    /// Faults the filesystem injected.
    pub injected: u64,
    /// Store operations that returned an error for a fault that fired in them.
    pub reported: u64,
    /// Store operations that returned `Ok` although a fault fired in them.
    pub swallowed: u64,
    /// Swallowed faults by operation.
    pub swallowed_in: BTreeMap<&'static str, u64>,
    /// A panic inside the store.
    pub panics: u64,
    /// Store operations after the fault cleared: how many, and how many still failed.
    pub after_clear: u64,
    pub refused_after_clear: u64,
    /// Runs in which the store failed an operation after the fault cleared.
    pub refusing_runs: u64,
    /// Opens that failed while faults fired (allowed: an error was returned).
    pub opens_failed_under_faults: u64,
    /// Out-of-contract reopen attempts, nonzero only in the stress campaign.
    pub reopens_under_faults: u64,
    /// Reopens in the same boot.
    pub reopens: u64,
}
impl FaultReport {
    /// Add another report's counts (examples up to eight).
    pub fn merge(&mut self, other: FaultReport) {
        let (a, b) = (&mut self.crash, other.crash);
        a.runs += b.runs;
        a.crashes += b.crashes;
        a.recovery_cuts += b.recovery_cuts;
        a.unrecoverable += b.unrecoverable;
        a.lost_durable += b.lost_durable;
        a.garbage += b.garbage;
        a.unreadable_durable += b.unreadable_durable;
        a.unreadable_unsynced += b.unreadable_unsynced;
        a.cleanup_failures += b.cleanup_failures;
        for example in b.examples {
            if a.examples.len() < 8 {
                a.examples.push(example);
            }
        }
        self.injected += other.injected;
        self.reported += other.reported;
        self.swallowed += other.swallowed;
        for (name, count) in other.swallowed_in {
            *self.swallowed_in.entry(name).or_default() += count;
        }
        self.panics += other.panics;
        self.after_clear += other.after_clear;
        self.refused_after_clear += other.refused_after_clear;
        self.refusing_runs += other.refusing_runs;
        self.opens_failed_under_faults += other.opens_failed_under_faults;
        self.reopens += other.reopens;
        self.reopens_under_faults += other.reopens_under_faults;
    }
    /// No silent damage, no loss of synced data, every fault reported, no panic.
    pub fn safe(&self) -> bool {
        self.crash.safe() && self.swallowed == 0 && self.panics == 0
    }
}
impl std::fmt::Display for FaultReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}; {} faults injected, {} reported, {} swallowed {:?}, {} panics; after the fault cleared {} of {} operations failed ({} runs refusing); {} reopens, {} opens failed under faults",
            self.crash,
            self.injected,
            self.reported,
            self.swallowed,
            self.swallowed_in,
            self.panics,
            self.refused_after_clear,
            self.after_clear,
            self.refusing_runs,
            self.reopens,
            self.opens_failed_under_faults,
        )
    }
}

/// A plan for the workload phase of a round.
fn draw_plan(rng: &mut Rng, campaign: &FaultCampaign, used: u64) -> Option<FaultPlan> {
    let mut families = Vec::new();
    if campaign.space {
        families.push(0);
    }
    if campaign.errors {
        families.push(1);
        families.push(2);
    }
    if campaign.lost_syncs {
        families.push(3);
    }
    if families.is_empty() {
        return None;
    }
    let kind = if rng.chance(50) {
        FaultKind::Full
    } else {
        FaultKind::Io
    };
    let mut ops = 0u16;
    while ops == 0 {
        for op in Op::ALL {
            if op != Op::Read && rng.chance(40) {
                ops |= op.bit();
            }
        }
    }
    if campaign.reads && rng.chance(30) {
        ops |= Op::Read.bit();
    }
    let mut plan = FaultPlan {
        kind,
        sync_lands: rng.below(101) as u8,
        evict: rng.chance(20),
        partial_writes: true,
        seed: rng.next_u64(),
        ..FaultPlan::NONE
    };
    if !campaign.sync_loses {
        plan.sync_keeps_pending = true;
        plan.evict = false;
    }
    match families[rng.below(families.len() as u64) as usize] {
        0 => plan.space = Some(used + rng.below(256 << 10)),
        1 => {
            plan.ops = ops;
            plan.nth = 1 + rng.below(80);
            plan.repeat = [1, 1, 3, u64::MAX][rng.below(4) as usize];
        }
        2 => {
            plan.ops = ops;
            plan.ppm = [10_000, 50_000, 200_000][rng.below(3) as usize];
        }
        _ => {
            plan.ops = Op::Sync.bit() | Op::SyncDir.bit();
            plan.nth = 1 + rng.below(12);
            plan.repeat = 1 + rng.below(2);
        }
    }
    Some(plan)
}

/// A plan for the open after a power loss: reads, syncs and repairs may fail.
fn draw_recovery_plan(rng: &mut Rng, campaign: &FaultCampaign) -> FaultPlan {
    let mut ops = Op::Sync.bit();
    if campaign.reads {
        ops |= Op::Read.bit();
    }
    for op in Op::ALL {
        if rng.chance(30) && (campaign.reads || op != Op::Read) {
            ops |= op.bit();
        }
    }
    FaultPlan {
        ops,
        nth: 1 + rng.below(30),
        repeat: [1, 2, u64::MAX][rng.below(3) as usize],
        kind: if rng.chance(50) {
            FaultKind::Full
        } else {
            FaultKind::Io
        },
        sync_lands: rng.below(101) as u8,
        evict: rng.chance(20),
        partial_writes: true,
        sync_keeps_pending: !campaign.sync_loses,
        seed: rng.next_u64(),
        ..FaultPlan::NONE
    }
}

#[test]
fn recovery_faults_respect_the_read_switch() {
    let without_reads = FaultCampaign {
        reads: false,
        ..FaultCampaign::ALL
    };
    for seed in 0..32 {
        let mut rng = Rng::new(seed);
        assert_eq!(
            draw_recovery_plan(&mut rng, &without_reads).ops & Op::Read.bit(),
            0
        );
        assert_ne!(
            draw_recovery_plan(&mut rng, &FaultCampaign::ALL).ops & Op::Read.bit(),
            0
        );
    }
}

/// One store instance's view of faults: whether one fired in it, and whether they have
/// stopped since.
#[derive(Default)]
struct Instance {
    faulted: bool,
    unresolved_mutation: bool,
    cleared: bool,
    refused: bool,
}

/// How a store operation ended.
enum Outcome<T> {
    Ok(T),
    /// The error, and whether a fault fired inside the operation.
    Failed(io::Error, bool),
    Panicked,
    PowerLost,
}

struct Run<'a> {
    seed: u64,
    report: &'a mut FaultReport,
    vfs: Arc<SimVfs>,
    acknowledged: BTreeSet<Key>,
}

impl Run<'_> {
    /// Run a store operation, account for the faults inside it.
    fn op<T>(
        &mut self,
        name: &'static str,
        inst: &mut Instance,
        f: impl FnOnce() -> io::Result<T>,
    ) -> Outcome<T> {
        let before = self.vfs.faults_injected();
        let result = catch_unwind(AssertUnwindSafe(f));
        let fired = self.vfs.faults_injected() > before;
        if trace() {
            let outcome = match &result {
                Ok(Ok(_)) => "ok".to_string(),
                Ok(Err(e)) => format!("error: {e}"),
                Err(_) => "panic".into(),
            };
            eprintln!(
                "  {name}: {outcome}{}{}",
                if fired { " (a fault fired)" } else { "" },
                if self.vfs.power_lost() {
                    " (power lost)"
                } else {
                    ""
                }
            );
        }
        let mutating = matches!(name, "write" | "sync" | "maintain");
        if fired && mutating {
            inst.unresolved_mutation = true;
        }
        if inst.cleared {
            self.report.after_clear += 1;
        }
        match result {
            Err(panic) => {
                self.report.panics += 1;
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                self.report
                    .crash
                    .note(self.seed, format!("{name} panicked: {message}"));
                Outcome::Panicked
            }
            Ok(Ok(value)) => {
                if mutating && inst.refused {
                    self.report.crash.unrecoverable += 1;
                    self.report.crash.note(self.seed, format!("{name} succeeded after the store refused a mutation on a healthy disk without reopening"));
                }
                if name == "sync" && !fired {
                    inst.unresolved_mutation = false;
                }
                if fired {
                    self.report.swallowed += 1;
                    *self.report.swallowed_in.entry(name).or_default() += 1;
                    self.report.crash.note(
                        self.seed,
                        format!("{name} returned Ok although a fault fired in it"),
                    );
                    inst.faulted = true;
                }
                Outcome::Ok(value)
            }
            Ok(Err(e)) => {
                if self.vfs.power_lost() {
                    return Outcome::PowerLost;
                }
                if fired {
                    self.report.reported += 1;
                    inst.faulted = true;
                } else {
                    if inst.cleared && mutating {
                        self.report.refused_after_clear += 1;
                        inst.refused = true;
                    }
                    if !inst.faulted || (mutating && !inst.unresolved_mutation) {
                        self.report.crash.unrecoverable += 1;
                        self.report.crash.note(
                            self.seed,
                            format!("{name} failed with no fault injected: {e}"),
                        );
                    }
                }
                Outcome::Failed(e, fired)
            }
        }
    }

    /// Read `keys` back with faults paused and judge them against the history, without
    /// a power loss in between: each read is a version written for the key, no older
    /// than the one synced. For keys without an acknowledged write, what it returns
    /// becomes the newest version, the one a later sync covers.
    fn observe(
        &mut self,
        store: &dyn RecordStore,
        history: &mut History,
        keys: &[Key],
        what: &str,
    ) {
        self.observe_values(store, history, keys, what, None);
    }

    fn observe_values(
        &mut self,
        store: &dyn RecordStore,
        history: &mut History,
        keys: &[Key],
        what: &str,
        rollback_on_sync: Option<bool>,
    ) {
        self.vfs.pause_faults(true);
        for &key in keys {
            let Some(versions) = history.versions.get_mut(&key) else {
                continue;
            };
            let synced = history.synced.get(&key).copied();
            let result = catch_unwind(AssertUnwindSafe(|| store.read(key)));
            let report = &mut self.report.crash;
            match result {
                Err(_) => {
                    self.report.panics += 1;
                    self.report
                        .crash
                        .note(self.seed, format!("{key:?}: read panicked {what}"));
                }
                Ok(Err(e)) => {
                    if self.acknowledged.contains(&key)
                        || synced_floor_requires_read(versions, synced)
                    {
                        report.unreadable_durable += 1;
                        report.note(
                            self.seed,
                            format!(
                                "{key:?}: acknowledged or synced version unreadable {what}: {e}"
                            ),
                        );
                    } else {
                        report.unreadable_unsynced += 1;
                    }
                }
                Ok(Ok(got)) => {
                    let found = versions.iter().rposition(|v| *v == got);
                    match (found, synced) {
                        (Some(found), Some(synced)) if found < synced => {
                            report.lost_durable += 1;
                            report.note(
                                self.seed,
                                format!("{key:?}: version {found} read {what}, version {synced} was synced"),
                            );
                        }
                        (Some(_), _) => {}
                        // Never synced, and gone: allowed.
                        (None, None) if got.is_none() => {}
                        (None, _) if got.is_none() => {
                            report.lost_durable += 1;
                            report.note(
                                self.seed,
                                format!("{key:?}: a synced record is gone {what}"),
                            );
                        }
                        (None, _) => {
                            report.garbage += 1;
                            report.note(
                                self.seed,
                                format!(
                                    "{key:?}: {} bytes never written for this key, {what}",
                                    got.as_ref().map_or(0, Vec::len)
                                ),
                            );
                        }
                    }
                    if (found.is_some() || got.is_none())
                        && synced.is_none_or(|floor| found.is_some_and(|version| version >= floor))
                    {
                        if self.acknowledged.contains(&key) && got != history.live[&key] {
                            report.garbage += 1;
                            report.note(
                                self.seed,
                                format!("{key:?}: read differs from an acknowledged write {what}"),
                            );
                            continue;
                        }
                        if let Some(allow_rollback) = rollback_on_sync {
                            let observed = history.live.get(&key).and_then(Option::as_ref);
                            let durable = synced.and_then(|floor| versions[floor].as_ref());
                            if got.as_ref() != observed
                                && !(allow_rollback
                                    && !self.acknowledged.contains(&key)
                                    && got.as_ref() == durable)
                            {
                                report.garbage += 1;
                                report.note(self.seed, format!("{key:?}: successful sync changed the live record without a permitted rollback"));
                                continue;
                            }
                        }
                        if !self.acknowledged.contains(&key) {
                            history.live.insert(key, got.clone());
                            if found != Some(versions.len() - 1) {
                                versions.push(got);
                            }
                        }
                    }
                }
            }
        }
        self.vfs.pause_faults(false);
    }

    fn check_live_read(&mut self, history: &History, key: Key, got: &Option<Vec<u8>>) {
        let found = history.versions[&key]
            .iter()
            .rposition(|value| value == got);
        let synced = history.synced.get(&key).copied();
        let report = &mut self.report.crash;
        if let Some(found) = found {
            if let Some(synced) = synced.filter(|&synced| found < synced) {
                report.lost_durable += 1;
                report.note(
                    self.seed,
                    format!("{key:?}: version {found} read in the live read, version {synced} was synced"),
                );
                return;
            }
        } else if let Some(bytes) = got {
            report.garbage += 1;
            report.note(
                self.seed,
                format!(
                    "{key:?}: {} bytes never written for this key, in the live read",
                    bytes.len()
                ),
            );
            return;
        } else if synced.is_some() {
            report.lost_durable += 1;
            report.note(
                self.seed,
                format!("{key:?}: a synced record is gone in the live read"),
            );
            return;
        }
        if self.acknowledged.contains(&key) && *got != history.live[&key] {
            report.garbage += 1;
            report.note(
                self.seed,
                format!("{key:?}: live read differs from an acknowledged write"),
            );
        }
    }

    /// Open the store, through faults if the plan says so: an open that fails under
    /// faults is allowed (it reported them); one on a healthy disk is not.
    fn open(
        &mut self,
        factory: Factory,
        root: &Path,
        inst: &mut Instance,
    ) -> Option<Box<dyn RecordStore>> {
        let vfs = self.vfs.clone();
        match self.op("open", inst, || factory(vfs, root)) {
            Outcome::Ok(store) => return Some(store),
            Outcome::Failed(_, true) => self.report.opens_failed_under_faults += 1,
            Outcome::Failed(e, false) => {
                self.report
                    .crash
                    .note(self.seed, format!("open failed: {e}"));
                return None;
            }
            Outcome::Panicked | Outcome::PowerLost => return None,
        }
        // The disk is healthy again.
        self.vfs.set_faults(FaultPlan::NONE);
        inst.cleared = true;
        let vfs = self.vfs.clone();
        match self.op("open", inst, || factory(vfs, root)) {
            Outcome::Ok(store) => Some(store),
            Outcome::Failed(e, _) => {
                self.report.crash.unrecoverable += 1;
                self.report.crash.note(
                    self.seed,
                    format!("the store did not open once the faults stopped: {e}"),
                );
                None
            }
            _ => None,
        }
    }

    fn write(
        &mut self,
        store: &dyn RecordStore,
        history: &mut History,
        inst: &mut Instance,
        values: Vec<(Key, Option<Vec<u8>>)>,
    ) -> Outcome<()> {
        let batch: Vec<_> = values
            .iter()
            .map(|(key, value)| (*key, value.as_deref()))
            .collect();
        let outcome = self.op("write", inst, || store.write(&batch));
        if matches!(outcome, Outcome::Failed(..)) && inst.unresolved_mutation {
            self.acknowledged.clear();
        }
        for (key, value) in values.into_iter().collect::<BTreeMap<_, _>>() {
            if matches!(outcome, Outcome::Ok(())) {
                self.acknowledged.insert(key);
                history.live.insert(key, value.clone());
            }
            history.wrote(key, value);
        }
        let what = match outcome {
            Outcome::Ok(()) if inst.faulted => "after a write",
            Outcome::Failed(..) => "after a failed write",
            _ => return outcome,
        };
        let keys: Vec<_> = history.versions.keys().copied().collect();
        self.observe(store, history, &keys, what);
        outcome
    }

    fn sync(
        &mut self,
        store: &dyn RecordStore,
        history: &mut History,
        inst: &mut Instance,
    ) -> Outcome<()> {
        let allow_rollback = inst.unresolved_mutation;
        let outcome = self.op("sync", inst, || store.sync());
        match outcome {
            Outcome::Ok(()) => {
                for &key in &self.acknowledged {
                    history.synced.insert(key, history.versions[&key].len() - 1);
                }
                let keys: Vec<_> = history.versions.keys().copied().collect();
                self.observe_values(store, history, &keys, "at a sync", Some(allow_rollback));
                history.synced_live();
                self.acknowledged.clear();
            }
            Outcome::Failed(..) => {
                if inst.unresolved_mutation {
                    self.acknowledged.clear();
                }
                let keys: Vec<_> = history.versions.keys().copied().collect();
                self.observe(store, history, &keys, "after a failed sync");
            }
            _ => {}
        }
        outcome
    }

    fn maintain(
        &mut self,
        store: &dyn RecordStore,
        history: &mut History,
        inst: &mut Instance,
    ) -> Outcome<u64> {
        let outcome = self.op("maintain", inst, || store.maintain(64 << 10));
        let what = match outcome {
            Outcome::Ok(_) if inst.faulted => "after maintenance",
            Outcome::Failed(..) => {
                if inst.unresolved_mutation {
                    self.acknowledged.clear();
                }
                "after failed maintenance"
            }
            _ => return outcome,
        };
        let keys: Vec<_> = history.versions.keys().copied().collect();
        self.observe(store, history, &keys, what);
        outcome
    }
}

#[cfg(test)]
#[test]
fn fault_oracle_rejects_live_rollback_after_clean_sync() {
    use crate::tests::{Defect, reference_factory};

    let root = Path::new("/world");
    let disk = Arc::new(SimVfs::new());
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs: disk.clone(),
        acknowledged: BTreeSet::new(),
    };
    let factory = reference_factory(Defect::StaleAfterCleanSync);
    let mut inst = Instance::default();
    let mut history = History::default();
    let store = run.open(&factory, root, &mut inst).unwrap();
    let key = Key::chunk(0, 0);
    for value in [b"old", b"new"] {
        assert!(matches!(
            run.write(
                &*store,
                &mut history,
                &mut inst,
                vec![(key, Some(value.to_vec()))]
            ),
            Outcome::Ok(())
        ));
        assert!(matches!(
            run.sync(&*store, &mut history, &mut inst),
            Outcome::Ok(())
        ));
    }
    assert_eq!(store.read(key).unwrap().as_deref(), Some(b"old".as_slice()));
    let reboot = crate::testkit::cut_power(&disk, Crash::LoseAll, &mut Rng::new(0));
    let recovered = factory(reboot, root).unwrap();
    assert_eq!(
        recovered.read(key).unwrap().as_deref(),
        Some(b"new".as_slice())
    );
    assert!(!inst.faulted);
    assert!(!report.safe(), "{report}");
}

#[test]
fn fault_oracle_rejects_read_errors_for_acknowledged_values() {
    use crate::tests::{Defect, reference_factory};

    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs: Arc::new(SimVfs::new()),
        acknowledged: BTreeSet::new(),
    };
    let factory = reference_factory(Defect::UnreadableRecord);
    let mut inst = Instance::default();
    let store = run.open(&factory, Path::new("/world"), &mut inst).unwrap();
    let key = Key::chunk(0, 0);
    let mut history = History::default();
    assert!(matches!(
        run.write(
            &*store,
            &mut history,
            &mut inst,
            vec![(key, Some(b"new".to_vec()))]
        ),
        Outcome::Ok(())
    ));
    run.observe(&*store, &mut history, &[key], "after a healthy reopen");
    assert_eq!(run.report.crash.unreadable_durable, 1);
    assert!(matches!(
        run.sync(&*store, &mut history, &mut inst),
        Outcome::Ok(())
    ));
    assert_eq!(run.report.crash.unreadable_durable, 2);
    assert_eq!(history.synced.get(&key), Some(&0));
}

#[test]
fn round_one_fault_oracle_rejects_sync_resurrecting_an_attempted_value() {
    use crate::tests::{Defect, reference_factory};

    let factory = reference_factory(Defect::PublishFailedWriteOnSync);
    let root = Path::new("/world");
    let vfs = Arc::new(SimVfs::new());
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs: vfs.clone(),
        acknowledged: BTreeSet::new(),
    };
    let mut inst = Instance::default();
    let mut history = History::default();
    let store = run.open(&factory, root, &mut inst).unwrap();
    let key = Key::chunk(0, 0);
    let value = |bytes: &[u8]| vec![(key, Some(bytes.to_vec()))];
    assert!(matches!(
        run.write(&*store, &mut history, &mut inst, value(b"old")),
        Outcome::Ok(())
    ));
    assert!(matches!(
        run.sync(&*store, &mut history, &mut inst),
        Outcome::Ok(())
    ));
    vfs.set_faults(FaultPlan {
        ops: Op::SyncDir.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    assert!(matches!(
        run.write(&*store, &mut history, &mut inst, value(b"attempted")),
        Outcome::Failed(_, true)
    ));
    assert_eq!(store.read(key).unwrap().as_deref(), Some(b"old".as_slice()));
    assert!(matches!(
        run.sync(&*store, &mut history, &mut inst),
        Outcome::Ok(())
    ));
    assert_eq!(
        store.read(key).unwrap().as_deref(),
        Some(b"attempted".as_slice())
    );
    assert!(!report.safe(), "{report}");
}

#[cfg(test)]
#[test]
fn successful_sync_after_failed_write_covers_the_observed_version() {
    use crate::tests::{Defect, reference_factory};

    for defect in [
        Defect::LoseWritesAfterWriteFault,
        Defect::RollbackOnWriteFault,
    ] {
        let rolls_back = defect == Defect::RollbackOnWriteFault;
        let factory = reference_factory(defect);
        let root = Path::new("/world");
        let vfs = Arc::new(SimVfs::new());
        let mut report = FaultReport::default();
        let mut run = Run {
            seed: 0,
            report: &mut report,
            vfs: vfs.clone(),
            acknowledged: BTreeSet::new(),
        };
        let mut inst = Instance::default();
        let mut history = History::default();
        let store = run.open(&factory, root, &mut inst).unwrap();
        let key = Key::chunk(0, 0);
        let other_key = Key::chunk(1, 0);

        let old = vec![(key, Some(b"old".to_vec()))];
        let new = vec![(key, Some(b"new".to_vec()))];
        assert!(matches!(
            run.write(&*store, &mut history, &mut inst, old),
            Outcome::Ok(())
        ));
        assert!(matches!(
            run.sync(&*store, &mut history, &mut inst),
            Outcome::Ok(())
        ));
        assert!(matches!(
            run.write(&*store, &mut history, &mut inst, new),
            Outcome::Ok(())
        ));
        vfs.set_faults(FaultPlan {
            ops: Op::SyncDir.bit(),
            nth: 1,
            repeat: 1,
            ..FaultPlan::NONE
        });
        let other = vec![(other_key, Some(b"other".to_vec()))];
        assert!(matches!(
            run.write(&*store, &mut history, &mut inst, other),
            Outcome::Failed(_, true)
        ));
        vfs.set_faults(FaultPlan::NONE);
        inst.cleared = true;
        assert!(matches!(
            run.sync(&*store, &mut history, &mut inst),
            Outcome::Ok(())
        ));
        let observed = if rolls_back { b"old" } else { b"new" };
        assert_eq!(
            store.read(key).unwrap().as_deref(),
            Some(observed.as_slice())
        );
        let recovered = recover(
            &mut run,
            &factory,
            root,
            &FaultCampaign {
                how: Crash::LoseAll,
                ..FaultCampaign::FAULTS_ONLY
            },
            &[key.kind],
            &mut Rng::new(0),
            &mut history,
            Some(store),
        )
        .unwrap();
        assert_eq!(
            recovered.read(key).unwrap().as_deref(),
            Some(b"old".as_slice())
        );
        assert_eq!(report.reported, 1);
        assert_eq!(
            report.crash.lost_durable,
            u64::from(!rolls_back),
            "{report}: {:?}",
            report.crash.examples
        );
        assert_eq!(report.safe(), rolls_back, "{report}");
    }
}

#[cfg(test)]
#[test]
fn successful_sync_after_repair_covers_acknowledged_write() {
    use crate::tests::{Defect, reference_factory};

    for defect in [
        Defect::None,
        Defect::RollbackWriteOnSyncAfterFault,
        Defect::ReadError,
    ] {
        let factory = reference_factory(defect);
        let root = Path::new("/world");
        let vfs = Arc::new(SimVfs::new());
        let mut report = FaultReport::default();
        let mut run = Run {
            seed: 0,
            report: &mut report,
            vfs: vfs.clone(),
            acknowledged: BTreeSet::new(),
        };
        let mut inst = Instance::default();
        let mut history = History::default();
        let store = run.open(&factory, root, &mut inst).unwrap();
        let key = Key::chunk(0, 0);

        let write =
            |run: &mut Run<'_>, inst: &mut Instance, history: &mut History, value: &[u8]| {
                let outcome = run.write(&*store, history, inst, vec![(key, Some(value.to_vec()))]);
                assert!(matches!(outcome, Outcome::Ok(())));
            };
        write(&mut run, &mut inst, &mut history, b"old");
        assert!(matches!(
            run.sync(&*store, &mut history, &mut inst),
            Outcome::Ok(())
        ));
        if defect != Defect::ReadError {
            vfs.set_faults(FaultPlan {
                ops: Op::SyncDir.bit(),
                nth: 1,
                repeat: 1,
                ..FaultPlan::NONE
            });
            assert!(matches!(
                run.sync(&*store, &mut history, &mut inst),
                Outcome::Failed(_, true)
            ));
            vfs.set_faults(FaultPlan::NONE);
            inst.cleared = true;
            assert!(matches!(
                run.sync(&*store, &mut history, &mut inst),
                Outcome::Ok(())
            ));
        }
        write(&mut run, &mut inst, &mut history, b"new");
        assert_eq!(store.read(key).unwrap().as_deref(), Some(b"new".as_slice()));
        if defect == Defect::ReadError {
            vfs.set_faults(FaultPlan {
                ops: Op::Read.bit(),
                nth: 1,
                repeat: 1,
                ..FaultPlan::NONE
            });
            assert!(matches!(
                run.op("read", &mut inst, || store.read(key)),
                Outcome::Failed(_, true)
            ));
            vfs.set_faults(FaultPlan::NONE);
            inst.cleared = true;
            store.write(&[(key, Some(b"old"))]).unwrap();
        }
        assert!(matches!(
            run.sync(&*store, &mut history, &mut inst),
            Outcome::Ok(())
        ));
        let recovered = recover(
            &mut run,
            &factory,
            root,
            &FaultCampaign {
                how: Crash::LoseAll,
                ..FaultCampaign::FAULTS_ONLY
            },
            &[key.kind],
            &mut Rng::new(0),
            &mut history,
            Some(store),
        )
        .unwrap();
        assert_eq!(report.reported, 1);
        let healthy = defect == Defect::None;
        let expected = if healthy { b"new" } else { b"old" };
        assert_eq!(
            recovered.read(key).unwrap().as_deref(),
            Some(expected.as_slice())
        );
        let lost = if healthy { 0 } else { 2 };
        assert_eq!(
            report.crash.lost_durable, lost,
            "{report}: {:?}",
            report.crash.examples
        );
        assert_eq!(report.safe(), healthy, "{report}");
    }
}

#[cfg(test)]
#[test]
fn round_three_live_observation_rejects_an_unreadable_synced_deletion() {
    use crate::tests::{Defect, reference_factory};

    let vfs = Arc::new(SimVfs::new());
    let root = Path::new("/world");
    let factory = reference_factory(Defect::ErrorOnLiveDeletion);
    let store = factory(vfs.clone(), root).unwrap();
    let key = Key::chunk(0, 0);
    let mut history = History::default();
    for value in [Some(b"old".as_slice()), None] {
        store.write(&[(key, value)]).unwrap();
        history.wrote(key, value.map(<[u8]>::to_vec));
    }
    store.sync().unwrap();
    history.synced_all();
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs: vfs.clone(),
        acknowledged: BTreeSet::new(),
    };
    run.observe(&*store, &mut history, &[key], "with faults paused");
    let rebooted = crate::testkit::cut_power(&vfs, Crash::LoseAll, &mut Rng::new(0));
    drop(store);
    let recovered = factory(rebooted, root).unwrap();
    let mut crash = CrashReport::default();
    verify(&*recovered, &[key.kind], &mut history, &mut crash, 0);
    assert!(crash.safe(), "{crash}");
    assert_eq!(report.crash.unreadable_durable, 1, "{report}");
    assert!(!report.safe(), "{report}");
}

#[cfg(test)]
#[test]
fn read_error_does_not_remove_the_synced_deletion_floor() {
    use crate::tests::{Defect, reference_factory};

    let factory = reference_factory(Defect::ReadError);
    let vfs = Arc::new(SimVfs::new());
    let store = factory(vfs.clone(), Path::new("/world")).unwrap();
    let key = Key::chunk(0, 0);
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs,
        acknowledged: BTreeSet::new(),
    };
    let mut history = History::default();
    for value in [Some(b"old".as_slice()), None] {
        store.write(&[(key, value)]).unwrap();
        history.wrote(key, value.map(<[u8]>::to_vec));
    }
    store.sync().unwrap();
    history.synced_all();
    run.observe(&*store, &mut history, &[key], "after a read error");
    assert_eq!(run.report.crash.unreadable_durable, 1);
    store.write(&[(key, Some(b"old"))]).unwrap();
    run.check_live_read(&history, key, &store.read(key).unwrap());
    assert_eq!(report.crash.lost_durable, 1, "{report}");
    assert!(!report.safe(), "{report}");
}

#[cfg(test)]
#[test]
fn live_read_rejects_a_version_older_than_the_last_sync() {
    use crate::tests::{Defect, reference_factory};

    let vfs = Arc::new(SimVfs::new());
    let factory = reference_factory(Defect::StaleVersionOnReadFault);
    let store = factory(vfs.clone(), Path::new("/world")).unwrap();
    let key = Key::chunk(0, 0);
    let mut history = History::default();
    for version in [b"old", b"new"] {
        store.write(&[(key, Some(version))]).unwrap();
        history.wrote(key, Some(version.to_vec()));
    }
    store.sync().unwrap();
    history.synced_all();
    vfs.set_faults(FaultPlan {
        ops: Op::Read.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs,
        acknowledged: BTreeSet::new(),
    };
    let mut inst = Instance::default();
    let Outcome::Ok(got) = run.op("read", &mut inst, || store.read(key)) else {
        panic!("the broken store did not return stale bytes");
    };
    assert!(inst.faulted);
    assert_eq!(got.as_deref(), Some(b"old".as_slice()));
    run.check_live_read(&history, key, &got);
    run.observe(&*store, &mut history, &[key], "after a live read");
    assert_eq!(store.read(key).unwrap().as_deref(), Some(b"new".as_slice()));
    assert_eq!(report.crash.lost_durable, 1, "{report}");
    assert_eq!(report.crash.garbage, 0, "{report}");
}

#[cfg(test)]
#[test]
fn review_live_read_rejects_the_synced_value_after_a_read_fault() {
    use crate::tests::{Defect, reference_factory};

    let vfs = Arc::new(SimVfs::new());
    let factory = reference_factory(Defect::StaleVersionOnReadFault);
    let store = factory(vfs.clone(), Path::new("/world")).unwrap();
    let key = Key::chunk(0, 0);
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs,
        acknowledged: BTreeSet::new(),
    };
    let mut inst = Instance::default();
    let mut history = History::default();
    for value in [b"old", b"new"] {
        assert!(matches!(
            run.write(
                &*store,
                &mut history,
                &mut inst,
                vec![(key, Some(value.to_vec()))]
            ),
            Outcome::Ok(())
        ));
        if value == b"old" {
            assert!(matches!(
                run.sync(&*store, &mut history, &mut inst),
                Outcome::Ok(())
            ));
        }
    }
    run.vfs.set_faults(FaultPlan {
        ops: Op::Read.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    let Outcome::Ok(got) = run.op("read", &mut inst, || store.read(key)) else {
        panic!("the broken store did not return stale bytes");
    };
    assert_eq!(got.as_deref(), Some(b"old".as_slice()));
    run.check_live_read(&history, key, &got);
    run.observe(&*store, &mut history, &[key], "after a live read");
    assert_eq!(report.crash.garbage, 1, "{report}");
}

#[cfg(test)]
#[test]
fn failed_batch_cannot_leave_an_intermediate_value() {
    use crate::tests::{Defect, reference_factory};

    let vfs = Arc::new(SimVfs::new());
    let store =
        reference_factory(Defect::IntermediateBatchVersion)(vfs.clone(), Path::new("/world"))
            .unwrap();
    let key = Key::chunk(0, 0);
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs,
        acknowledged: BTreeSet::new(),
    };
    let mut history = History::default();
    let mut inst = Instance::default();
    store.write(&[(key, Some(b"old"))]).unwrap();
    history.wrote(key, Some(b"old".to_vec()));
    store.sync().unwrap();
    history.synced_all();
    run.vfs.set_faults(FaultPlan {
        ops: Op::SyncDir.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    assert!(matches!(
        run.write(
            &*store,
            &mut history,
            &mut inst,
            vec![
                (key, Some(b"intermediate".to_vec())),
                (key, Some(b"last".to_vec()))
            ]
        ),
        Outcome::Failed(_, true)
    ));
    assert_eq!(
        store.read(key).unwrap().as_deref(),
        Some(b"intermediate".as_slice())
    );
    eprintln!("intermediate failed batch: {report}");
    assert_eq!(report.crash.garbage, 1);
}

#[cfg(test)]
#[test]
fn read_fault_does_not_excuse_maintenance_rollback_or_recovery_after_refusal() {
    use crate::tests::{Defect, reference_factory};

    let vfs = Arc::new(SimVfs::new());
    let store = reference_factory(Defect::RollbackAfterMaintenanceRefusal)(
        vfs.clone(),
        Path::new("/world"),
    )
    .unwrap();
    let key = Key::chunk(0, 0);
    let mut report = FaultReport::default();
    let mut run = Run {
        seed: 0,
        report: &mut report,
        vfs,
        acknowledged: BTreeSet::new(),
    };
    let mut history = History::default();
    let mut inst = Instance::default();
    for value in [b"old", b"new"] {
        assert!(matches!(
            run.write(
                &*store,
                &mut history,
                &mut inst,
                vec![(key, Some(value.to_vec()))]
            ),
            Outcome::Ok(())
        ));
        if value == b"old" {
            assert!(matches!(
                run.sync(&*store, &mut history, &mut inst),
                Outcome::Ok(())
            ));
        }
    }
    run.vfs.set_faults(FaultPlan {
        ops: Op::Read.bit(),
        nth: 1,
        repeat: 1,
        ..FaultPlan::NONE
    });
    assert!(matches!(
        run.op("read", &mut inst, || store.read(key)),
        Outcome::Failed(_, true)
    ));
    run.vfs.set_faults(FaultPlan::NONE);
    inst.cleared = true;
    assert!(matches!(
        run.maintain(&*store, &mut history, &mut inst),
        Outcome::Failed(_, false)
    ));
    let kept_acknowledgment = run.acknowledged.contains(&key);
    assert!(matches!(
        run.sync(&*store, &mut history, &mut inst),
        Outcome::Ok(())
    ));
    eprintln!(
        "read fault then maintenance refusal: {report}; {:?}",
        report.crash.examples
    );
    assert!(kept_acknowledgment);
    assert_eq!(report.crash.lost_durable, 1);
    assert!(
        report
            .crash
            .examples
            .iter()
            .any(|example| example.contains("without reopening"))
    );
}

/// Drop a store without letting a panic in its `Drop` end the campaign.
fn close(store: Box<dyn RecordStore>, report: &mut FaultReport, seed: u64) {
    if catch_unwind(AssertUnwindSafe(move || drop(store))).is_err() {
        report.panics += 1;
        report.crash.note(seed, "closing panicked".into());
    }
}

/// The fault campaign over `seeds`. Deterministic per seed.
pub fn fault_check(
    factory: Factory,
    kinds: &[u8],
    seeds: std::ops::Range<u64>,
    campaign: FaultCampaign,
) -> FaultReport {
    run_campaign(factory, kinds, seeds, campaign, false)
}

/// Stress same-boot reopens on a failing disk. The contract excludes reopens
/// after failed sync and failed cleanup; this report is diagnostic, not a verdict.
pub fn fault_stress_check(
    factory: Factory,
    kinds: &[u8],
    seeds: std::ops::Range<u64>,
    campaign: FaultCampaign,
) -> FaultReport {
    run_campaign(factory, kinds, seeds, campaign, true)
}

fn run_campaign(
    factory: Factory,
    kinds: &[u8],
    seeds: std::ops::Range<u64>,
    campaign: FaultCampaign,
    reopen_under_faults: bool,
) -> FaultReport {
    let mut report = FaultReport::default();
    let root = Path::new("/world");
    for seed in seeds {
        report.crash.runs += 1;
        let mut rng = Rng::new(seed ^ 0xFA17_5EED);
        let mut run = Run {
            seed,
            report: &mut report,
            vfs: Arc::new(SimVfs::new()),
            acknowledged: BTreeSet::new(),
        };
        let mut history = History::default();
        let mut inst = Instance::default();
        let Some(opened) = run.open(factory, root, &mut inst) else {
            run.report.crash.unrecoverable += 1;
            continue;
        };
        let mut store = Some(opened);
        let key_of = |rng: &mut Rng| {
            Key::new(
                kinds[rng.below(kinds.len() as u64) as usize],
                rng.below(40) as i32 - 4,
                rng.below(3) as i32,
            )
        };
        let mut version = 0u32;
        let mut refusing_run = false;
        'run: for _round in 0..3 {
            let steps = 30 + rng.below(70);
            let plan = draw_plan(&mut rng, &campaign, run.vfs.used_bytes());
            let arm_at = rng.below(steps / 2);
            let clear_at = arm_at + 1 + rng.below(40);
            if campaign.power_loss_inside && rng.chance(40) {
                run.vfs.lose_power_after(1 + rng.below(800));
            }
            'steps: for step in 0..steps {
                if let Some(plan) = plan {
                    if step == arm_at {
                        if trace() {
                            eprintln!("seed {seed} step {step}: faults {plan:?}");
                        }
                        run.vfs.set_faults(plan);
                    }
                    if step == clear_at {
                        if trace() {
                            eprintln!("seed {seed} step {step}: faults stop");
                        }
                        run.vfs.set_faults(FaultPlan::NONE);
                        inst.cleared = true;
                    }
                }
                let all_keys = |h: &History| h.versions.keys().copied().collect::<Vec<_>>();
                match rng.below(100) {
                    0..=59 => {
                        let count = 1 + rng.below(24) as usize;
                        let mut values = Vec::with_capacity(count);
                        for _ in 0..count {
                            let key = key_of(&mut rng);
                            version += 1;
                            let value = (!rng.chance(8)).then(|| {
                                let len = match rng.below(10) {
                                    0 => 17 + rng.below(200) as usize,
                                    1 => 20_000 + rng.below(60_000) as usize,
                                    _ => 500 + rng.below(9000) as usize,
                                };
                                record(key, version, len)
                            });
                            values.push((key, value));
                        }
                        match run.write(store.as_deref().unwrap(), &mut history, &mut inst, values)
                        {
                            Outcome::Ok(()) | Outcome::Failed(..) => {}
                            Outcome::Panicked => break 'run,
                            Outcome::PowerLost => break 'steps,
                        }
                    }
                    60..=74 => match run.sync(store.as_deref().unwrap(), &mut history, &mut inst) {
                        Outcome::Ok(()) | Outcome::Failed(..) => {}
                        Outcome::Panicked => break 'run,
                        Outcome::PowerLost => break 'steps,
                    },
                    75..=82 => {
                        match run.maintain(store.as_deref().unwrap(), &mut history, &mut inst) {
                            Outcome::Ok(_) | Outcome::Failed(..) => {}
                            Outcome::Panicked => break 'run,
                            Outcome::PowerLost => break 'steps,
                        }
                    }
                    83..=93 => {
                        let store = store.as_deref().unwrap();
                        // Reads with faults live: an error is allowed, wrong bytes are not.
                        let keys = all_keys(&history);
                        for _ in 0..4 {
                            if keys.is_empty() {
                                break;
                            }
                            let key = keys[rng.below(keys.len() as u64) as usize];
                            match run.op("read", &mut inst, || store.read(key)) {
                                Outcome::Ok(got) => {
                                    run.check_live_read(&history, key, &got);
                                    run.observe(store, &mut history, &[key], "after a live read");
                                }
                                Outcome::Failed(..) => {}
                                Outcome::Panicked => break 'run,
                                Outcome::PowerLost => break 'steps,
                            }
                        }
                    }
                    _ => {
                        let faults_live = plan.is_some() && step >= arm_at && step < clear_at;
                        if !campaign.reopen
                            || (!reopen_under_faults
                                && (faults_live || run.vfs.has_unresolved_names(root)))
                        {
                            continue;
                        }
                        // A close and reopen in the same boot. Nothing is synced by it.
                        run.report.reopens += 1;
                        run.report.reopens_under_faults += u64::from(faults_live);
                        if faults_live {
                            run.acknowledged.clear();
                        }
                        close(store.take().unwrap(), run.report, seed);
                        if run.vfs.power_lost() {
                            match recover(
                                &mut run,
                                factory,
                                root,
                                &campaign,
                                kinds,
                                &mut rng,
                                &mut history,
                                None,
                            ) {
                                Some(s) => {
                                    store = Some(s);
                                    inst = Instance::default();
                                    continue 'steps;
                                }
                                None => break 'run,
                            }
                        }
                        let mut fresh = Instance {
                            cleared: inst.cleared,
                            ..Instance::default()
                        };
                        store = Some(match run.open(factory, root, &mut fresh) {
                            Some(s) => s,
                            None => {
                                if run.vfs.power_lost() {
                                    match recover(
                                        &mut run,
                                        factory,
                                        root,
                                        &campaign,
                                        kinds,
                                        &mut rng,
                                        &mut history,
                                        None,
                                    ) {
                                        Some(s) => {
                                            inst = Instance::default();
                                            store = Some(s);
                                            continue 'steps;
                                        }
                                        None => break 'run,
                                    }
                                }
                                run.report.crash.unrecoverable += 1;
                                break 'run;
                            }
                        });
                        refusing_run |= inst.refused;
                        inst = Instance {
                            faulted: fresh.faulted,
                            cleared: fresh.cleared,
                            ..Instance::default()
                        };
                        let keys = all_keys(&history);
                        run.observe(
                            store.as_deref().unwrap(),
                            &mut history,
                            &keys,
                            "after a reopen in the same boot",
                        );
                    }
                }
            }
            refusing_run |= inst.refused;
            // Power loss.
            store = recover(
                &mut run,
                factory,
                root,
                &campaign,
                kinds,
                &mut rng,
                &mut history,
                store.take(),
            );
            if store.is_none() {
                break 'run;
            }
            inst = Instance::default();
        }
        if let Some(store) = store {
            close(store, run.report, seed);
        }
        run.report.injected += run.vfs.faults_injected();
        if refusing_run {
            report.refusing_runs += 1;
        }
    }
    report
}

/// The power goes: the filesystem a crash leaves, the store opened on it (through
/// faults, when the campaign says so), and everything it returns checked.
#[allow(clippy::too_many_arguments)]
fn recover(
    run: &mut Run<'_>,
    factory: Factory,
    root: &Path,
    campaign: &FaultCampaign,
    kinds: &[u8],
    rng: &mut Rng,
    history: &mut History,
    previous: Option<Box<dyn RecordStore>>,
) -> Option<Box<dyn RecordStore>> {
    run.report.crash.crashes += 1;
    run.acknowledged.clear();
    run.report.injected += run.vfs.faults_injected();
    if trace() {
        eprintln!("seed {}: power lost", run.seed);
    }
    run.vfs = crate::testkit::cut_power(&run.vfs, campaign.how, rng);
    if let Some(store) = previous {
        close(store, run.report, run.seed);
    }
    let mut inst = Instance::default();
    if campaign.faults_in_recovery && rng.chance(50) {
        run.vfs.set_faults(draw_recovery_plan(rng, campaign));
    }
    let store = run.open(factory, root, &mut inst);
    run.vfs.set_faults(FaultPlan::NONE);
    let Some(store) = store else {
        if !run
            .report
            .crash
            .examples
            .iter()
            .any(|e| e.starts_with(&format!("seed {}:", run.seed)))
        {
            run.report
                .crash
                .note(run.seed, "the store did not open after a crash".into());
        }
        run.report.crash.unrecoverable += 1;
        return None;
    };
    // Judged as opened: when the open went through faults, this is the store a server
    // would go on with.
    if catch_unwind(AssertUnwindSafe(|| {
        verify(&*store, kinds, history, &mut run.report.crash, run.seed)
    }))
    .is_err()
    {
        run.report.panics += 1;
        run.report
            .crash
            .note(run.seed, "a read panicked after a crash".into());
        close(store, run.report, run.seed);
        return None;
    }
    Some(store)
}

#[cfg(test)]
#[test]
fn review_fault_recovery_checks_listings_for_an_unwritten_kind() {
    use crate::{
        KIND_CHUNK, KIND_ENTITIES,
        tests::{Defect, reference_factory},
    };

    for (defect, garbage) in [(Defect::None, 0), (Defect::PhantomEntity, 1)] {
        let factory = reference_factory(defect);
        let root = Path::new("/world");
        let vfs = Arc::new(SimVfs::new());
        let store = factory(vfs.clone(), root).unwrap();
        let mut report = FaultReport::default();
        let mut run = Run {
            seed: 0,
            report: &mut report,
            vfs,
            acknowledged: BTreeSet::new(),
        };
        let store = recover(
            &mut run,
            &factory,
            root,
            &FaultCampaign::FAULTS_ONLY,
            &[KIND_CHUNK, KIND_ENTITIES],
            &mut Rng::new(0),
            &mut History::default(),
            Some(store),
        );
        assert!(store.is_some());
        assert_eq!(report.crash.garbage, garbage, "{report}");
    }
}
