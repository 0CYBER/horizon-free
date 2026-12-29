//! Damaged entity records, as the region files of a world have them.

use super::*;

const SECTOR: usize = 4096;

fn cow() -> Tag {
    Tag::compound([("id", Tag::String("minecraft:cow".into()))])
}

fn zlib(root: Tag) -> Vec<u8> {
    let root = NamedTag {
        name: "".into(),
        tag: root,
    };
    let bytes = nbt::write_named(&root, Limits::saved()).unwrap();
    Compression::Zlib.encode(&bytes).unwrap()
}

/// A record as the region file has it: its length, its codec and its bytes.
fn record(len: u32, codec: u8, bytes: &[u8]) -> Vec<u8> {
    [&len.to_be_bytes()[..], &[codec], bytes].concat()
}

/// A world with `sector` as chunk 0 0's record in `folder`, filled up to a whole one unless `ends`, and with a cow in
/// chunk 1 0 there.
fn world(folder: &str, sector: &[u8], ends: bool) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = region_path(dir.path(), folder, 0, 0);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let healthy = zlib(Tag::compound([
        ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
        ("Entities", Tag::List(vec![cow()])),
    ]));
    let healthy = record(healthy.len() as u32 + 1, 2, &healthy);
    let mut file = vec![0; 3 * SECTOR];
    file[..4].copy_from_slice(&(3u32 << 8 | 1).to_be_bytes());
    file[4..8].copy_from_slice(&(2u32 << 8 | 1).to_be_bytes());
    file[2 * SECTOR..][..healthy.len()].copy_from_slice(&healthy);
    file.extend_from_slice(sector);
    if !ends {
        file.resize(4 * SECTOR, 0);
    }
    fs::write(&path, file).unwrap();
    (dir, path)
}

fn open(dir: &tempfile::TempDir) -> SaveDir {
    SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD)
}

/// The copies in the folder of `path`, by name.
fn copies(path: &Path) -> Vec<(String, Vec<u8>)> {
    let mut copies: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("corrupt"))
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read(path).unwrap())
        })
        .collect();
    copies.sort();
    copies
}

fn padded(mut sector: Vec<u8>) -> Vec<u8> {
    sector.resize(SECTOR, 0);
    sector
}

#[test]
fn a_damaged_record_reads_as_empty_and_is_kept_when_a_save_replaces_it() {
    let version = ("DataVersion", Tag::Int(WORLD_DATA_VERSION));
    let not_a_list = zlib(Tag::compound([version.clone(), ("Entities", Tag::Int(3))]));
    let no_list = zlib(Tag::compound([version]));
    let garbage = record(17, 2, &[0xff; 16]);
    let too_long = record(3 * SECTOR as u32, 2, &[7; 40]);
    let cut = record(900, 2, &[7; 40]);
    let not_a_list = record(not_a_list.len() as u32 + 1, 2, &not_a_list);
    let no_list = record(no_list.len() as u32 + 1, 2, &no_list);
    let stub = record(1, 2 | 128, &[]);
    let outside = [&stub[..], &[0xff; 30]].concat();
    // The record, whether the file ends with it, its `.mcc` and what the copy has.
    type Case<'a> = (&'a str, &'a [u8], bool, Option<&'a [u8]>, Option<Vec<u8>>);
    let cases: [Case; 9] = [
        (
            "garbage",
            &garbage,
            false,
            None,
            Some(padded(garbage.clone())),
        ),
        (
            "longer than its sectors",
            &too_long,
            false,
            None,
            Some(padded(too_long.clone())),
        ),
        (
            "the file ends inside it",
            &cut,
            true,
            None,
            Some(cut.clone()),
        ),
        (
            "no list",
            &not_a_list,
            false,
            None,
            Some(padded(not_a_list.clone())),
        ),
        (
            "nothing named so",
            &no_list,
            false,
            None,
            Some(padded(no_list.clone())),
        ),
        (
            "garbage in its own file",
            &stub,
            false,
            Some(&[0xff; 30]),
            Some(outside),
        ),
        ("no bytes", &[], false, None, None),
        ("the file ends before it", &[], true, None, None),
        ("its own file is gone", &stub, false, None, None),
    ];
    for (case, sector, ends, external, kept) in cases {
        let (dir, path) = world("entities", sector, ends);
        if let Some(external) = external {
            fs::write(path.with_file_name("c.0.0.mcc"), external).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let save = open(&dir);
        assert!(save.try_load_entities(0, 0).unwrap().is_empty(), "{case}");
        // Nothing to write: the record stays, and there is no need for a copy.
        save.save_entities(vec![((0, 0), vec![])]).unwrap();
        assert_eq!(fs::read(&path).unwrap()[..before.len()], before, "{case}");
        assert_eq!(copies(&path), [], "{case}");

        save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
        save.save_entities(vec![((0, 0), vec![cow(), cow()])])
            .unwrap();
        save.flush_durable().unwrap();
        drop(save);
        let reopened = open(&dir);
        assert_eq!(
            reopened.try_load_entities(0, 0).unwrap(),
            [cow(), cow()],
            "{case}"
        );
        assert_eq!(reopened.try_load_entities(1, 0).unwrap(), [cow()], "{case}");
        let kept: Vec<_> = (kept.into_iter())
            .map(|bytes| ("c.0.0.corrupt".to_owned(), bytes))
            .collect();
        assert!(copies(&path) == kept, "{case}");
    }
}

#[test]
fn a_record_that_may_be_fine_stays_and_is_not_copied() {
    let newer = zlib(Tag::compound([(
        "DataVersion",
        Tag::Int(WORLD_DATA_VERSION + 1),
    )]));
    let mut deep = [&[10, 0, 0][..], &[10, 0, 1, b'a'].repeat(600)].concat();
    deep.extend([0; 601]);
    let cases = [
        ("a codec from elsewhere", record(17, 127, &[1; 16]), false),
        (
            "a newer version without a list",
            record(newer.len() as u32 + 1, 2, &newer),
            false,
        ),
        (
            "past this reader's limits",
            record(deep.len() as u32 + 1, 3, &deep),
            false,
        ),
        // A folder at the name of its `.mcc`: it opens or reads with an error of the system.
        ("the system's error", record(1, 2 | 128, &[]), true),
    ];
    for (case, sector, folder) in cases {
        let (dir, path) = world("entities", &sector, false);
        if folder {
            fs::create_dir(path.with_file_name("c.0.0.mcc")).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let save = open(&dir);
        assert!(save.try_load_entities(0, 0).is_err(), "{case}");
        let save = Arc::new(save);
        let mut chunk = Chunk::empty(0, 0);
        save.read_chunk_entities(&mut chunk);
        chunk.entities.push(cow());
        super::super::backend_tests::streaming(save.clone()).save_finished(chunk);
        save.flush().unwrap();
        assert!(fs::read(&path).unwrap() == before, "{case}");
        assert_eq!(copies(&path), [], "{case}");
    }
}

/// One changed bit makes a stub of an inline record, or the other way round. The next write would remove the `.mcc`.
#[test]
fn a_record_whose_data_may_be_in_the_other_place_stays() {
    let data = zlib(Tag::compound([("Entities", Tag::List(vec![cow()]))]));
    let inline = record(data.len() as u32 + 1, 2 | 128, &data);
    let cases = [
        (
            "a stub without its flag",
            record(1, 2, &[]),
            false,
            &data[..],
        ),
        ("a stub whose place is empty", Vec::new(), false, &data[..]),
        ("a stub the file ends in", vec![0, 0, 0], true, &data[..]),
        (
            "an inline record with the flag",
            inline,
            false,
            &[0xff; 30][..],
        ),
    ];
    for (case, sector, ends, external) in cases {
        let (dir, path) = world("entities", &sector, ends);
        let outside = path.with_file_name("c.0.0.mcc");
        fs::write(&outside, external).unwrap();
        let before = fs::read(&path).unwrap();
        let save = open(&dir);
        assert!(save.try_load_entities(0, 0).is_err(), "{case}");
        let save = Arc::new(save);
        let mut chunk = Chunk::empty(0, 0);
        save.read_chunk_entities(&mut chunk);
        chunk.entities.push(cow());
        super::super::backend_tests::streaming(save.clone()).save_finished(chunk);
        save.flush().unwrap();
        assert!(fs::read(&path).unwrap() == before, "{case}");
        assert!(fs::read(&outside).unwrap() == external, "{case}");
        assert_eq!(copies(&path), [], "{case}");
    }
}

/// The `.mcc` that comes back is larger than any that is read.
#[test]
fn a_record_that_grew_past_the_limit_after_it_was_read_stays() {
    let (dir, path) = world("entities", &record(1, 2 | 128, &[]), false);
    let before = fs::read(&path).unwrap();
    let save = open(&dir);
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    let external = fs::File::create(path.with_file_name("c.0.0.mcc")).unwrap();
    external.set_len((1 << 30) + 1).unwrap();
    let error = save.save_entities(vec![((0, 0), vec![cow()])]).unwrap_err();
    assert!(error.to_string().contains("limit exceeded"), "{error}");
    assert!(fs::read(&path).unwrap() == before);
    assert_eq!(copies(&path), []);
}

/// A pipe at the name of the `.mcc` would hold up whoever opens it, and with them everyone waiting for the region file.
#[cfg(target_os = "linux")]
#[test]
fn a_pipe_in_place_of_the_mcc_is_not_opened() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    let (dir, path) = world("entities", &record(1, 2 | 128, &[]), false);
    mkfifoat(
        CWD,
        path.with_file_name("c.0.0.mcc"),
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    let (done, read) = std::sync::mpsc::channel();
    let save = open(&dir);
    std::thread::spawn(move || done.send(save.try_load_entities(0, 0).is_err()));
    assert!(
        read.recv_timeout(std::time::Duration::from_secs(20))
            .unwrap()
    );
}

/// The copy that is there cannot be opened to sync it: the next name is taken.
#[test]
fn a_read_only_copy_does_not_stop_the_save() {
    let garbage = record(17, 2, &[0xff; 16]);
    let (dir, path) = world("entities", &garbage, false);
    let copy = path.with_file_name("c.0.0.corrupt");
    fs::write(&copy, padded(garbage)).unwrap();
    let mut permissions = fs::metadata(&copy).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&copy, permissions).unwrap();
    let save = open(&dir);
    save.try_load_entities(0, 0).unwrap();
    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    let copies = copies(&path);
    assert!(copies.iter().all(|(_, bytes)| *bytes == copies[0].1));
    assert_eq!(open(&dir).load_entities(0, 0), [cow()]);
}

#[test]
fn an_earlier_copy_is_not_overwritten_and_the_same_record_is_not_copied_twice() {
    let garbage = record(17, 2, &[0xff; 16]);
    for (earlier, expected) in [
        (
            b"another record".to_vec(),
            vec!["c.0.0.corrupt", "c.0.0.corrupt.1"],
        ),
        (padded(garbage.clone()), vec!["c.0.0.corrupt"]),
    ] {
        let (dir, path) = world("entities", &garbage, false);
        fs::write(path.with_file_name("c.0.0.corrupt"), &earlier).unwrap();
        let save = open(&dir);
        save.try_load_entities(0, 0).unwrap();
        save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
        let copies = copies(&path);
        let names: Vec<_> = copies.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, expected);
        assert!(copies[0].1 == earlier);
        assert!(copies.last().unwrap().1 == padded(garbage.clone()));
    }
}

/// The copy that is there is synced, and never written again: a crash meanwhile would lose it.
#[cfg(unix)]
#[test]
fn the_copy_of_the_same_record_stays_the_same_file() {
    use std::os::unix::fs::MetadataExt;
    let garbage = record(17, 2, &[0xff; 16]);
    let (dir, path) = world("entities", &garbage, false);
    let copy = path.with_file_name("c.0.0.corrupt");
    fs::write(&copy, padded(garbage)).unwrap();
    // Another name for the same file: its inode cannot be used again.
    fs::hard_link(&copy, dir.path().join("held")).unwrap();
    let save = open(&dir);
    save.try_load_entities(0, 0).unwrap();
    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    let inode = |path: &Path| fs::metadata(path).unwrap().ino();
    assert_eq!(inode(&copy), inode(&dir.path().join("held")));
    assert_eq!(copies(&path).len(), 1);
}

/// A chunk's `.mcc` comes back while the server runs: its record is a good one again when the save replaces it.
#[test]
fn a_record_put_right_after_it_was_read_is_kept_too() {
    let stub = record(1, 2 | 128, &[]);
    let (dir, path) = world("entities", &stub, false);
    let save = open(&dir);
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    let good = zlib(Tag::compound([("Entities", Tag::List(vec![cow(), cow()]))]));
    fs::write(path.with_file_name("c.0.0.mcc"), &good).unwrap();
    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    save.flush_durable().unwrap();
    assert_eq!(
        copies(&path),
        [("c.0.0.corrupt".into(), [stub, good].concat())]
    );
    assert_eq!(open(&dir).load_entities(0, 0), [cow()]);
}

/// The folder is gone from its name, which takes no file then, root's neither. The open region file still writes.
#[cfg(unix)]
#[test]
fn a_record_that_cannot_be_copied_stays_and_the_save_fails() {
    let (dir, path) = world("entities", &record(17, 2, &[0xff; 16]), false);
    let before = fs::read(&path).unwrap();
    let (folder, away) = (path.parent().unwrap(), dir.path().join("away"));
    let save = open(&dir);
    save.try_load_entities(0, 0).unwrap();
    fs::rename(folder, &away).unwrap();
    let waited = save.save_entities(vec![((0, 0), vec![cow()])]);
    save.save_entities_later(vec![((0, 0), vec![cow()]), ((1, 0), vec![cow(), cow()])])
        .unwrap();
    let durable = save.flush_durable();
    fs::rename(&away, folder).unwrap();
    let after = fs::read(&path).unwrap();
    let error = waited.unwrap_err().to_string();
    assert!(error.contains("could not be copied"), "{error}");
    assert!(durable.unwrap_err().to_string().contains("0,0"));
    assert!(after[..4] == before[..4] && after[3 * SECTOR..4 * SECTOR] == before[3 * SECTOR..]);
    assert_eq!(open(&dir).load_entities(1, 0).len(), 2);

    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    save.flush_durable().unwrap();
    assert_eq!(copies(&path).len(), 1);
    assert_eq!(open(&dir).load_entities(0, 0), [cow()]);
}

#[test]
fn a_damaged_terrain_record_is_replaced_without_a_copy() {
    use section_nbt::tests::{test_biomes, test_registry};
    let (dir, path) = world("region", &record(17, 2, &[0xff; 16]), false);
    let (registry, biomes) = (
        test_registry(&["minecraft:air", "minecraft:stone"], false),
        test_biomes(&["plains"]),
    );
    let save = open(&dir);
    assert!(save.try_load(0, 0, &registry, &biomes).is_err());
    save.save(&[Arc::new(Chunk::empty(0, 0))], &registry, &biomes)
        .unwrap();
    assert!(save.load(0, 0, &registry, &biomes).is_some());
    assert_eq!(copies(&path), []);
}

#[test]
fn a_pending_delete_does_not_consult_the_old_unreadable_record() {
    let (dir, _) = world("entities", &record(17, 127, &[1; 16]), false);
    let save = open(&dir);
    let delete = save
        .register(Folder::Entities, vec![((0, 0), Record::Delete)], vec![])
        .unwrap();
    let read = save.try_load_entities(0, 0);
    save.submit(delete).unwrap();
    save.flush().unwrap();
    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    assert_eq!(open(&dir).load_entities(0, 0), [cow()]);
    assert!(read.unwrap().is_empty());
}

#[test]
fn an_overtaken_damage_check_leaves_no_copy() {
    let (dir, path) = world("entities", &record(17, 2, &[0xff; 16]), false);
    let save = Arc::new(open(&dir));
    let writer = save.clone();
    together::faults::set(
        &save.root,
        Some(Arc::new(move |_, kind, _| {
            if kind == "before damage publication" {
                writer.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
            }
            false
        })),
    );
    let loaded = save.try_load_entities(0, 0);
    together::faults::set(&save.root, None);
    assert_eq!(loaded.unwrap(), [cow()]);
    assert!(save.damaged_entities.lock().unwrap().is_empty());
    save.save_entities(vec![((0, 0), vec![cow(), cow()])])
        .unwrap();
    assert!(copies(&path).is_empty());
}

#[test]
fn only_an_accepted_column_marks_damage_for_copying() {
    for accepted in [false, true] {
        let (dir, path) = world("entities", &record(17, 2, &[0xff; 16]), false);
        let save = Arc::new(open(&dir));
        let mut chunk = Chunk::empty(0, 0);
        save.read_chunk_entities(&mut chunk);
        if accepted {
            chunk.entities.push(cow());
            chunk.generated_entities = 1;
            super::super::backend_tests::streaming(save.clone()).save_finished(chunk);
        } else {
            drop(chunk);
            save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
        }
        save.flush_durable().unwrap();
        assert_eq!(copies(&path).len(), usize::from(accepted));
        assert_eq!(open(&dir).load_entities(0, 0), [cow()]);
    }
}

#[test]
fn regenerating_terrain_preserves_an_unreadable_entity_record() {
    let (dir, path) = world("entities", &record(17, 127, &[1; 16]), false);
    let before = fs::read(&path).unwrap();
    let save = Arc::new(open(&dir));
    let mut stream = super::super::backend_tests::streaming(save.clone());
    let mut level = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
    assert!(stream.set_forced_loaded(&mut level, 0, 0, true));
    stream.replace_regenerated(&mut level, Chunk::empty(0, 0));
    let mut column = (*level.chunks[&(0, 0)]).clone();
    assert!(column.entity_read == crate::chunk::EntityRead::Unreadable);
    column.entities.push(cow());
    column.generated_entities = 1;
    stream.save_finished(column);
    save.flush().unwrap();
    assert!(fs::read(&path).unwrap() == before);
}

#[test]
fn explicit_delete_before_admission_allows_the_new_entities_to_save() {
    let (dir, _) = world("entities", &record(17, 127, &[1; 16]), false);
    let save = Arc::new(open(&dir));
    let mut chunk = Chunk::empty(0, 0);
    chunk.entities.push(cow());
    chunk.generated_entities = 1;
    save.read_chunk_entities(&mut chunk);
    save.delete_chunks(&[(0, 0)]).unwrap();
    super::super::backend_tests::streaming(save.clone()).save_finished(chunk);
    save.flush().unwrap();
    assert_eq!(open(&dir).try_load_entities(0, 0).unwrap(), [cow()]);
}

#[test]
fn a_replacement_before_admission_is_kept_without_a_damage_copy() {
    let (dir, path) = world("entities", &record(17, 2, &[0xff; 16]), false);
    let save = Arc::new(open(&dir));
    let mut chunk = Chunk::empty(0, 0);
    save.read_chunk_entities(&mut chunk);
    save.save_entities(vec![((0, 0), vec![cow()])]).unwrap();
    super::super::backend_tests::streaming(save.clone()).save_finished(chunk);
    save.flush().unwrap();
    assert!(copies(&path).is_empty());
    assert_eq!(open(&dir).try_load_entities(0, 0).unwrap(), [cow()]);
}
