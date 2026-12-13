//! Run on a disposable store root. Each input line authorizes one batch.
//! The controller keeps at most one batch in flight beyond the last ACK.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, BufRead, Write as _},
    path::Path,
    sync::Arc,
};

use horizon_chunk_store::{
    KIND_CHUNK, Key, RecordStore,
    sector::{SectorOptions, SectorStore},
    testkit::record,
    vfs::{RealVfs, SyncMode},
};
use xxhash_rust::xxh3::Xxh3;

type Model = BTreeMap<Key, Vec<u8>>;

fn batch(seed: u32, round: u32) -> Vec<(Key, Option<Vec<u8>>)> {
    (0..8)
        .flat_map(|lane| {
            let row = (round as i32) * 32;
            let column = 32 * lane;
            let put = |key| {
                let version = round ^ seed.rotate_left(lane as u32);
                (
                    key,
                    Some(record(key, version, 700 + (version % 7100) as usize)),
                )
            };
            [
                Some(put(Key::chunk(column, 0))),
                Some(put(Key::chunk(column, row))),
                Some(put(Key::chunk(column, -row))),
                (round > 1).then(|| (Key::chunk(column, 32 - row), None)),
            ]
            .into_iter()
            .flatten()
        })
        .collect()
}

fn advance(model: &mut Model, changes: Vec<(Key, Option<Vec<u8>>)>) {
    for (key, value) in changes {
        if let Some(value) = value {
            model.insert(key, value);
        } else {
            model.remove(&key);
        }
    }
}

fn digest(model: &Model) -> u64 {
    let mut hash = Xxh3::new();
    for (key, bytes) in model {
        hash.update(&key.x.to_le_bytes());
        hash.update(&key.z.to_le_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.digest()
}

fn open(root: &Path) -> io::Result<SectorStore> {
    SectorStore::open(
        Arc::new(RealVfs::new(SyncMode::Full)),
        root,
        SectorOptions::default(),
    )
}

fn write(root: &Path, seed: u32) -> io::Result<()> {
    assert!(
        !root.exists() || root.read_dir()?.next().is_none(),
        "writer requires an empty root"
    );
    let store = open(root)?;
    let mut model = Model::new();
    let mut out = io::stdout().lock();
    for (input, round) in io::stdin().lock().lines().zip(1..) {
        input?;
        let changes = batch(seed, round);
        let writes: Vec<_> = changes
            .iter()
            .map(|(key, value)| (*key, value.as_deref()))
            .collect();
        store.write(&writes)?;
        store.sync()?;
        advance(&mut model, changes);
        writeln!(out, "ACK {round} {:016x}", digest(&model))?;
        out.flush()?;
    }
    Ok(())
}

fn check(root: &Path, seed: u32, ack: u32, expected_digest: u64, sent: u32) -> io::Result<()> {
    assert!(ack <= sent && sent - ack <= 1);
    let mut expected = Model::new();
    let mut keys = BTreeSet::new();
    for round in 1..=ack {
        let changes = batch(seed, round);
        keys.extend(changes.iter().map(|(key, _)| *key));
        advance(&mut expected, changes);
    }
    assert_eq!(
        digest(&expected),
        expected_digest,
        "ACK disagrees with model"
    );
    if ack > 0 && !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("store directory missing after ACK {ack}"),
        ));
    }
    let store = open(root)?;
    let later: BTreeMap<_, _> = if sent > ack {
        batch(seed, sent).into_iter().collect()
    } else {
        BTreeMap::new()
    };
    keys.extend(later.keys().copied());
    verify_recovered(&store, &expected, &later, keys, ack)?;
    drop(store);
    let absolute = std::path::absolute(root)?;
    let scratch = tempfile::tempdir_in(absolute.parent().unwrap_or(&absolute))?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::copy(entry.path(), scratch.path().join(entry.file_name()))?;
        }
    }
    let store = open(scratch.path())?;
    let probe = Key::chunk(-1, 0);
    store.write(&[(probe, Some(b"after recovery"))])?;
    store.sync()?;
    drop(store);
    assert_eq!(
        open(scratch.path())?.read(probe)?.as_deref(),
        Some(b"after recovery".as_slice())
    );
    println!("CHECK {ack} OK");
    Ok(())
}

fn verify_recovered(
    store: &dyn RecordStore,
    expected: &Model,
    later: &BTreeMap<Key, Option<Vec<u8>>>,
    mut keys: BTreeSet<Key>,
    ack: u32,
) -> io::Result<()> {
    let regions: BTreeSet<_> = keys.iter().map(|key| key.region()).collect();
    for (rx, rz) in regions {
        for dz in 0..32 {
            for dx in 0..32 {
                keys.insert(Key::chunk(rx * 32 + dx, rz * 32 + dz));
            }
        }
    }
    let listed: BTreeSet<_> = store.keys(KIND_CHUNK)?.into_iter().collect();
    keys.extend(listed.iter().copied());
    for key in keys {
        let found = store.read(key)?;
        let before = expected.get(&key);
        let after = later.get(&key).map_or(before, Option::as_ref);
        if found.as_ref() != before && found.as_ref() != after {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "key {key:?} after ACK {ack}: read {:?}, expected {:?} or {:?}",
                    found.as_deref().map(xxhash_rust::xxh3::xxh3_64),
                    before.map(|bytes| xxhash_rust::xxh3::xxh3_64(bytes)),
                    after.map(|bytes| xxhash_rust::xxh3::xxh3_64(bytes))
                ),
            ));
        }
        assert_eq!(
            found.is_some(),
            listed.contains(&key),
            "keys/read disagree for {key:?}"
        );
    }
    Ok(())
}

#[test]
fn recovery_check_rejects_an_unlisted_record_in_an_exercised_region() {
    const WRITTEN: Key = Key::chunk(0, 32);
    const PHANTOM: Key = Key::chunk(1, 33);

    struct Recovered {
        phantom: bool,
    }

    impl RecordStore for Recovered {
        fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>> {
            Ok(if key == WRITTEN {
                Some(b"written".to_vec())
            } else if self.phantom && key == PHANTOM {
                Some(b"phantom".to_vec())
            } else {
                None
            })
        }

        fn keys(&self, _kind: u8) -> io::Result<Vec<Key>> {
            Ok(vec![WRITTEN])
        }

        fn write(&self, _: &[horizon_chunk_store::Write<'_>]) -> io::Result<()> {
            unreachable!()
        }

        fn sync(&self) -> io::Result<()> {
            unreachable!()
        }

        fn stats(&self) -> io::Result<horizon_chunk_store::StoreStats> {
            unreachable!()
        }
    }

    let expected = Model::from([(WRITTEN, b"written".to_vec())]);
    let checked = |phantom| {
        verify_recovered(
            &Recovered { phantom },
            &expected,
            &BTreeMap::new(),
            BTreeSet::from([WRITTEN]),
            1,
        )
    };
    checked(false).unwrap();
    let err = checked(true).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains(&format!("{PHANTOM:?}")), "{err}");
}

#[test]
fn checker_accepts_a_missing_root_only_before_the_first_ack() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("not-created");
    let seed = 7;
    let mut model = Model::new();
    check(&missing, seed, 0, digest(&model), 1).unwrap();

    advance(&mut model, batch(seed, 1));
    let err = check(&temp.path().join("lost"), seed, 1, digest(&model), 1).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn recovery_check_can_run_twice_on_the_same_store() {
    let root = tempfile::tempdir().unwrap();
    let hash = digest(&Model::new());
    check(root.path(), 7, 0, hash, 0).unwrap();
    check(root.path(), 7, 0, hash, 0).unwrap();
    assert_eq!(
        open(root.path()).unwrap().read(Key::chunk(-1, 0)).unwrap(),
        None
    );
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [mode, root, seed] if mode == "write" => write(Path::new(root), seed.parse().unwrap()),
        [mode, root, seed, ack, digest, sent] if mode == "check" => check(
            Path::new(root),
            seed.parse().unwrap(),
            ack.parse().unwrap(),
            u64::from_str_radix(digest, 16).unwrap(),
            sent.parse().unwrap(),
        ),
        _ => panic!("usage: power_cut_windows write ROOT SEED | check ROOT SEED ACK DIGEST SENT"),
    }
}
