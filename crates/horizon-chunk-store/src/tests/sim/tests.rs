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
