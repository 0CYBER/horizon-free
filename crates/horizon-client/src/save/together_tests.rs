use super::*;

fn edited(chunks: &[StoredEdit]) -> Vec<(Vec<Tag>, Vec<Tag>)> {
    edited_with(chunks, &added_uuids(chunks))
}

fn item(id: &str, count: i32, more: Vec<(&str, Tag)>) -> Tag {
    let mut fields = vec![("id", Tag::String(id.into())), ("count", Tag::Int(count))];
    fields.extend(more);
    Tag::compound(fields)
}

fn entity(id: i32, at: &str, items: Vec<Tag>, riders: Vec<Tag>) -> Tag {
    let mut fields = vec![
        ("id", Tag::String("minecraft:chest_minecart".into())),
        ("UUID", Tag::IntArray(vec![0, 0, 0, id])),
        ("CustomName", Tag::String(at.into())),
        ("Items", Tag::List(items)),
    ];
    if !riders.is_empty() {
        fields.push(("Passengers", Tag::List(riders)));
    }
    Tag::compound(fields)
}

fn uuid(id: i32) -> Uuid {
    [0, 0, 0, id]
}

#[test]
fn an_entity_is_written_in_its_place_first_without_those_that_are_new() {
    let diamonds = |n| vec![item("diamond", n, vec![])];
    let stored = vec![
        entity(1, "stays", diamonds(1), vec![]),
        entity(
            2,
            "old",
            diamonds(4),
            vec![entity(3, "rider", vec![], vec![])],
        ),
        entity(4, "vehicle", vec![], vec![entity(5, "old", vec![], vec![])]),
        entity(6, "gone", vec![item("stone", 2, vec![])], vec![]),
    ];
    // 2 is written again without its rider, which got off; 5 left the vehicle; 7 is new.
    let add = vec![
        entity(2, "new", diamonds(6), vec![]),
        entity(5, "new", vec![], vec![]),
        entity(7, "new", diamonds(9), vec![]),
    ];
    let remove = HashSet::from([uuid(6)]);
    let edit = EntityEdit { remove, add };
    let (less, full) = edited(&[StoredEdit { stored, edit }]).remove(0);
    let record = |more: Vec<Tag>| {
        let mut record = vec![
            entity(1, "stays", diamonds(1), vec![]),
            entity(2, "new", diamonds(6), vec![]),
            entity(4, "vehicle", vec![], vec![]),
            entity(3, "rider", vec![], vec![]),
            entity(5, "new", vec![], vec![]),
        ];
        record.extend(more);
        record
    };
    assert_eq!(less, record(vec![]));
    assert_eq!(full, record(vec![entity(7, "new", diamonds(9), vec![])]));
}

/// Two chunks of one file: what goes from one to the other is in the first write already, what comes from elsewhere is not.
#[test]
fn what_only_moves_within_a_file_is_written_at_once() {
    let donkey = entity(1, "donkey", vec![item("diamond", 5, vec![])], vec![]);
    let stays = entity(2, "stays", vec![], vec![]);
    let boat = |riders| entity(4, "from elsewhere", vec![], riders);
    let chunks = [
        StoredEdit {
            stored: vec![donkey.clone(), stays.clone()],
            edit: EntityEdit {
                remove: HashSet::from([uuid(1)]),
                add: vec![],
            },
        },
        StoredEdit {
            stored: vec![],
            edit: EntityEdit {
                remove: HashSet::new(),
                add: vec![boat(vec![donkey.clone()])],
            },
        },
    ];
    let both = edited(&chunks);
    assert_eq!(both[0], (vec![stays.clone()], vec![stays]));
    assert_eq!(both[1], (vec![donkey.clone()], vec![boat(vec![donkey])]));
}

const TRACKS: [(i32, i32); 4] = [(31, 0), (32, 0), (31, 40), (5, 5)];

fn cart(id: i32, count: i32) -> Tag {
    entity(id, "cart", vec![item("stone", count, vec![])], vec![])
}

fn sorted(mut entities: Vec<Tag>) -> Vec<Tag> {
    entities.sort_by_key(crate::entity_nbt::uuid);
    entities
}

fn queue_job(save: &SaveDir, entities: HashMap<Key, EntityEdit>, apart: bool) {
    let edits = save.register_edits(&entities);
    submit_job(save, entities, apart, edits);
}

fn submit_job(save: &SaveDir, entities: HashMap<Key, EntityEdit>, apart: bool, edits: Registered) {
    let mut write = save.nothing_to_write(None).unwrap();
    let job = Together {
        entities,
        apart,
        done: None,
    };
    edits.queued();
    write.together = Some(Running::new(job, edits));
    save.submit(write).unwrap();
}

#[test]
fn a_released_anonymous_passenger_keeps_its_order_on_pending_and_disk_reads() {
    use horizon_core::nbt::WriteOrder;

    let (source, _) = nbt::parse_saved_snbt(
        "{Entities:[{id:'minecraft:minecart',UUID:[I;0,0,0,1],Passengers:[{id:'minecraft:pig',data:{q:1,a:2}}]},{id:'minecraft:armor_stand',data:{a:2,q:1}}]}",
    ).unwrap();
    let data = EntityData::capture(source.value(), source.order());
    let stored = record_entities(source.value()).unwrap();
    let edit = EntityEdit {
        remove: HashSet::from([uuid(1)]),
        ..Default::default()
    };
    let check = |trees: &[Tag], data: EntityData| {
        assert_eq!(trees.len(), 2);
        let mut cursor = 0;
        for (tree, (kind, first)) in trees
            .iter()
            .zip([("minecraft:armor_stand", "a"), ("minecraft:pig", "q")])
        {
            assert_eq!(crate::entity_nbt::kind(tree).as_deref(), Some(kind));
            let payload = data
                .for_pending(tree, &mut cursor)
                .take_anonymous(tree)
                .unwrap();
            let Tag::Compound(fields) = payload.value() else {
                unreachable!()
            };
            assert_eq!(
                payload.order().entries(fields)[0].0.to_string_lossy(),
                first
            );
        }
    };
    // Removing the cart frees the pig after the stand, reversing the
    // custom-data traversal despite both payloads having equal values.
    let (trees, pending) = with_edits(
        stored.clone(),
        data.clone(),
        vec![(Arc::new(edit.clone()), EntityData::default())],
    );
    check(&trees, pending);

    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let save = open();
    let mut snapshot = EntitySnapshot::default();
    snapshot.keep((0, 0), data);
    save.save_entity_snapshot(
        vec![((0, 0), stored)],
        HashMap::new(),
        true,
        None,
        None,
        &snapshot,
    )
    .unwrap();
    queue_job(&save, HashMap::from([((0, 0), edit)]), false);
    save.flush().unwrap();
    let mut chunk = Chunk::empty(0, 0);
    open().read_chunk_entities(&mut chunk);
    let orders = chunk.take_entity_data();
    check(&chunk.entities, orders);
}

/// Hold the result until the writer has finished. Neither the pending record nor
/// the edit is visible at either end of the read.
fn overtaken_read(fail: bool, edit: bool) {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let key = (31, 0);
    let mut write = Some(if edit {
        let entities = HashMap::from([(
            key,
            EntityEdit {
                add: vec![cart(1, 4)],
                ..Default::default()
            },
        )]);
        Some((save.register_edits(&entities), entities))
    } else {
        None
    });
    let loaded = save.load_entities_from(key.0, key.1, None, |_| {
        let read = save
            .try_read_record("entities", key.0, key.1)
            .map_err(|_| ());
        let Some(job) = write.take() else { return read };
        if let Some((registered, entities)) = job {
            submit_job(&save, entities, false, registered);
        } else {
            save.save_entities(vec![(key, vec![cart(1, 4)])]).unwrap();
        }
        save.flush().unwrap();
        if fail { Err(()) } else { read }
    });
    let reopen = || SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    assert_eq!(reopen().load_entities(31, 0), [cart(1, 4)]);
    save.save_entities(vec![(key, vec![])]).unwrap();
    assert!(reopen().try_load_entities(31, 0).unwrap().is_empty());
    assert_eq!(loaded.unwrap().0, [cart(1, 4)]);
}

#[test]
fn empty_read_overtaken_by_a_whole_record() {
    overtaken_read(false, false);
}

#[test]
fn failed_read_overtaken_by_a_whole_record() {
    overtaken_read(true, false);
}

#[test]
fn failed_read_overtaken_by_an_edit_accepted_after_registration() {
    overtaken_read(true, true);
}

#[test]
fn older_delete_cannot_hide_a_newer_whole_record() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let key = (31, 0);
    save.save_entities(vec![(key, vec![cart(1, 5)])]).unwrap();
    let (tell, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    faults::set(
        &level,
        Some(Arc::new(move |_, kind, _| {
            if kind == "entities" {
                tell.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            false
        })),
    );
    let remove = EntityEdit {
        remove: HashSet::from([uuid(1)]),
        add: Vec::new(),
    };
    queue_job(&save, HashMap::from([(key, remove)]), false);
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    faults::set(&level, None);
    save.save_entities_later(vec![(key, vec![cart(1, 4)])])
        .unwrap();
    release.send(()).unwrap();
    save.flush().unwrap();
    let reopen = || SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    assert_eq!(reopen().load_entities(31, 0), [cart(1, 4)]);
    save.save_entities(vec![(key, vec![])]).unwrap();
    assert!(reopen().try_load_entities(31, 0).unwrap().is_empty());
}

fn random(state: &mut u64, below: u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) % below
}

/// A cart that moved is in its new record already when an edit writes it there again, unchanged. Its old record, still
/// waiting to lose it, doesn't get it back for good.
#[test]
fn a_moved_entity_that_is_on_the_disk_already_leaves_its_old_record() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let on_disk = |key: Key| {
        SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD).load_entities(key.0, key.1)
    };
    let (from, to) = ((31, 0), (32, 0));
    save.save_entities(vec![(from, vec![cart(1, 5)])]).unwrap();
    let refuse: faults::Fault = Arc::new(|_, kind, file| kind == "entities" && file == (1, 0));
    faults::set(&level, Some(refuse));
    let leaves = EntityEdit {
        remove: HashSet::from([uuid(1)]),
        add: vec![],
    };
    let comes = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(1, 5)],
    };
    let moves = HashMap::from([(from, leaves), (to, comes.clone())]);
    queue_job(&save, moves, true);
    save.flush().unwrap();
    assert_eq!(
        on_disk(from),
        [cart(1, 5)],
        "kept while its new record is refused"
    );
    faults::set(&level, None);
    save.save_entities(vec![(to, vec![cart(1, 5)])]).unwrap();
    assert!(save.owes_records(), "the old record still waits");
    queue_job(&save, HashMap::from([(to, comes)]), true);
    save.flush().unwrap();
    assert!(!save.owes_records());
    assert!(on_disk(from).is_empty());
    assert_eq!(on_disk(to), [cart(1, 5)]);
}

/// Edits and whole records of the same chunks in any order, on a disk that is slow and refuses writes: a record that is
/// read is what was last asked for, and so is every record in the end.
#[test]
fn entity_records_end_as_the_last_edit_or_whole_record_has_them() {
    for seed in 0..150_u64 {
        let mut rng = seed * 0x9E37_79B9 + 1;
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path().join("level");
        let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
        let disk = Mutex::new(seed);
        let fault: faults::Fault = Arc::new(move |_, kind, _| {
            // One record that fails leaves the writer's own error set, as a broken disk does.
            if kind == faults::RECORD {
                return false;
            }
            let (fails, takes) = {
                let mut rng = disk.lock().unwrap();
                (random(&mut rng, 3) == 0, random(&mut rng, 300))
            };
            std::thread::sleep(Duration::from_micros(takes));
            fails
        });
        faults::set(&level, Some(fault));
        let mut carts: Vec<Option<(Key, i32)>> = vec![None; 5];
        let there = |carts: &[Option<(Key, i32)>], at: Key| -> Vec<Tag> {
            (carts.iter().enumerate())
                .filter_map(|(id, cart)| Some((id, (*cart)?)))
                .filter(|(_, (key, _))| *key == at)
                .map(|(id, (_, count))| self::cart(id as i32, count))
                .collect()
        };
        let edit = |entities, apart| queue_job(&save, entities, apart);
        // What a failed edit did not write, as whoever has the entity does.
        let again = |carts: &[Option<(Key, i32)>], apart: bool| {
            let mut entities: HashMap<Key, EntityEdit> = HashMap::new();
            for uuid in save.unwritten_entities() {
                if let Some((key, count)) = carts[uuid[3] as usize] {
                    let edit = entities.entry(key).or_default();
                    edit.add.push(cart(uuid[3], count));
                }
            }
            edit(entities, apart);
        };
        for _ in 0..60 {
            let (id, key) = (
                random(&mut rng, 5) as usize,
                TRACKS[random(&mut rng, 4) as usize],
            );
            match random(&mut rng, 8) {
                0..4 => {
                    let mut entities: HashMap<Key, EntityEdit> = HashMap::new();
                    let from = carts[id];
                    carts[id] =
                        (random(&mut rng, 5) > 0).then(|| (key, random(&mut rng, 63) as i32 + 1));
                    if let Some((from, _)) = from
                        && carts[id].is_none_or(|(to, _)| to != from)
                    {
                        let edit = entities.entry(from).or_default();
                        edit.remove.insert(uuid(id as i32));
                    }
                    if let Some((to, count)) = carts[id] {
                        entities.entry(to).or_default().add = vec![cart(id as i32, count)];
                    }
                    edit(entities, random(&mut rng, 2) == 0);
                }
                4..6 => {
                    let whole = vec![(key, there(&carts, key))];
                    save.save_entities_later(whole).unwrap();
                    let read = save.load_entities(key.0, key.1);
                    assert_eq!(sorted(read), there(&carts, key), "seed {seed}, {key:?}");
                }
                6 => again(&carts, random(&mut rng, 2) == 0),
                _ => drop(save.flush()),
            }
            // Whatever is queued, being written or has failed.
            let key = TRACKS[random(&mut rng, 4) as usize];
            let read = save.load_entities(key.0, key.1);
            assert_eq!(
                sorted(read),
                there(&carts, key),
                "seed {seed}, {key:?} read"
            );
        }
        let _ = save.flush();
        faults::set(&level, None);
        if seed % 3 == 0 {
            save.write_refused(true).unwrap();
            save.flush().unwrap();
        }
        while save.owes_records() || !save.unwritten_entities().is_empty() {
            assert!(seed % 3 > 0, "seed {seed}");
            again(&carts, true);
            save.flush().unwrap();
        }
        let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
        for key in TRACKS {
            assert_eq!(
                sorted(disk.load_entities(key.0, key.1)),
                there(&carts, key),
                "seed {seed}, {key:?} on the disk"
            );
        }
    }
}

/// A cart goes from A to B, but A's record cannot be written. The next job cannot even read it: it still has the cart, which
/// goes once it can be read again.
#[test]
fn a_removal_is_owed_until_the_record_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let (from, to) = ((31, 0), (32, 0));
    save.save_entities_later(vec![(from, vec![cart(1, 5)])])
        .unwrap();
    save.flush().unwrap();
    let refuse = |kind: Option<&'static str>| {
        let fault: Option<faults::Fault> = kind.map(|kind| {
            Arc::new(move |_: &Path, asked: &str, region: Key| asked == kind && region == (0, 0))
                as faults::Fault
        });
        faults::set(&level, fault);
    };
    let remove = HashSet::from([uuid(1)]);
    let left = EntityEdit {
        remove,
        add: Vec::new(),
    };
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(1, 5)],
    };
    refuse(Some("entities"));
    queue_job(
        &save,
        HashMap::from([(from, left), (to, came.clone())]),
        true,
    );
    save.flush().unwrap();
    // It may still be where it was, so it is not written where it goes.
    let now = || SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    assert!(now().load_entities(to.0, to.1).is_empty());
    assert_eq!(now().load_entities(from.0, from.1), [cart(1, 5)]);
    // A later try is told that it waits, so it is tried again.
    let edits = HashMap::from([(to, came.clone())]);
    let registered = save.register_edits(&edits);
    let mut write = save.nothing_to_write(None).unwrap();
    let (tell, done) = mpsc::channel();
    let job = Together {
        entities: edits,
        apart: true,
        done: Some(Box::new(move |result| tell.send(result).unwrap())),
    };
    registered.queued();
    write.together = Some(Running::new(job, registered));
    save.submit(write).unwrap();
    assert!(done.recv().unwrap().is_err());
    assert!(now().load_entities(to.0, to.1).is_empty());
    refuse(Some(faults::READ));
    queue_job(&save, HashMap::new(), true);
    save.flush().unwrap();
    refuse(None);
    assert!(save.owes_records());
    assert!(save.load_entities(from.0, from.1).is_empty());
    queue_job(&save, HashMap::from([(to, came)]), true);
    save.flush().unwrap();
    assert!(!save.owes_records());
    let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
    assert!(disk.load_entities(from.0, from.1).is_empty());
    assert_eq!(disk.load_entities(to.0, to.1), [cart(1, 5)]);
}

/// A region is let go while its write waits for the disk: that write counts, and what it sends afterwards does not.
#[test]
fn a_region_that_is_let_go_keeps_what_it_queued_and_queues_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let (from, to) = ((31, 0), (32, 0));
    save.save_entities_later(vec![(from, vec![cart(1, 5)])])
        .unwrap();
    save.flush().unwrap();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let fault: faults::Fault = Arc::new(move |_, kind, _| {
        if kind == "entities" {
            let _ = held.lock().unwrap().recv();
        }
        false
    });
    faults::set(&level, Some(fault));
    let moved = |from, to| {
        let left = EntityEdit {
            remove: HashSet::from([uuid(1)]),
            add: Vec::new(),
        };
        let came = EntityEdit {
            remove: HashSet::new(),
            add: vec![cart(1, 5)],
        };
        Together {
            entities: HashMap::from([(from, left), (to, came)]),
            apart: false,
            done: None,
        }
    };
    let fence = AtomicBool::new(false);
    save.save_together(moved(from, to), Some(&fence)).unwrap();
    fence.store(true, Ordering::Release);
    assert!(save.save_together(moved(to, from), Some(&fence)).is_err());
    assert!(save.load_entities(from.0, from.1).is_empty());
    assert_eq!(save.load_entities(to.0, to.1), [cart(1, 5)]);
    drop(release);
    assert!(save.wait_for_saves_together(Duration::from_secs(60)));
    faults::set(&level, None);
    let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
    assert!(disk.load_entities(from.0, from.1).is_empty());
    assert_eq!(disk.load_entities(to.0, to.1), [cart(1, 5)]);
}

#[test]
fn a_cut_off_record_is_copied_before_an_edit_writes_over_it() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    save.save_entities_later(vec![((0, 0), vec![cart(1, 5)])])
        .unwrap();
    save.flush().unwrap();
    drop(save);
    // The header's two sectors and the start of the record.
    let file = level.join("entities/r.0.0.mca");
    let cut = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    cut.set_len(8192 + 10).unwrap();
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(2, 1)],
    };
    queue_job(&save, HashMap::from([((0, 0), came)]), false);
    save.flush().unwrap();
    assert!(level.join("entities/c.0.0.corrupt").exists());
    assert_eq!(save.load_entities(0, 0), [cart(2, 1)]);
}

/// Two carts go to one chunk, one from the same file: that file's loss fails once, so neither is added there.
#[test]
fn nothing_is_added_to_a_file_whose_loss_failed() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let (near, to, far) = ((0, 0), (1, 0), (32, 0));
    save.save_entities_later(vec![(near, vec![cart(1, 5)]), (far, vec![cart(2, 3)])])
        .unwrap();
    save.flush().unwrap();
    let first = AtomicBool::new(true);
    let fault: faults::Fault = Arc::new(move |_, kind, region| {
        kind == "entities" && region == (0, 0) && first.swap(false, Ordering::AcqRel)
    });
    faults::set(&level, Some(fault));
    let left = |id| EntityEdit {
        remove: HashSet::from([uuid(id)]),
        add: Vec::new(),
    };
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(1, 5), cart(2, 3)],
    };
    let edits = HashMap::from([(near, left(1)), (far, left(2)), (to, came)]);
    queue_job(&save, edits, true);
    save.flush().unwrap();
    faults::set(&level, None);
    let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
    assert_eq!(disk.load_entities(near.0, near.1), [cart(1, 5)]);
    assert!(disk.load_entities(to.0, to.1).is_empty());
}

/// An idle level is closed while the disk hangs: queuing its last save does not wait for that.
#[test]
fn a_close_that_is_only_queued_does_not_wait_for_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let fault: faults::Fault = Arc::new(move |_, _, _| {
        let _ = held.lock().unwrap().recv();
        false
    });
    faults::set(&level, Some(fault));
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(1, 5)],
    };
    queue_job(&save, HashMap::from([((0, 0), came)]), false);
    let before = std::time::Instant::now();
    save.write_refused(false).unwrap();
    assert!(before.elapsed() < Duration::from_secs(30));
    drop(release);
    save.flush().unwrap();
    faults::set(&level, None);
}

/// A cart moves within one file and one of the two records cannot be written: neither changes.
#[test]
fn a_record_that_cannot_be_written_holds_back_the_others_of_its_file() {
    for refused in [(0, 0), (1, 0)] {
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path().join("level");
        let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
        save.save_entities_later(vec![((0, 0), vec![cart(1, 5)])])
            .unwrap();
        save.flush().unwrap();
        let fault: faults::Fault =
            Arc::new(move |_, kind, chunk| kind == faults::RECORD && chunk == refused);
        faults::set(&level, Some(fault));
        let left = EntityEdit {
            remove: HashSet::from([uuid(1)]),
            add: Vec::new(),
        };
        let came = EntityEdit {
            remove: HashSet::new(),
            add: vec![cart(1, 5)],
        };
        queue_job(&save, HashMap::from([((0, 0), left), ((1, 0), came)]), true);
        save.flush().unwrap();
        faults::set(&level, None);
        let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
        assert_eq!(disk.load_entities(0, 0), [cart(1, 5)], "{refused:?}");
        assert!(disk.load_entities(1, 0).is_empty(), "{refused:?}");
    }
}

/// A record too large for the region file has a file of its own, which stays as it was when another record of the job
/// cannot be written.
#[test]
fn a_record_that_cannot_be_written_leaves_an_oversized_one_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let large = |mut seed| {
        let data = (0..300_000).map(|_| random(&mut seed, 1 << 31) as i32);
        let data = item("stone", 1, vec![("data", Tag::IntArray(data.collect()))]);
        entity(2, "large", vec![data], vec![])
    };
    save.save_entities_later(vec![((0, 0), vec![large(1)]), ((1, 0), vec![cart(1, 5)])])
        .unwrap();
    save.flush().unwrap();
    let external = level.join("entities/c.0.0.mcc");
    let before = std::fs::read(&external).unwrap();
    let fault: faults::Fault = Arc::new(|_, kind, chunk| kind == faults::RECORD && chunk == (1, 0));
    faults::set(&level, Some(fault));
    let changed = EntityEdit {
        remove: HashSet::from([uuid(2)]),
        add: vec![large(2)],
    };
    let left = EntityEdit {
        remove: HashSet::from([uuid(1)]),
        add: Vec::new(),
    };
    queue_job(
        &save,
        HashMap::from([((0, 0), changed), ((1, 0), left)]),
        false,
    );
    let _ = save.flush();
    assert_eq!(std::fs::read(&external).unwrap(), before);
    faults::set(&level, None);
}

/// A cart was not written and its removal is still on its way: a level closing then does not write it after that.
#[test]
fn a_close_does_not_write_what_was_refused_past_an_edit_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    faults::set(&level, Some(Arc::new(|_, kind, _| kind == "entities")));
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(1, 5)],
    };
    queue_job(&save, HashMap::from([((0, 0), came)]), false);
    let _ = save.flush();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let fault: faults::Fault = Arc::new(move |_, _, _| {
        let _ = held.lock().unwrap().recv();
        false
    });
    faults::set(&level, Some(fault));
    let gone = EntityEdit {
        remove: HashSet::from([uuid(1)]),
        add: Vec::new(),
    };
    queue_job(&save, HashMap::from([((0, 0), gone)]), false);
    save.write_refused(false).unwrap();
    drop(release);
    save.flush().unwrap();
    faults::set(&level, None);
    let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
    assert!(disk.load_entities(0, 0).is_empty());
}

/// The record that an edit writes says that its mobs saved their effects' modifiers, so
/// those that an earlier build wrote into it are marked one by one.
#[test]
fn an_edit_marks_the_effects_that_an_earlier_build_left_in_the_record() {
    let tmp = tempfile::tempdir().unwrap();
    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let pig = |marked: bool| {
        let mut fields = vec![
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(vec![0, 0, 0, 1])),
            ("active_effects", Tag::List(vec![])),
        ];
        if marked {
            let mark = crate::entity_nbt::EFFECTS_WITHOUT_MODIFIERS;
            fields.push((mark, Tag::Byte(1)));
        }
        Tag::compound(fields)
    };
    let mut old = entity_record((0, 0), vec![pig(false)]);
    let Tag::Compound(root) = &mut old.tag else {
        unreachable!();
    };
    root.remove(&EFFECT_MODIFIERS_SAVED.into()).unwrap();
    save.write_records_fenced(
        "entities",
        vec![((0, 0), Some(old))],
        writes::Wait::All,
        None,
    )
    .unwrap();
    let edit = EntityEdit {
        remove: HashSet::new(),
        add: vec![cart(2, 5)],
    };
    queue_job(&save, HashMap::from([((0, 0), edit)]), false);
    save.flush().unwrap();
    let record = save.read_record("entities", 0, 0).unwrap();
    assert_eq!(record.tag.get(EFFECT_MODIFIERS_SAVED), Some(&Tag::Byte(1)));
    assert_eq!(
        sorted(save.load_entities(0, 0)),
        vec![pig(true), cart(2, 5)]
    );
}

#[test]
fn a_whole_record_cannot_pass_an_edit_waiting_for_submission() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), crate::save::LevelShape::OVERWORLD);
    let (a, b) = ((31, 0), (32, 0));
    save.save_entities(vec![(a, vec![cart(1, 5)])]).unwrap();
    let entities = HashMap::from([
        (
            a,
            EntityEdit {
                remove: HashSet::from([uuid(1)]),
                ..Default::default()
            },
        ),
        (
            b,
            EntityEdit {
                add: vec![cart(1, 5)],
                ..Default::default()
            },
        ),
    ]);
    // Pause the move between registration and submission. A later snapshot
    // of the destination must replace it, even if the cart has moved again.
    let turn = save.together.lock().unwrap();
    let registered = save.register_edits(&entities);
    let (tell, ready) = mpsc::channel();
    let waiting = tell.clone();
    faults::set(
        &level,
        Some(Arc::new(move |_, kind, _| {
            if kind == "waiting for entity submission" {
                waiting.send(()).unwrap();
            }
            false
        })),
    );
    std::thread::scope(|scope| {
        let save = &save;
        scope.spawn(move || {
            save.save_entities(vec![(b, vec![cart(2, 4)])]).unwrap();
            let _ = tell.send(());
        });
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        faults::set(&level, None);
        submit_job(save, entities, false, registered);
        drop(turn);
    });
    save.flush().unwrap();
    let disk = SaveDir::new(level, crate::save::LevelShape::OVERWORLD);
    assert!(disk.try_load_entities(a.0, a.1).unwrap().is_empty());
    assert_eq!(disk.load_entities(b.0, b.1), [cart(2, 4)]);
}

/// A mod's entity, whose mob riders have a list of their own.
fn robot(id: i32, riders: Vec<Tag>, mobs: Vec<Tag>) -> Tag {
    let mut robot = entity(id, "robot", vec![], riders);
    if let Tag::Compound(fields) = &mut robot {
        fields.insert("id".into(), Tag::String("mymod:robot".into()));
        if !mobs.is_empty() {
            fields.insert("HorizonMobPassengers".into(), Tag::List(mobs));
        }
    }
    robot
}

#[test]
fn riders_of_a_mods_entity_stay_in_the_list_they_were_in() {
    let mob = |id, riders| entity(id, "mob", vec![], riders);
    let inner = |mobs| robot(2, vec![mob(7, vec![])], mobs);
    let tree = robot(
        1,
        vec![inner(vec![mob(3, vec![]), mob(4, vec![])])],
        vec![mob(5, vec![mob(6, vec![])]), mob(8, vec![])],
    );
    // Only a mod's entity has that list: elsewhere the key is data nobody reads.
    let mut cart = mob(9, vec![]);
    if let Tag::Compound(fields) = &mut cart {
        let other = Tag::List(vec![mob(3, vec![])]);
        fields.insert("HorizonMobPassengers".into(), other);
    }
    let mut ids = HashSet::new();
    tree_uuids(&tree, &mut ids);
    assert_eq!(ids, (1..=8).map(uuid).collect());
    let mut ids = HashSet::new();
    tree_uuids(&cart, &mut ids);
    assert_eq!(ids, HashSet::from([uuid(9)]));
    let edit = EntityEdit {
        remove: HashSet::from([uuid(3), uuid(5)]),
        add: vec![],
    };
    let stored = vec![tree, cart.clone()];
    let (_, full) = edited(&[StoredEdit { stored, edit }]).remove(0);
    let left = robot(1, vec![inner(vec![mob(4, vec![])])], vec![mob(8, vec![])]);
    assert_eq!(full, [left, cart, mob(6, vec![])]);
}
