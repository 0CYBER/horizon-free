use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
};

use crate::{
    KIND_CHUNK, KIND_ENTITIES, Key, RecordStore, StoreStats, Write,
    faultkit::{FaultCampaign, fault_check},
    sim::Crash,
    testkit::{CrashPlan, conformance, crash_check},
    vfs::{VFile, Vfs, read_exact_at},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Defect {
    None,
    SyncOnlyOnDrop,
    WrongBytesOnReadFault,
    StaleVersionOnReadFault,
    ReadError,
    ErrorOnLiveDeletion,
    RollbackWriteOnSyncAfterFault,
    RollbackOnWriteFault,
    LoseWritesAfterWriteFault,
    IntermediateBatchVersion,
    RollbackAfterMaintenanceRefusal,
    PublishFailedWriteOnSync,
    LoseUnsyncedOnReopen,
    PanicOnRecoveredDrop,
    PanicOnConcurrentWrite,
    UnreadableRecord,
    RejectCleanup,
    RejectHealthyWrite,
    StaleAfterCleanSync,
    PhantomEntity,
}

struct ReferenceStore {
    vfs: Arc<dyn Vfs>,
    root: PathBuf,
    boot: Arc<ReferenceBoot>,
    defect: Defect,
    recovered: bool,
    probe: Option<Arc<dyn VFile>>,
    sync_failed: Mutex<bool>,
}

/// The reference store's cache survives a handle reopen, but not a drive reboot.
#[derive(Default)]
struct ReferenceBoot {
    records: RwLock<BTreeMap<Key, Vec<u8>>>,
    dirty: Mutex<BTreeSet<Key>>,
    previous: RwLock<BTreeMap<Key, Vec<u8>>>,
    failed_batch: Mutex<BTreeMap<Key, Option<Vec<u8>>>>,
}

impl ReferenceBoot {
    fn load(vfs: &dyn Vfs, root: &Path) -> io::Result<Self> {
        let mut records = BTreeMap::new();
        for path in vfs.list(root)? {
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if path.extension().and_then(|ext| ext.to_str()) != Some("rec") {
                continue;
            }
            let mut parts = stem.split('_');
            let (Some(kind), Some(x), Some(z), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let invalid = |_| io::Error::from(io::ErrorKind::InvalidData);
            let key = Key::new(
                kind.parse().map_err(invalid)?,
                x.parse().map_err(invalid)?,
                z.parse().map_err(invalid)?,
            );
            let file = vfs.open(&path, false)?;
            let mut bytes = vec![0; file.len()? as usize];
            read_exact_at(&*file, &mut bytes, 0)?;
            match bytes.pop() {
                Some(0) => {}
                Some(1) => {
                    records.insert(key, bytes);
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Ok(Self {
            records: RwLock::new(records),
            dirty: Mutex::default(),
            previous: RwLock::default(),
            failed_batch: Mutex::default(),
        })
    }
}

pub(crate) fn reference_factory(
    defect: Defect,
) -> impl Fn(Arc<dyn Vfs>, &Path) -> io::Result<Box<dyn RecordStore>> {
    let cache = Mutex::new(None::<(Weak<dyn Vfs>, Arc<ReferenceBoot>)>);
    move |vfs, root| {
        vfs.create_dir_all_durable(root)?;
        let probe = if matches!(
            defect,
            Defect::WrongBytesOnReadFault
                | Defect::StaleVersionOnReadFault
                | Defect::ReadError
                | Defect::RollbackAfterMaintenanceRefusal
        ) {
            Some(vfs.open(&root.join("read-probe"), true)?)
        } else {
            None
        };
        let mut cache = cache.lock().unwrap();
        let drive = Arc::downgrade(&vfs);
        let recovered = cache
            .as_ref()
            .is_some_and(|(cached, _)| !drive.ptr_eq(cached));
        let boot = match &*cache {
            Some((cached, boot))
                if drive.ptr_eq(cached) && defect != Defect::LoseUnsyncedOnReopen =>
            {
                boot.clone()
            }
            _ => {
                let boot = Arc::new(ReferenceBoot::load(&*vfs, root)?);
                *cache = Some((drive, boot.clone()));
                boot
            }
        };
        Ok(Box::new(ReferenceStore {
            vfs,
            root: root.to_owned(),
            boot,
            defect,
            recovered,
            probe,
            sync_failed: Mutex::default(),
        }))
    }
}

impl RecordStore for ReferenceStore {
    fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>> {
        let mut value = self.boot.records.read().unwrap().get(&key).cloned();
        if matches!(
            self.defect,
            Defect::UnreadableRecord | Defect::RejectCleanup
        ) && value.is_some()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.defect == Defect::ErrorOnLiveDeletion && !self.recovered && value.is_none() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if matches!(
            self.defect,
            Defect::ReadError | Defect::RollbackAfterMaintenanceRefusal
        ) {
            self.probe.as_ref().unwrap().read_at(&mut [0], 0)?;
            return value.map(Some).ok_or_else(|| io::ErrorKind::Other.into());
        }
        if value.is_some()
            && let Some(probe) = &self.probe
            && probe.read_at(&mut [0], 0).is_err()
        {
            if self.defect == Defect::StaleVersionOnReadFault {
                if let Some(previous) = self.boot.previous.read().unwrap().get(&key) {
                    return Ok(Some(previous.clone()));
                }
            } else if let Some(byte) = value.as_mut().and_then(|bytes| bytes.last_mut()) {
                *byte ^= 1;
            }
        }
        Ok(value)
    }

    fn write(&self, batch: &[Write<'_>]) -> io::Result<()> {
        assert!(
            self.defect != Defect::PanicOnConcurrentWrite
                || !batch.iter().any(|(key, value)| {
                    key.z == 200 && value.is_some_and(|bytes| bytes[9..13] != [0; 4])
                }),
            "injected concurrent writer panic"
        );
        if self.defect == Defect::RejectCleanup && batch.iter().any(|(_, value)| value.is_none()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if self.defect == Defect::RejectHealthyWrite && batch.iter().any(|(key, _)| key.x == 0) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut dirty = self.boot.dirty.lock().unwrap();
        let mut records = self.boot.records.write().unwrap();
        if matches!(
            self.defect,
            Defect::RollbackOnWriteFault
                | Defect::LoseWritesAfterWriteFault
                | Defect::PublishFailedWriteOnSync
        ) && let Err(error) = self.vfs.sync_dir(&self.root)
        {
            if self.defect == Defect::RollbackOnWriteFault {
                let disk = ReferenceBoot::load(&*self.vfs, &self.root)?;
                *records = disk.records.into_inner().unwrap();
            }
            if self.defect == Defect::PublishFailedWriteOnSync {
                self.boot.failed_batch.lock().unwrap().extend(
                    batch
                        .iter()
                        .map(|&(key, value)| (key, value.map(<[u8]>::to_vec))),
                );
            }
            dirty.clear();
            return Err(error);
        }
        for &(key, value) in batch {
            if self.defect == Defect::StaleVersionOnReadFault
                && let Some(previous) = records.get(&key)
            {
                self.boot
                    .previous
                    .write()
                    .unwrap()
                    .insert(key, previous.clone());
            }
            if let Some(value) = value {
                records.insert(key, value.to_vec());
            } else {
                records.remove(&key);
            }
            dirty.insert(key);
            if self.defect == Defect::IntermediateBatchVersion && batch.len() > 1 {
                self.vfs.sync_dir(&self.root)?;
            }
        }
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        if self.defect == Defect::StaleAfterCleanSync {
            let previous = ReferenceBoot::load(&*self.vfs, &self.root)?
                .records
                .into_inner()
                .unwrap();
            self.flush()?;
            if !previous.is_empty() {
                *self.boot.records.write().unwrap() = previous;
            }
            return Ok(());
        }
        if self.defect == Defect::SyncOnlyOnDrop {
            return Ok(());
        }
        if self.defect == Defect::PublishFailedWriteOnSync {
            let batch = std::mem::take(&mut *self.boot.failed_batch.lock().unwrap());
            if !batch.is_empty() {
                self.write(
                    &batch
                        .iter()
                        .map(|(&key, value)| (key, value.as_deref()))
                        .collect::<Vec<_>>(),
                )?;
            }
        }
        if !matches!(
            self.defect,
            Defect::RollbackWriteOnSyncAfterFault | Defect::RollbackAfterMaintenanceRefusal
        ) {
            return self.flush();
        }
        let mut sync_failed = self.sync_failed.lock().unwrap();
        if *sync_failed {
            let mut dirty = self.boot.dirty.lock().unwrap();
            if !dirty.is_empty() {
                let disk = ReferenceBoot::load(&*self.vfs, &self.root)?;
                *self.boot.records.write().unwrap() = disk.records.into_inner().unwrap();
                dirty.clear();
                *sync_failed = false;
            }
        }
        let result = self.flush();
        *sync_failed |= result.is_err();
        result
    }

    fn keys(&self, kind: u8) -> io::Result<Vec<Key>> {
        if self.defect == Defect::PhantomEntity && self.recovered && kind == KIND_ENTITIES {
            return Ok(vec![Key::new(KIND_ENTITIES, 0, 0)]);
        }
        Ok(self
            .boot
            .records
            .read()
            .unwrap()
            .keys()
            .filter(|key| key.kind == kind)
            .copied()
            .collect())
    }

    fn maintain(&self, _budget_bytes: u64) -> io::Result<u64> {
        if self.defect == Defect::RollbackAfterMaintenanceRefusal {
            *self.sync_failed.lock().unwrap() = true;
            return Err(io::Error::other("maintenance refuses on a healthy disk"));
        }
        Ok(0)
    }

    fn stats(&self) -> io::Result<StoreStats> {
        let records = self.boot.records.read().unwrap();
        let mut file_bytes = 0;
        for path in self.vfs.list(&self.root)? {
            file_bytes += self.vfs.open(&path, false)?.len()?;
        }
        Ok(StoreStats {
            records: records.len() as u64,
            live_bytes: records.values().map(|value| value.len() as u64).sum(),
            file_bytes,
        })
    }
}

#[test]
fn conformance_joins_readers_after_a_writer_panic() {
    let broken = reference_factory(Defect::PanicOnConcurrentWrite);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        conformance(&broken, &[KIND_CHUNK])
    }));
    let panic = result.unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"injected concurrent writer panic")
    );
}

impl ReferenceStore {
    fn flush(&self) -> io::Result<()> {
        let mut dirty = self.boot.dirty.lock().unwrap();
        let records = self.boot.records.read().unwrap();
        let staging = self.root.join("staging.tmp");
        for key in &*dirty {
            let path = self
                .root
                .join(format!("{}_{}_{}.rec", key.kind, key.x, key.z));
            if self.vfs.exists(&staging) {
                self.vfs.remove(&staging)?;
            }
            let mut bytes = records.get(key).cloned().unwrap_or_default();
            bytes.push(u8::from(records.contains_key(key)));
            let file = self.vfs.open(&staging, true)?;
            file.write_at(&bytes, 0)?;
            file.sync()?;
            self.vfs.rename(&staging, &path)?;
        }
        self.vfs.sync_dir(&self.root)?;
        dirty.clear();
        Ok(())
    }
}

impl Drop for ReferenceStore {
    fn drop(&mut self) {
        assert!(
            self.defect != Defect::PanicOnRecoveredDrop || !self.recovered,
            "broken destructor"
        );
        if self.defect == Defect::SyncOnlyOnDrop {
            let _ = self.flush();
        }
    }
}

fn fault_free_campaign() -> FaultCampaign {
    FaultCampaign {
        how: Crash::LoseAll,
        space: false,
        errors: false,
        lost_syncs: false,
        ..FaultCampaign::FAULTS_ONLY
    }
}

#[test]
fn review_fault_campaign_reports_a_panic_dropping_the_last_recovered_handle() {
    let broken = reference_factory(Defect::PanicOnRecoveredDrop);
    let report = fault_check(&broken, &[KIND_CHUNK], 0..1, fault_free_campaign());
    assert_eq!(report.crash.crashes, 3);
    assert_eq!(report.panics, 3);
}

#[test]
fn review_fault_campaign_rejects_rollback_at_a_healthy_same_boot_reopen() {
    let broken = reference_factory(Defect::LoseUnsyncedOnReopen);
    let campaign = FaultCampaign {
        reopen: true,
        ..fault_free_campaign()
    };
    let report = fault_check(&broken, &[KIND_CHUNK], 0..1, campaign);
    assert!(
        report
            .crash
            .examples
            .iter()
            .any(|example| example.contains("after a reopen in the same boot")),
        "{report}: {:?}",
        report.crash.examples
    );
}

#[test]
fn review_crash_campaign_rejects_rollback_at_a_same_boot_reopen() {
    let broken = reference_factory(Defect::LoseUnsyncedOnReopen);
    let plan = CrashPlan {
        how: Crash::LoseAll,
        mid_operation: false,
        cut_recovery: false,
        ..CrashPlan::HARSH
    };
    let report = crash_check(&broken, &[KIND_CHUNK], 0..1, plan);
    assert!(
        report
            .examples
            .iter()
            .any(|example| example.contains("after a reopen in the same boot")),
        "{report}: {:?}",
        report.examples
    );
}

#[test]
fn fault_campaign_cuts_power_before_drop() {
    let broken = reference_factory(Defect::SyncOnlyOnDrop);
    let campaign = FaultCampaign {
        how: Crash::LoseAll,
        space: false,
        errors: false,
        lost_syncs: false,
        ..FaultCampaign::FAULTS_ONLY
    };
    let report = fault_check(&broken, &[KIND_CHUNK], 0..4, campaign);
    eprintln!("sync only on Drop: {report}");
    assert!(!report.safe() && report.crash.lost_durable > 0, "{report}");
}

#[test]
#[ignore = "daily"]
fn fault_campaign_detects_wrong_record_bytes() {
    let good = reference_factory(Defect::None);
    let broken = reference_factory(Defect::WrongBytesOnReadFault);
    let kinds = [KIND_CHUNK, KIND_ENTITIES];
    let campaign = FaultCampaign::FAULTS_ONLY;
    let report = fault_check(&good, &kinds, 0..8, campaign);
    assert!(
        report.safe() && report.injected > 0,
        "{report}: {:?}",
        report.crash.examples
    );
    let report = fault_check(&broken, &kinds, 0..32, campaign);
    eprintln!("wrong bytes: {report}");
    assert!(!report.safe() && report.crash.garbage > 0, "{report}");
}
