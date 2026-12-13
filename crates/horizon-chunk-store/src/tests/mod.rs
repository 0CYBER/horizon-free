mod crash_controls;
mod fault_controls;

pub(crate) use fault_controls::{Defect, reference_factory};

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::vfs::{RealVfs, SyncMode, VFile, Vfs, WriteClass, read_exact_at};

#[test]
fn concurrent_durable_mkdir_waits_for_parent_sync() -> io::Result<()> {
    use std::{sync::mpsc, thread, time::Duration};

    use crate::vfs::DIRECTORY_CREATE_CONTENTION;

    struct PausedSync {
        vfs: RealVfs,
        pause_dir: PathBuf,
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Vfs for PausedSync {
        fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>> {
            self.vfs.open(path, create)
        }
        fn exists(&self, path: &Path) -> bool {
            self.vfs.exists(path)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.vfs.remove(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.vfs.rename(from, to)
        }
        fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
            self.vfs.list(dir)
        }
        fn create_dir_all(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
            self.vfs.create_dir_all(dir)
        }
        fn sync_dir_entry(&self, name: &Path, created: bool) -> io::Result<()> {
            if name.parent() == Some(self.pause_dir.as_path()) {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            self.vfs.sync_dir_entry(name, created)
        }
        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            self.vfs.sync_dir(dir)
        }
    }

    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("world");
    let (entered, in_sync) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let (observed, observation) = mpsc::channel();
    thread::scope(|scope| {
        let creator = scope.spawn(move || {
            PausedSync {
                vfs: RealVfs::new(SyncMode::Full),
                pause_dir: dir.parent().unwrap().to_owned(),
                entered,
                release: Mutex::new(release),
            }
            .create_dir_all_durable(dir)
        });
        in_sync.recv().unwrap();
        let second = scope.spawn(move || {
            DIRECTORY_CREATE_CONTENTION.set(Some(observed.clone()));
            let result = RealVfs::new(SyncMode::Full).create_dir_all_durable(dir);
            observed.send(false).unwrap();
            result
        });
        let blocked = observation.recv_timeout(Duration::from_secs(5));
        resume.send(()).unwrap();
        creator.join().unwrap()?;
        let result = second.join().unwrap();
        assert_eq!(
            blocked,
            Ok(true),
            "the second mkdir did not wait for the parent sync"
        );
        result?;
        assert!(dir.is_dir());
        Ok(())
    })
}

#[test]
fn real_vfs_reads_and_writes_at_offsets() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let vfs = RealVfs::new(SyncMode::Full);
    let path = root.path().join("record");
    let file = vfs.open(&path, true)?;
    assert!(file.is_empty()?);
    file.write_classified(b"abc\0\0", 5, WriteClass::SectorPayload, 2)?;
    file.write_at(b"de", 6)?;
    file.set_len(8)?;
    file.sync()?;
    vfs.sync_dir(root.path())?;
    drop(file);
    let file = vfs.open(&path, false)?;
    let mut buf = [255; 8];
    read_exact_at(&*file, &mut buf, 0)?;
    assert_eq!(&buf, b"\0\0\0\0\0ade");
    assert_eq!(file.read_at(&mut buf, 6)?, 2);
    assert_eq!(&buf[..2], b"de");
    assert_eq!(
        read_exact_at(&*file, &mut buf, 6).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(vfs.list(root.path())?, [path]);
    let counts = vfs.counters.snapshot();
    assert_eq!(counts.syncs, 2);
    let bytes = |class| {
        counts
            .classified_bytes()
            .find(|(entry, _)| *entry as usize == class)
            .unwrap()
            .1
    };
    assert_eq!(bytes(WriteClass::SectorPayload as usize), 3);
    assert_eq!(bytes(WriteClass::SectorPadding as usize), 2);
    assert_eq!(
        file.write_classified(b"ab", 0, WriteClass::SectorPayload, 3)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    read_exact_at(&*file, &mut buf[..2], 0)?;
    assert_eq!(&buf[..2], b"\0\0");
    Ok(())
}

#[test]
#[cfg(unix)]
fn real_vfs_sync_checks_the_directory() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let vfs = RealVfs::new(SyncMode::Full);
    vfs.sync_dir(root.path())?;
    assert_eq!(
        vfs.sync_dir(&root.path().join("absent"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    Ok(())
}

#[test]
#[cfg(any(unix, windows))]
fn review_real_vfs_rejects_directory_sync_on_a_regular_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("file");
    std::fs::write(&file, b"record")?;
    let vfs = RealVfs::new(SyncMode::Full);
    assert_eq!(
        vfs.sync_dir(&file).unwrap_err().kind(),
        io::ErrorKind::NotADirectory
    );
    Ok(())
}

#[test]
fn review_real_vfs_rename_compares_resolved_parents() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let source_dir = temp.path().join("source");
    let other_dir = temp.path().join("other");
    std::fs::create_dir(&source_dir)?;
    std::fs::create_dir(&other_dir)?;
    let source = source_dir.join("old");
    let dest = source_dir.join("new");
    std::fs::write(&source, b"record")?;
    let vfs = RealVfs::new(SyncMode::Full);
    assert_eq!(
        vfs.rename(&source, &other_dir.join("new"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    vfs.rename(&source, &other_dir.join("../source/new"))?;
    assert!(!source.exists());
    assert_eq!(std::fs::read(dest)?, b"record");
    Ok(())
}
