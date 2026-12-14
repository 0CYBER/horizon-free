use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
};

use crate::{
    KIND_CHUNK, KIND_ENTITIES, Key, RecordStore, StoreStats, Write,
    sim::Crash,
    testkit::{CrashPlan, conformance, crash_check, record},
    vfs::{Vfs, read_exact_at},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Defect {
    None,
    SyncOnlyOnDrop,
    SyncImmediateParent,
    ListPhantomAfterCrash,
    ReadPhantomAfterCrash,
    UnwrittenConcurrentVersion,
    StaleConcurrentVersion,
    OmitListedAfterCrash,
    PhantomListedDeletion,
    NonAtomicRecovery,
    PersistShadowedPut,
    ErrorOnRecoveredDeletion,
}

struct ReferenceStore {
    vfs: Arc<dyn Vfs>,
    root: PathBuf,
    boot: Arc<ReferenceBoot>,
    defect: Defect,
    recovered: bool,
}

/// The reference store's cache survives a handle reopen, but not a drive reboot.
#[derive(Default)]
struct ReferenceBoot {
    records: RwLock<BTreeMap<Key, Vec<u8>>>,
    dirty: Mutex<BTreeSet<Key>>,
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
        })
    }
}

fn reference_factory(
    defect: Defect,
) -> impl Fn(Arc<dyn Vfs>, &Path) -> io::Result<Box<dyn RecordStore>> {
    let cache = Mutex::new(None::<(Weak<dyn Vfs>, Arc<ReferenceBoot>)>);
    move |vfs, root| {
        if defect == Defect::SyncImmediateParent {
            vfs.create_dir_all(root)?;
            vfs.sync_dir(root.parent().unwrap())?;
        } else {
            vfs.create_dir_all_durable(root)?;
        }
        let mut cache = cache.lock().unwrap();
        let drive = Arc::downgrade(&vfs);
        let recovered = cache
            .as_ref()
            .is_some_and(|(cached, _)| !drive.ptr_eq(cached));
        let boot = match &*cache {
            Some((cached, boot)) if drive.ptr_eq(cached) => boot.clone(),
            _ => {
                if recovered
                    && defect == Defect::NonAtomicRecovery
                    && let Some(path) = vfs
                        .list(root)?
                        .into_iter()
                        .find(|path| path.extension().is_some_and(|ext| ext == "rec"))
                {
                    let file = vfs.open(&path, false)?;
                    let end = file.len()? - 1;
                    let mut marker = [0];
                    read_exact_at(&*file, &mut marker, end)?;
                    file.write_at(&[0], end)?;
                    file.sync()?;
                    file.write_at(&marker, end)?;
                    file.sync()?;
                }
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
        }))
    }
}

impl RecordStore for ReferenceStore {
    fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>> {
        if self.defect == Defect::StaleConcurrentVersion
            && key.kind == KIND_CHUNK
            && key.z == 200
            && (200..264).contains(&key.x)
        {
            return Ok(Some(record(key, 0, 3000)));
        }
        if (self.defect == Defect::ReadPhantomAfterCrash
            && self.recovered
            && key == Key::new(KIND_CHUNK, 0, 3))
            || (self.defect == Defect::UnwrittenConcurrentVersion
                && key.kind == KIND_CHUNK
                && key.z == 200
                && (200..264).contains(&key.x))
        {
            return Ok(Some(record(key, u32::MAX, 3000)));
        }
        let value = self.boot.records.read().unwrap().get(&key).cloned();
        if self.defect == Defect::ErrorOnRecoveredDeletion && self.recovered && value.is_none() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    }

    fn write(&self, batch: &[Write<'_>]) -> io::Result<()> {
        if self.defect == Defect::PersistShadowedPut
            && let [first, last] = batch
        {
            self.write(std::slice::from_ref(first))?;
            self.sync()?;
            self.vfs.sync_dir(&self.root)?;
            return self.write(std::slice::from_ref(last));
        }
        let mut dirty = self.boot.dirty.lock().unwrap();
        let mut records = self.boot.records.write().unwrap();
        for &(key, value) in batch {
            if let Some(value) = value {
                records.insert(key, value.to_vec());
            } else {
                records.remove(&key);
            }
            dirty.insert(key);
        }
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        if self.defect == Defect::SyncOnlyOnDrop {
            return Ok(());
        }
        self.flush()
    }

    fn keys(&self, kind: u8) -> io::Result<Vec<Key>> {
        if self.recovered && self.defect == Defect::OmitListedAfterCrash {
            return Ok(Vec::new());
        }
        let mut keys: Vec<_> = self
            .boot
            .records
            .read()
            .unwrap()
            .keys()
            .filter(|key| key.kind == kind)
            .copied()
            .collect();
        if self.defect == Defect::ListPhantomAfterCrash && self.recovered && kind == KIND_ENTITIES {
            keys.push(Key::new(kind, 0, 64));
        }
        if self.recovered && self.defect == Defect::PhantomListedDeletion {
            keys.extend(self.vfs.list(&self.root)?.into_iter().filter_map(|path| {
                let (record_kind, rest) = path.file_stem()?.to_str()?.split_once('_')?;
                let (chunk_x, chunk_z) = rest.split_once('_')?;
                let key = Key::new(
                    record_kind.parse().ok()?,
                    chunk_x.parse().ok()?,
                    chunk_z.parse().ok()?,
                );
                (key.kind == kind && !self.boot.records.read().unwrap().contains_key(&key))
                    .then_some(key)
            }));
        }
        Ok(keys)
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
fn round_one_crash_oracle_rejects_shadowed_completed_put() {
    use crate::{
        sim::{Rng, SimVfs},
        testkit::{CrashReport, History, cut_power, verify},
    };

    for completed in [false, true] {
        let factory = reference_factory(Defect::PersistShadowedPut);
        let vfs = Arc::new(SimVfs::new());
        let root = Path::new("/w");
        let store = factory(vfs.clone(), root).unwrap();
        let key = Key::chunk(0, 0);
        let value = record(key, 1, 100);
        if !completed {
            vfs.lose_power_after(5);
        }
        let written = store.write(&[(key, Some(&value)), (key, None)]);
        assert_eq!(written.is_ok(), completed);
        if completed {
            assert_eq!(store.read(key).unwrap(), None);
        } else {
            assert!(vfs.power_lost());
        }
        let reboot = cut_power(&vfs, Crash::LoseAll, &mut Rng::new(0));
        drop(store);
        let store = factory(reboot, root).unwrap();
        let mut history = History::default();
        history.wrote_batch(vec![(key, Some(value)), (key, None)], completed);
        let mut report = CrashReport::default();
        verify(&*store, &[KIND_CHUNK], &mut history, &mut report, 0);
        assert_eq!(report.safe(), !completed, "{report}");
    }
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
        if self.defect == Defect::SyncOnlyOnDrop {
            let _ = self.flush();
        }
    }
}

#[test]
fn round_two_crash_oracle_rejects_an_unreadable_synced_delete() {
    use crate::{
        sim::{Rng, SimVfs},
        testkit::{CrashReport, History, cut_power, verify},
    };

    for later_put in [false, true] {
        let factory = reference_factory(Defect::ErrorOnRecoveredDeletion);
        let disk = Arc::new(SimVfs::new());
        let root = Path::new("/w");
        let store = factory(disk.clone(), root).unwrap();
        let key = Key::chunk(0, 0);
        let value = b"record";
        let mut history = History::default();
        store.write(&[(key, Some(value))]).unwrap();
        history.wrote(key, Some(value.to_vec()));
        store.write(&[(key, None)]).unwrap();
        history.wrote(key, None);
        store.sync().unwrap();
        history.synced_all();
        if later_put {
            store.write(&[(key, Some(value))]).unwrap();
            history.wrote(key, Some(value.to_vec()));
        }
        let disk = cut_power(&disk, Crash::LoseAll, &mut Rng::new(0));
        drop(store);
        let store = factory(disk, root).unwrap();
        let mut report = CrashReport::default();
        verify(&*store, &[KIND_CHUNK], &mut history, &mut report, 0);
        assert_eq!(report.safe(), later_put, "{report}");
    }
}

#[test]
fn crash_campaign_detects_lost_synced_records() {
    let good = reference_factory(Defect::None);
    let broken = reference_factory(Defect::SyncOnlyOnDrop);
    let kinds = [KIND_CHUNK, KIND_ENTITIES];
    conformance(&good, &kinds).unwrap();
    let plan = CrashPlan {
        how: Crash::LoseAll,
        mid_operation: false,
        ..CrashPlan::HARSH
    };
    let report = crash_check(&good, &kinds, 0..4, plan);
    assert!(
        report.safe() && report.crashes > 0,
        "{report}: {:?}",
        report.examples
    );
    let report = crash_check(&broken, &kinds, 0..4, plan);
    eprintln!("sync only on Drop: {report}");
    assert!(!report.safe() && report.lost_durable > 0, "{report}");
}

#[test]
fn crash_campaign_detects_phantom_records() {
    let plan = CrashPlan {
        how: Crash::LoseAll,
        mid_operation: false,
        cut_recovery: false,
        ..CrashPlan::HARSH
    };
    for (defect, expected) in [
        (Defect::ListPhantomAfterCrash, "listed unexpected key"),
        (
            Defect::ReadPhantomAfterCrash,
            "recovered a never-written slot",
        ),
    ] {
        let report = crash_check(
            &reference_factory(defect),
            &[KIND_CHUNK, KIND_ENTITIES],
            0..1,
            plan,
        );
        eprintln!("phantom records: {report}; {:?}", report.examples);
        assert!(!report.safe() && report.garbage == report.crashes && report.crashes > 0);
        assert!(
            report
                .examples
                .iter()
                .any(|example| example.contains(expected))
        );
    }
}

#[test]
fn crash_campaign_detects_unsynced_ancestor() {
    let plan = CrashPlan {
        how: Crash::LoseAll,
        mid_operation: false,
        sync_each_write: true,
        cut_recovery: false,
    };
    let report = crash_check(
        &reference_factory(Defect::SyncImmediateParent),
        &[KIND_CHUNK],
        0..1,
        plan,
    );
    eprintln!(
        "sync only immediate parent: {report}; {:?}",
        report.examples
    );
    assert!(!report.safe() && report.lost_durable > 0, "{report}");
}

#[test]
fn conformance_detects_unwritten_concurrent_version() {
    let error = conformance(
        &reference_factory(Defect::UnwrittenConcurrentVersion),
        &[KIND_CHUNK],
    )
    .unwrap_err();
    eprintln!("unwritten concurrent version: {error}");
    assert!(
        error.contains("a reader got bytes never submitted for this key"),
        "{error}"
    );
}

#[test]
fn crash_campaign_matches_listing_to_readback() {
    for defect in [Defect::OmitListedAfterCrash, Defect::PhantomListedDeletion] {
        let report = crash_check(
            &reference_factory(defect),
            &[KIND_CHUNK],
            0..4,
            CrashPlan {
                how: Crash::LoseAll,
                mid_operation: false,
                cut_recovery: false,
                ..CrashPlan::HARSH
            },
        );
        eprintln!("listing/read mismatch: {report}");
        assert!(
            report
                .examples
                .iter()
                .any(|example| example.contains("keys disagrees with read")),
            "{report}: {:?}",
            report.examples
        );
    }
}

#[test]
fn conformance_rejects_reads_stuck_on_a_seed_version() {
    let error = conformance(
        &reference_factory(Defect::StaleConcurrentVersion),
        &[KIND_CHUNK],
    )
    .unwrap_err();
    eprintln!("stale concurrent read: {error}");
    assert!(
        error.contains("older than a completed write") || error.contains("after concurrent writes"),
        "{error}"
    );
}

#[test]
#[ignore = "daily"]
fn a_second_cut_detects_non_atomic_recovery() {
    let plan = CrashPlan {
        how: Crash::LoseAll,
        sync_each_write: true,
        mid_operation: false,
        cut_recovery: false,
    };
    let before = crash_check(
        &reference_factory(Defect::NonAtomicRecovery),
        &[KIND_CHUNK],
        0..16,
        plan,
    );
    assert!(before.safe(), "{before}: {:?}", before.examples);
    let after = crash_check(
        &reference_factory(Defect::NonAtomicRecovery),
        &[KIND_CHUNK],
        0..16,
        CrashPlan {
            cut_recovery: true,
            ..plan
        },
    );
    eprintln!("non-atomic recovery: before {before}; after {after}");
    assert!(
        after.recovery_cuts > 0 && after.lost_durable > 0,
        "{after}: {:?}",
        after.examples
    );
}
