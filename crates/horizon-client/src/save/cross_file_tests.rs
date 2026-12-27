//! Interrupt an integrated autosave between file commits. A child exits without
//! running Drop (in particular, without draining either writer). The parent
//! opens both dimensions from disk, never from the writer's pending map.
use super::backend_tests::{biomes, registry};
use super::together::{EntityEdit, Together, faults};
use super::*;
use std::process::{Command, exit};

const CUT: &str = "HORIZON_TEST_AUTOSAVE_CUT";
const INTERRUPTED: i32 = 73;
const OVERWORLD: &str = "minecraft:overworld";
const NETHER: &str = "minecraft:the_nether";
const PLAYER: [i32; 4] = [0, 0, 0, 1];
const CART: [i32; 4] = [0, 0, 0, 2];
const RIDER: [i32; 4] = [0, 0, 0, 3];
const ENTRY: [f64; 3] = [8.5, 65.0, 8.5];
const EXIT: [f64; 3] = [1.5, 70.0, 1.5];

fn levels(root: &Path) -> (SaveDir, SaveDir) {
    (
        SaveDir::for_world(root, OVERWORLD, LevelShape::OVERWORLD).unwrap(),
        SaveDir::for_world(root, NETHER, LevelShape::NETHER).unwrap(),
    )
}

fn cart(at: [f64; 3]) -> Tag {
    let passenger = Tag::compound([
        ("id", string("minecraft:pig")),
        ("UUID", uuid_tag(RIDER)),
        ("Pos", doubles(&at)),
    ]);
    Tag::compound([
        ("id", string("minecraft:minecart")),
        ("UUID", uuid_tag(CART)),
        ("Pos", doubles(&at)),
        ("Passengers", Tag::List(vec![passenger])),
    ])
}

/// Stop this dimension's FIFO after its terrain commit, with its entity
/// update queued behind it. Other dimensions and level.dat can still land.
fn hold_after_terrain(save: &SaveDir, chunk: Chunk, entities: Vec<Tag>) -> mpsc::Sender<()> {
    let (reached, terrain) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    save.save_later_with_poi_claims_on_persisted(
        &[Arc::new(chunk)],
        registry(),
        biomes(),
        None,
        None,
        Some(Box::new(move || {
            reached.send(()).unwrap();
            let _ = wait.recv();
        })),
    )
    .unwrap();
    save.save_entities_later(vec![((0, 0), entities)]).unwrap();
    terrain
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    resume
}

fn interrupt(root: &Path, cut: &str) -> ! {
    fs::create_dir(root).unwrap();
    let (source, destination) = levels(root);
    let mut level = Level {
        name: "before".into(),
        player_uuid: Some(PLAYER),
        position: Some(ENTRY),
        dimension: OVERWORLD.into(),
        ..Level::default()
    };
    level.write(root).unwrap();
    for save in [&source, &destination] {
        save.save(&[Arc::new(Chunk::empty(0, 0))], registry(), biomes())
            .unwrap();
    }
    source
        .save_entities(vec![((0, 0), vec![cart(ENTRY)])])
        .unwrap();

    // Independent dimension writers can finish in either order. The player
    // travelled separately from the occupied minecart.
    let release_source = hold_after_terrain(&source, Chunk::empty(0, 0), vec![]);
    let mut exit_chunk = Chunk::empty(0, 0);
    exit_chunk.set(1, 69, 1, 1);
    let release_destination = if matches!(cut, "source-first" | "metadata-first") {
        // Hold the previous terrain commit so even the new chunk is pending.
        let release = hold_after_terrain(&destination, Chunk::empty(0, 0), vec![]);
        destination
            .save_later(&[Arc::new(exit_chunk)], registry(), biomes())
            .unwrap();
        destination
            .save_entities_later(vec![((0, 0), vec![cart(EXIT)])])
            .unwrap();
        release
    } else {
        hold_after_terrain(&destination, exit_chunk, vec![cart(EXIT)])
    };
    if cut == "terrain" {
        exit(INTERRUPTED);
    }
    if cut == "destination-first" {
        drop(release_destination);
        destination.flush_durable().unwrap();
        exit(INTERRUPTED);
    }
    drop(release_source);
    source.flush_durable().unwrap();
    if cut == "source-first" {
        exit(INTERRUPTED);
    }
    if cut != "metadata-first" {
        drop(release_destination);
        destination.flush_durable().unwrap();
    }
    if cut == "regions" {
        exit(INTERRUPTED);
    }

    // build_dat writes the integrated owner synchronously, then the autosave
    // passes the remaining level.dat to its independent metadata writer.
    level.name = "after".into();
    level.position = Some(EXIT);
    level.dimension = NETHER.into();
    let dat = level.build_dat(root, true, false, false).unwrap();
    if cut == "player" {
        exit(INTERRUPTED);
    }
    let mut metadata = DatWrites::default();
    metadata.write(dat).unwrap();
    metadata.flush().unwrap();
    exit(INTERRUPTED);
}

fn check_tree(save: &SaveDir, position: [f64; 3]) -> usize {
    let entities = save.try_load_entities(0, 0).unwrap();
    if entities.is_empty() {
        assert!(save.read_record("entities", 0, 0).is_none());
        return 0;
    }
    let [mount] = entities.as_slice() else {
        panic!("extra top-level entities: {entities:?}");
    };
    assert_eq!(uuid_from_tag(mount.get("UUID")), Some(CART));
    assert_eq!(read_doubles(mount.get("Pos")), Some(position));
    let Some(Tag::List(passengers)) = mount.get("Passengers") else {
        panic!("cart lost its rider");
    };
    let [rider] = passengers.as_slice() else {
        panic!("expected exactly one rider");
    };
    assert_eq!(uuid_from_tag(rider.get("UUID")), Some(RIDER));
    assert_eq!(read_doubles(rider.get("Pos")), Some(position));
    assert!(rider.get("Passengers").is_none());
    1
}

#[test]
#[ignore = "daily"]
fn autosave_across_dimensions() {
    if let Ok(cut) = std::env::var(CUT) {
        interrupt(Path::new("world"), &cut);
    }
    // The two mixed entity generations below are reproducers, not a recovery
    // policy. Removing the old tree first loses both UUIDs. Committing the new
    // tree first leaves both UUIDs in *each* dimension. Neither order alone
    // can guarantee exactly one tree after a restart.
    for (cut, exit_block, trees, player, metadata) in [
        ("terrain", 1, (1, 0), OVERWORLD, "before"),
        ("destination-first", 1, (1, 1), OVERWORLD, "before"),
        ("source-first", 0, (0, 0), OVERWORLD, "before"),
        ("regions", 1, (0, 1), OVERWORLD, "before"),
        ("player", 1, (0, 1), NETHER, "before"),
        ("metadata-first", 0, (0, 0), NETHER, "after"),
        ("complete", 1, (0, 1), NETHER, "after"),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "save::cross_file_tests::autosave_across_dimensions",
                "--nocapture",
            ])
            .current_dir(scratch.path())
            .env(CUT, cut)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(INTERRUPTED), "{cut}");
        let root = scratch.path().join("world");
        let (source, destination) = levels(&root);
        let chunk = destination.load(0, 0, registry(), biomes()).unwrap();
        assert_eq!(chunk.get(1, 69, 1), exit_block, "{cut}");
        assert!(source.load(0, 0, registry(), biomes()).is_some());
        assert_eq!(
            (check_tree(&source, ENTRY), check_tree(&destination, EXIT)),
            trees,
            "{cut}"
        );

        // Check the current files too: a successful fallback to _old would
        // otherwise mask corruption at a cut.
        let dat = read_dat(&root.join("level.dat")).unwrap();
        assert_eq!(
            text(dat.get("Data").unwrap().get("LevelName")).as_deref(),
            Some(metadata),
            "{cut}"
        );
        let file = crate::lan::playerdata::path(&root, 1);
        let owner = read_player_dat(&file).unwrap();
        assert_eq!(uuid_from_tag(owner.get("UUID")), Some(PLAYER));
        assert!(owner.get("RootVehicle").is_none());
        let reopened = Level::read(&root).unwrap();
        assert_eq!(reopened.player_uuid, Some(PLAYER));
        assert_eq!(reopened.dimension, player, "{cut}");
        assert_eq!(
            reopened.position,
            Some(if player == NETHER { EXIT } else { ENTRY }),
            "{cut}"
        );
    }
}

fn queue_cross_file_move(save: &SaveDir, entities: HashMap<(i32, i32), EntityEdit>, apart: bool) {
    save.save_together(
        Together {
            entities,
            apart,
            done: None,
        },
        None,
    )
    .unwrap();
}

/// A server killed between the two region files of a moved cart leaves the move half done: the source file no
/// longer has it and the destination file never got it. Reopening the files shows readable regions, the staying cart
/// with its rider still attached, and neither the moved cart nor its rider (#25473).
#[test]
fn an_interrupted_move_between_region_files_loses_the_cart_and_rider_on_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level");
    let save = SaveDir::new(level.clone(), LevelShape::OVERWORLD);
    let (from, to) = ((31, 0), (32, 0));
    let rider = |id| {
        Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", uuid_tag([0, 0, 0, id])),
        ])
    };
    let cart = |id, name: &str, count, rider_id| {
        Tag::compound([
            ("id", Tag::String("minecraft:chest_minecart".into())),
            ("UUID", uuid_tag([0, 0, 0, id])),
            ("CustomName", Tag::String(name.into())),
            (
                "Items",
                Tag::List(vec![Tag::compound([
                    ("id", Tag::String("stone".into())),
                    ("count", Tag::Int(count)),
                ])]),
            ),
            ("Passengers", Tag::List(vec![rider(rider_id)])),
        ])
    };
    let stays = cart(10, "stays", 3, 11);
    let moved = cart(1, "moved", 5, 2);
    save.save_entities_later(vec![(from, vec![stays.clone(), moved.clone()])])
        .unwrap();
    save.flush().unwrap();
    let fault: faults::Fault = Arc::new(|_, kind, region| kind == "entities" && region == (1, 0));
    faults::set(&level, Some(fault));
    let left = EntityEdit {
        remove: HashSet::from([[0, 0, 0, 1], [0, 0, 0, 2]]),
        add: Vec::new(),
    };
    let came = EntityEdit {
        remove: HashSet::new(),
        add: vec![moved],
    };
    queue_cross_file_move(&save, HashMap::from([(from, left), (to, came)]), true);
    save.flush().unwrap();
    faults::set(&level, None);
    // What a restart reads: the source file committed without it, and the destination file did not get it.
    let disk = SaveDir::new(level, LevelShape::OVERWORLD);
    let source = disk.load_entities(from.0, from.1);
    assert_eq!(source, [stays]);
    assert_eq!(
        source[0].get("Passengers"),
        Some(&Tag::List(vec![rider(11)]))
    );
    assert!(disk.load_entities(to.0, to.1).is_empty());
}

fn cow() -> Tag {
    Tag::compound([
        ("id", string("minecraft:cow")),
        ("UUID", uuid_tag([0, 0, 0, 4])),
    ])
}

fn refuse_region(save: &SaveDir, x: i32) {
    faults::set(
        &save.root,
        Some(Arc::new(move |_, kind, region| {
            kind == "entities" && region == (x, 0)
        })),
    );
}

fn refused_cart_transfer(root: &Path) -> SaveDir {
    let save = SaveDir::new(root.to_owned(), LevelShape::OVERWORLD);
    let source = (0, 0);
    save.save_entities(vec![(source, vec![cart(ENTRY)])])
        .unwrap();
    refuse_region(&save, 1);
    assert!(
        save.save_merged_entities(
            vec![(source, vec![cow()]), ((32, 0), vec![cart(EXIT)])],
            HashMap::from([(source, vec![cart(ENTRY)])]),
            true,
            None,
            None,
        )
        .is_err()
    );
    save
}

// A new reader sees only the disk, even while the writer owes a replacement.
fn on_disk(save: &SaveDir, x: i32) -> Vec<Tag> {
    SaveDir::new(save.root.clone(), LevelShape::OVERWORLD)
        .try_load_entities(x, 0)
        .unwrap()
}

fn retry_unblocked(save: &SaveDir) {
    faults::set(&save.root, None);
    save.write_refused(true).unwrap();
    save.flush().unwrap();
    assert!(!save.owes_records());
}

#[test]
fn moving_the_only_tree_keeps_it_through_a_refused_empty_record_retry() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let source = (0, 0);
    save.save_entities(vec![(source, vec![cart(ENTRY)])])
        .unwrap();
    let old = save.try_load_entities(0, 0).unwrap();
    refuse_region(&save, 1);
    assert!(
        save.save_merged_entities(
            vec![(source, vec![]), ((32, 0), vec![cart(EXIT)])],
            HashMap::from([(source, old)]),
            true,
            None,
            None,
        )
        .is_err()
    );
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    // The pending deletion is the live view. A retry while the destination
    // is still blocked must keep the fallback on disk, invisible to loads.
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    save.write_refused(true).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    assert!(on_disk(&save, 32).is_empty());
    retry_unblocked(&save);
    assert!(on_disk(&save, 0).is_empty());
    assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
}

#[test]
fn an_empty_source_keeps_its_refused_cart_until_retry() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    save.save_entities_later(vec![((0, 0), vec![])]).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    assert!(on_disk(&save, 32).is_empty());
    retry_unblocked(&save);
    assert!(on_disk(&save, 0).is_empty());
    assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
}

#[test]
fn a_second_merge_keeps_both_the_old_and_new_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    let old = save.try_load_entities(0, 0).unwrap();
    assert_eq!(old, [cow()]);
    let sheep = Tag::compound([("id", string("minecraft:sheep"))]);
    let moved = vec![cart(EXIT), cow()];
    assert!(
        save.save_merged_entities(
            vec![((0, 0), vec![sheep.clone()]), ((32, 0), moved.clone())],
            HashMap::from([((0, 0), old)]),
            true,
            None,
            None,
        )
        .is_err()
    );
    let source = on_disk(&save, 0);
    assert_eq!(source.len(), 3);
    for tree in [sheep.clone(), cart(ENTRY), cow()] {
        assert!(source.contains(&tree), "{source:?}");
    }
    assert!(on_disk(&save, 32).is_empty());
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [sheep]);
    assert_eq!(on_disk(&save, 32), moved);
}

#[test]
fn registering_a_destination_replacement_does_not_settle_the_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    let register = |x, tree| {
        let key = (x, 0);
        let record = Record::Tag(Arc::new(entity_record(key, vec![tree])));
        save.register(Folder::Entities, vec![(key, record)], vec![])
            .unwrap()
    };
    let source = register(0, cow());
    let new = cart([513.5, 65.0, 8.5]);
    let destination = register(32, new.clone());
    // Let the writer see the new sequence before it can write that record.
    save.submit(source).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
    save.submit(destination).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
    assert!(on_disk(&save, 32).is_empty());
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [cow()]);
    assert_eq!(on_disk(&save, 32), [new]);
}

#[test]
fn a_refused_cart_redirected_to_a_third_file_survives_failed_gains() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    refuse_region(&save, 2);
    let new = cart([1025.5, 65.0, 8.5]);
    let remove = EntityEdit {
        remove: HashSet::from([CART, RIDER]),
        add: vec![],
    };
    let add = EntityEdit {
        remove: HashSet::new(),
        add: vec![new.clone()],
    };
    queue_cross_file_move(
        &save,
        HashMap::from([((32, 0), remove), ((64, 0), add)]),
        true,
    );
    let check = || {
        save.flush().unwrap();
        assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
        assert!(on_disk(&save, 32).is_empty());
        assert!(on_disk(&save, 64).is_empty());
    };
    check();
    save.write_refused(true).unwrap();
    check();
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [cow()]);
    assert!(on_disk(&save, 32).is_empty());
    assert_eq!(on_disk(&save, 64), [new]);
}

#[test]
fn a_split_cart_and_rider_restore_only_the_member_that_failed() {
    let entity = |kind: &str, id, pos: [f64; 3]| {
        Tag::compound([
            ("id", string(kind)),
            ("UUID", uuid_tag(id)),
            ("Pos", doubles(&pos)),
        ])
    };
    for (lost, kept) in [
        (("minecraft:minecart", CART), ("minecraft:pig", RIDER)),
        (("minecraft:pig", RIDER), ("minecraft:minecart", CART)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
        save.save_entities(vec![((0, 0), vec![cart(ENTRY)])])
            .unwrap();
        refuse_region(&save, 1);
        let refused = entity(lost.0, lost.1, EXIT);
        let saved = entity(kept.0, kept.1, EXIT);
        assert!(
            save.save_merged_entities(
                vec![
                    ((0, 0), vec![cow()]),
                    ((32, 0), vec![refused.clone()]),
                    ((64, 0), vec![saved.clone()]),
                ],
                HashMap::from([((0, 0), vec![cart(ENTRY)])]),
                true,
                None,
                None,
            )
            .is_err()
        );
        assert_eq!(on_disk(&save, 0), [cow(), entity(lost.0, lost.1, ENTRY)]);
        assert!(on_disk(&save, 32).is_empty());
        assert_eq!(on_disk(&save, 64), std::slice::from_ref(&saved));
        retry_unblocked(&save);
        assert_eq!(on_disk(&save, 0), [cow()]);
        assert_eq!(on_disk(&save, 32), [refused]);
        assert_eq!(on_disk(&save, 64), [saved]);
    }
}

#[test]
fn a_refused_transfer_does_not_block_another_chunk_in_the_source_region() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    let pig = Tag::compound([
        ("id", string("minecraft:pig")),
        ("UUID", uuid_tag([0, 0, 0, 9])),
    ]);
    let edit = EntityEdit {
        remove: HashSet::new(),
        add: vec![pig.clone()],
    };
    queue_cross_file_move(&save, HashMap::from([((1, 0), edit)]), true);
    save.flush().unwrap();
    faults::set(dir.path(), None);
    let disk = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    assert_eq!(disk.load_entities(1, 0), [pig]);
    assert!(disk.load_entities(0, 0).contains(&cart(ENTRY)));
    assert!(save.owes_records());
}

#[test]
fn a_refused_transfer_survives_a_save_of_the_source_alone() {
    let dir = tempfile::tempdir().unwrap();
    let save = refused_cart_transfer(dir.path());
    let other = Tag::compound([("id", string("minecraft:sheep"))]);
    save.save_entities_later(vec![((0, 0), vec![other.clone()])])
        .unwrap();
    save.flush().unwrap();
    faults::set(dir.path(), None);
    let read = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    assert_eq!(read().load_entities(0, 0), [other.clone(), cart(ENTRY)]);
    save.write_refused(true).unwrap();
    save.flush().unwrap();
    assert_eq!(read().load_entities(0, 0), [other]);
    assert_eq!(read().load_entities(32, 0), [cart(EXIT)]);
}
