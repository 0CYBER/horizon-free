//! The game folder's v2 registry cache: what the game reads, how two writers settle, and that the old cache path is
//! never read.
use super::*;

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn index_text(seq: u64) -> String {
    format!("{{\"index\": {seq}}}")
}

fn record(epoch: u64, seq: u64, text: &str) -> Record {
    Record {
        epoch,
        seq,
        index: Pin {
            sha256: crate::index::sha256(text.as_bytes()),
            size: text.len() as u64,
        },
    }
}

#[test]
fn no_record_refuses_even_with_the_old_cache() {
    let home = scratch();
    let old = home.path().join("mod-browser/horizon-index.json");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, index_text(1)).unwrap();
    let e = read(home.path(), None).unwrap_err();
    assert!(e.contains("open the launcher"), "{e}");
}

#[test]
fn reads_the_index_the_record_names() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), text);
    assert_eq!(read(home.path(), Some(&r.index)).unwrap(), text);
    let stored: Record =
        serde_json::from_slice(&fs::read(home.path().join(RECORD)).unwrap()).unwrap();
    assert_eq!(stored, r);
}

#[test]
fn a_changed_index_file_is_refused() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    let path = index_path(home.path(), &r.index.sha256);
    fs::write(&path, index_text(2)).unwrap();
    assert!(
        read(home.path(), None)
            .unwrap_err()
            .contains("not the index")
    );
    // Same length, other bytes.
    fs::write(&path, text.replace('1', "9")).unwrap();
    assert!(
        read(home.path(), None)
            .unwrap_err()
            .contains("not the index")
    );
    fs::remove_file(&path).unwrap();
    assert!(read(home.path(), None).is_err());
}

#[test]
fn a_pin_the_file_doesnt_match_is_refused() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    let longer = Pin {
        size: r.index.size + 1,
        ..r.index.clone()
    };
    assert!(read(home.path(), Some(&longer)).is_err());
}

#[test]
fn a_damaged_record_blocks_the_game_and_the_launcher_rewrites_it() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    fs::write(home.path().join(RECORD), "{").unwrap();
    let e = read(home.path(), None).unwrap_err();
    assert!(e.contains("damaged") && e.contains("record.json"), "{e}");
    store(home.path(), &r, text.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), text);
}

#[test]
fn the_record_follows_the_launcher_and_old_indexes_go() {
    let home = scratch();
    let (one, two, three) = (index_text(1), index_text(2), index_text(3));
    let indexes = || -> Vec<String> {
        let mut left: Vec<_> = fs::read_dir(home.path().join(DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("index-"))
            .collect();
        left.sort();
        left
    };
    let name = |text: &str| format!("index-{}.json", record(1, 1, text).index.sha256);
    store(home.path(), &record(1, 1, &one), one.as_bytes()).unwrap();
    store(home.path(), &record(1, 3, &three), three.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), three);
    // The index the record replaced stays for a launcher still reading by its pin.
    assert_eq!(indexes().len(), 2);
    // A lower list is the launcher's now: the copy follows it, and the oldest index goes.
    let low = record(1, 2, &two);
    store(home.path(), &low, two.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), two);
    let mut want = vec![name(&two), name(&three)];
    want.sort();
    assert_eq!(indexes(), want);
    // Storing the same record again changes nothing.
    store(home.path(), &low, two.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), two);
    let next = index_text(4);
    store(home.path(), &record(2, 0, &next), next.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), next);
}

#[test]
fn a_cleared_record_blocks_the_game_until_the_next_store() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    clear(home.path()).unwrap();
    store(home.path(), &r, text.as_bytes()).unwrap();
    clear(home.path()).unwrap();
    assert!(
        read(home.path(), None)
            .unwrap_err()
            .contains("open the launcher")
    );
    // The file stays for a read by its pin.
    assert_eq!(read(home.path(), Some(&r.index)).unwrap(), text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    assert_eq!(read(home.path(), None).unwrap(), text);
}

#[test]
fn a_file_longer_than_its_pin_is_refused() {
    let home = scratch();
    let text = index_text(1);
    let r = record(1, 1, &text);
    store(home.path(), &r, text.as_bytes()).unwrap();
    fs::write(index_path(home.path(), &r.index.sha256), text.repeat(1000)).unwrap();
    assert!(
        read(home.path(), Some(&r.index))
            .unwrap_err()
            .contains("not the index")
    );
}

/// A pin over the cap is refused before its file is read: at the cap it is read, one byte over it never is, even
/// when the file matches.
#[test]
fn a_pin_over_the_cap_is_refused_before_any_read() {
    let home = scratch();
    let at_cap = "a".repeat(MAX_INDEX as usize);
    let r = record(1, 1, &at_cap);
    store(home.path(), &r, at_cap.as_bytes()).unwrap();
    assert_eq!(
        read(home.path(), Some(&r.index)).unwrap().len() as u64,
        MAX_INDEX
    );
    let over = format!("{at_cap}a");
    let r = record(1, 2, &over);
    store(home.path(), &r, over.as_bytes()).unwrap();
    assert!(
        read(home.path(), Some(&r.index))
            .unwrap_err()
            .contains("larger")
    );
    assert!(read(home.path(), None).unwrap_err().contains("larger"));
}

/// Writers storing lists in any order while readers read: the record is one some writer stored, and every read is
/// an index some record named, whole.
#[test]
fn concurrent_writers_leave_one_record_and_readers_stay_consistent() {
    let home = scratch();
    let texts: Vec<String> = (1..=8).map(index_text).collect();
    std::thread::scope(|s| {
        for order in [[0, 7, 3, 5, 1, 6, 2, 4], [7, 0, 6, 1, 5, 2, 4, 3]] {
            let (home, texts) = (home.path(), &texts);
            s.spawn(move || {
                for i in order {
                    let seq = i as u64 + 1;
                    store(home, &record(1, seq, &texts[i]), texts[i].as_bytes()).unwrap();
                }
            });
        }
        for _ in 0..2 {
            let (home, texts) = (home.path(), &texts);
            s.spawn(move || {
                for _ in 0..200 {
                    match read(home, None) {
                        Ok(text) => assert!(texts.contains(&text), "{text}"),
                        Err(e) => assert!(e.contains("open the launcher"), "{e}"),
                    }
                }
            });
        }
    });
    let stored: Record =
        serde_json::from_slice(&fs::read(home.path().join(RECORD)).unwrap()).unwrap();
    let text = read(home.path(), None).unwrap();
    assert_eq!(stored, record(1, stored.seq, &text));
    assert!(
        [4, 3].contains(&(stored.seq - 1)),
        "a writer's last store wins"
    );
}

/// A read waits for the folder's install lock, so a writer that holds it (the launcher, or an installer) never has
/// its record and index read half-way.
#[test]
fn a_read_waits_for_the_install_lock() {
    let home = scratch();
    let text = index_text(1);
    store(home.path(), &record(1, 1, &text), text.as_bytes()).unwrap();
    let (held, release) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    std::thread::scope(|s| {
        let path = home.path();
        let (held_tx, release_rx) = (held.0, release.1);
        s.spawn(move || {
            let _lock = lock_home(path).unwrap();
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        held.1.recv().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        s.spawn(move || done_tx.send(read(path, None)).unwrap());
        let early = done_rx.recv_timeout(std::time::Duration::from_millis(300));
        // Released before the check, so a failure never leaves the scope waiting on the holder.
        release.0.send(()).unwrap();
        assert!(early.is_err(), "read while another thread held the lock");
        assert_eq!(done_rx.recv().unwrap().unwrap(), text);
    });
}
