//! Interrupt a save between file commits. A child exits without running Drop
//! or draining the writers. The parent reopens the files from disk.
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

fn snapshot(test: &str, cut: &str) -> tempfile::TempDir {
    let scratch = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            &format!("save::cross_file_tests::{test}"),
            "--nocapture",
        ])
        .current_dir(scratch.path())
        .env(CUT, cut)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(INTERRUPTED), "{cut}");
    scratch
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
        let scratch = snapshot("autosave_across_dimensions", cut);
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

// Keep both records populated so a missing or unreadable record can never
// pass as an empty chunk. In an external record the cow alone needs a .mcc.
fn resident(x: i32, external: Option<i32>) -> Tag {
    use horizon_core::random::{RandomSource, XoroshiroRandom};
    let mut random = XoroshiroRandom::new(1);
    let len = if Some(x) == external { 300_000 } else { 0 };
    Tag::compound([
        ("id", string("minecraft:cow")),
        ("UUID", uuid_tag([0, 0, 0, 4 + x])),
        (
            "data",
            Tag::IntArray((0..len).map(|_| random.next_int()).collect()),
        ),
    ])
}

fn interrupt_move(cut: &str, to: i32, external: Option<i32>, arrival: [f64; 3]) -> ! {
    let root = Path::new("world");
    fs::create_dir(root).unwrap();
    let save = SaveDir::new(root.into(), LevelShape::OVERWORLD);
    save.save_entities(vec![
        ((0, 0), vec![resident(0, external), cart(ENTRY)]),
        ((to, 0), vec![resident(to, external)]),
    ])
    .unwrap();
    if let Some(x) = external {
        assert!(root.join(format!("entities/c.{x}.0.mcc")).is_file());
    }

    if cut != "complete" {
        faults::set(
            root,
            Some(Arc::new(move |_, kind, key| {
                let stop = match external {
                    // The .mcc was replaced, but the region header still
                    // points at the old inline record in the other chunk.
                    Some(x) => kind == faults::RECORD && key == (x, 0),
                    // The source committed. The other file is about to be written.
                    None => kind == "entities" && key == (to >> 5, 0),
                };
                if stop {
                    exit(INTERRUPTED);
                }
                false
            })),
        );
    }
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits
        .entry((0, 0))
        .or_default()
        .remove
        .extend([CART, RIDER]);
    edits.entry((to, 0)).or_default().add.push(cart(arrival));
    queue_cross_file_move(&save, edits, false);
    save.flush_durable().unwrap();
    assert_eq!(cut, "complete", "missed interruption");
    exit(INTERRUPTED);
}

/// Record the mixed generations seen on restart (#25473). Losing the source
/// first loses both UUIDs. An external destination can instead expose the new
/// tree while the old one is still present, with the rider on both carts.
#[test]
#[ignore = "daily"]
fn restart_during_a_cart_move() {
    let cases = [
        ("between-files", 32, None, (false, false)),
        ("external-source", 1, Some(0), (false, false)),
        ("external-destination", 1, Some(1), (true, true)),
        ("complete", 32, None, (false, true)),
    ];
    let arrival = |x: i32| [f64::from(x) * 16.0 + 1.5, 70.0, 1.5];
    if let Ok(cut) = std::env::var(CUT) {
        let (_, to, external, _) = cases.into_iter().find(|c| c.0 == cut).unwrap();
        interrupt_move(&cut, to, external, arrival(to));
    }
    for (cut, to, external, (source, destination)) in cases {
        let scratch = snapshot("restart_during_a_cart_move", cut);
        let disk = SaveDir::new(scratch.path().join("world"), LevelShape::OVERWORLD);
        for (x, position, present) in [(0, ENTRY, source), (to, arrival(to), destination)] {
            let trees = disk.try_load_entities(x, 0).unwrap();
            assert_eq!(trees.len(), 1 + usize::from(present), "{cut}, chunk {x}");
            assert!(trees.contains(&resident(x, external)), "{cut}, chunk {x}");
            if present {
                assert!(trees.contains(&cart(position)), "{cut}, chunk {x}");
            }
        }
    }
}

/// The writer gets a reported error and can recover before flush returns.
/// A process killed between file commits would not get that opportunity.
#[test]
fn a_refused_move_preserves_the_loaded_cart_and_rider_until_retry() {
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
        add: vec![moved.clone()],
    };
    queue_cross_file_move(&save, HashMap::from([(from, left), (to, came)]), true);
    save.flush().unwrap();
    faults::set(&level, None);
    assert_eq!(on_disk(&save, from.0), [stays.clone(), moved.clone()]);
    assert!(on_disk(&save, to.0).is_empty());
    assert_eq!(
        save.try_load_entities(from.0, 0).unwrap(),
        std::slice::from_ref(&stays)
    );
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, from.0), [stays]);
    assert_eq!(on_disk(&save, to.0), [moved]);
}

#[test]
fn a_moved_item_survives_repeated_refusals_and_a_whole_source_save() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let id = [0, 0, 0, 7];
    let sword = |x| {
        Tag::compound([
            ("id", string("minecraft:item")),
            ("UUID", uuid_tag(id)),
            ("Pos", doubles(&[x, 65.0, 0.5])),
            (
                "Item",
                Tag::compound([
                    ("id", string("minecraft:diamond_sword")),
                    ("count", Tag::Int(1)),
                ]),
            ),
        ])
    };
    save.save_entities(vec![((0, 0), vec![sword(0.5)])])
        .unwrap();
    refuse_region(&save, 1);
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits.entry((0, 0)).or_default().remove.insert(id);
    edits.entry((32, 0)).or_default().add.push(sword(512.5));
    queue_cross_file_move(&save, edits, false);
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [sword(0.5)]);
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    save.save_entities_later(vec![((0, 0), vec![cow()])])
        .unwrap();
    for _ in 0..2 {
        save.write_refused(true).unwrap();
        save.flush().unwrap();
        assert_eq!(save.try_load_entities(0, 0).unwrap(), [cow()]);
        assert_eq!(on_disk(&save, 0), [cow(), sword(0.5)]);
        assert!(on_disk(&save, 32).is_empty());
    }
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [cow()]);
    assert_eq!(on_disk(&save, 32), [sword(512.5)]);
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

fn pause_before_refusal(
    save: &SaveDir,
    fail_on: &'static str,
    x: i32,
) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (tell, reached) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    faults::set(
        &save.root,
        Some(Arc::new(move |_, kind, region| {
            if kind != fail_on || region != (x, 0) {
                return false;
            }
            tell.send(()).unwrap();
            let _ = wait
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(30));
            true
        })),
    );
    (reached, resume)
}

fn queue_cart_move(save: &SaveDir) {
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits
        .entry((0, 0))
        .or_default()
        .remove
        .extend([CART, RIDER]);
    edits.entry((32, 0)).or_default().add.push(cart(EXIT));
    queue_cross_file_move(save, edits, false);
}

#[test]
fn a_refused_whole_source_still_protects_the_next_move() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    save.save_entities(vec![((0, 0), vec![cart(ENTRY)])])
        .unwrap();
    refuse_region(&save, 0);
    assert!(
        save.save_entities(vec![((0, 0), vec![cow(), cart(ENTRY)])])
            .is_err()
    );
    refuse_region(&save, 1);
    queue_cart_move(&save);
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
    assert_eq!(save.try_load_entities(0, 0).unwrap(), [cow()]);
    assert!(on_disk(&save, 32).is_empty());
    save.write_refused(true).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [cow()]);
    assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
}

#[test]
fn successive_moves_from_one_source_preserve_both_refused_trees() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    save.save_entities(vec![((0, 0), vec![cart(ENTRY), cow()])])
        .unwrap();
    faults::set(
        dir.path(),
        Some(Arc::new(|_, kind, region| {
            kind == "entities" && matches!(region, (1, 0) | (2, 0))
        })),
    );
    let check = || {
        save.flush().unwrap();
        let source = on_disk(&save, 0);
        assert_eq!(source.len(), 2);
        assert!(source.contains(&cart(ENTRY)));
        assert!(source.contains(&cow()));
        assert!(on_disk(&save, 32).is_empty());
        assert!(on_disk(&save, 64).is_empty());
    };
    queue_cart_move(&save);
    check();
    assert_eq!(save.try_load_entities(0, 0).unwrap(), [cow()]);
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits.entry((0, 0)).or_default().remove.insert([0, 0, 0, 4]);
    edits.entry((64, 0)).or_default().add.push(cow());
    queue_cross_file_move(&save, edits, true);
    check();
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    save.write_refused(true).unwrap();
    check();
    retry_unblocked(&save);
    assert!(on_disk(&save, 0).is_empty());
    assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
    assert_eq!(on_disk(&save, 64), [cow()]);
    save.ensure_durable().unwrap();
}

#[test]
fn removing_a_refused_arrival_retires_its_source_copy() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    save.save_entities(vec![((0, 0), vec![cart(ENTRY)])])
        .unwrap();
    refuse_region(&save, 1);
    queue_cart_move(&save);
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    faults::set(dir.path(), None);
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits
        .entry((32, 0))
        .or_default()
        .remove
        .extend([CART, RIDER]);
    queue_cross_file_move(&save, edits, false);
    save.flush().unwrap();
    assert!(on_disk(&save, 0).is_empty());
    assert!(on_disk(&save, 32).is_empty());
    save.ensure_durable().unwrap();
}

#[test]
fn a_retried_removal_stays_hidden_while_another_gain_is_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    save.save_entities(vec![((0, 0), vec![cart(ENTRY)])])
        .unwrap();
    faults::set(
        dir.path(),
        Some(Arc::new(|_, kind, region| {
            kind == faults::READ && region == (1, 0)
        })),
    );
    queue_cart_move(&save);
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());

    // The next job retries the removal before it writes the unrelated cow.
    let (reached, resume) = pause_before_refusal(&save, "entities", 2);
    let mut edits = HashMap::<_, EntityEdit>::new();
    edits.entry((64, 0)).or_default().add.push(cow());
    queue_cross_file_move(&save, edits, true);
    reached
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    resume.send(()).unwrap();
    save.flush().unwrap();
    assert_eq!(on_disk(&save, 0), [cart(ENTRY)]);
    retry_unblocked(&save);
    assert!(on_disk(&save, 0).is_empty());
    assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
    assert_eq!(on_disk(&save, 64), [cow()]);
}

#[test]
fn whole_saves_queued_during_a_move_inherit_its_fallback() {
    for fail_on in [faults::READ, "entities"] {
        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
        save.save_entities(vec![((0, 0), vec![cart(ENTRY)])])
            .unwrap();
        let (reached, resume) = pause_before_refusal(&save, fail_on, 1);
        queue_cart_move(&save);
        reached
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap();
        let register = |key, tree| {
            let record = Record::Tag(Arc::new(entity_record(key, vec![tree])));
            save.register(Folder::Entities, vec![(key, record)], vec![])
                .unwrap()
        };
        let source = register((0, 0), cow());
        let destination = register((32, 0), cart(EXIT));
        refuse_region(&save, 1);
        resume.send(()).unwrap();
        save.submit(source).unwrap();
        save.flush().unwrap();
        assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)], "{fail_on}");
        assert_eq!(save.try_load_entities(0, 0).unwrap(), [cow()]);
        save.submit(destination).unwrap();
        save.write_refused(true).unwrap();
        save.flush().unwrap();
        assert_eq!(on_disk(&save, 0), [cow(), cart(ENTRY)]);
        assert!(on_disk(&save, 32).is_empty());
        retry_unblocked(&save);
        assert_eq!(on_disk(&save, 0), [cow()]);
        assert_eq!(on_disk(&save, 32), [cart(EXIT)]);
    }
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

#[test]
fn pending_entity_data_is_copied_on_each_read_while_the_writer_is_held() {
    // Equal String hashes. IOWorker.PendingStore.copyData and NbtIo.read
    // each rebuild the map once before Entity.load and saveAsPassenger.
    let bytes = |order: [i32; 16]| {
        let mut bytes = b"\x0a\0\0".to_vec();
        for i in order {
            bytes.extend(b"\x03\0\x08");
            for bit in 0..4 {
                bytes.extend(if i & (1 << bit) == 0 { b"Aa" } else { b"BB" });
            }
            bytes.extend(i.to_be_bytes());
        }
        bytes.push(0);
        bytes
    };
    let input = bytes([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    let (payload, _) = nbt::read_saved_tag(&input, Limits::saved()).unwrap();
    let payload = Arc::new(payload);
    let actor = |owner| {
        Tag::compound([
            ("id", string("minecraft:armor_stand")),
            ("UUID", uuid_tag(owner)),
            ("data", payload.value().clone()),
        ])
    };
    let mut orders = EntityData::default();
    orders.insert(Some([1; 4]), payload.clone());
    orders.insert(Some([2; 4]), payload.clone());
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let save = open();
    let resume = hold_after_terrain(&save, Chunk::empty(0, 0), vec![]);
    // The full record and an addition to another chunk are visible before
    // either has reached the disk. Reading either twice must leave it intact.
    save.save_entity_snapshot(
        vec![((0, 0), vec![actor([1; 4])])],
        HashMap::new(),
        false,
        None,
        None,
        &EntitySnapshot::new(orders.clone()),
    )
    .unwrap();
    let add = EntityEdit {
        remove: HashSet::new(),
        add: vec![actor([2; 4])],
    };
    save.save_together_with_data(
        Together {
            entities: HashMap::from([((1, 0), add)]),
            apart: false,
            done: None,
        },
        None,
        orders,
    )
    .unwrap();
    let read = |save: &SaveDir| {
        [0, 1].map(|x| {
            let mut chunk = Chunk::empty(x, 0);
            save.read_chunk_entities(&mut chunk);
            chunk
        })
    };
    let first = read(&save);
    let second = read(&save);
    drop(resume);
    save.flush().unwrap();
    for mut chunk in [first, second, read(&open())].into_iter().flatten() {
        let owner = [chunk.x + 1; 4];
        let mut orders = chunk.take_entity_data();
        let value = chunk.entities[0].get("data").unwrap();
        let raw = orders.matching(Some(owner), Some(value), &mut 0).unwrap();
        let mut out = Vec::new();
        raw.write(Limits::saved(), &mut out).unwrap();
        assert_eq!(
            out,
            bytes([1, 0, 8, 2, 3, 11, 13, 4, 12, 5, 9, 6, 10, 14, 7, 15])
        );
        let loaded = orders.take_loaded(Some(owner), value).unwrap();
        out.clear();
        loaded.write(Limits::saved(), &mut out).unwrap();
        assert_eq!(
            out,
            bytes([12, 6, 1, 0, 8, 2, 4, 14, 10, 3, 11, 7, 15, 13, 5, 9])
        );
    }
}

#[test]
fn redirected_failure_restores_old_payload_order_and_retries_the_new_order() {
    // All four values compare equal. Their maps have different collision
    // chains. The uncommitted move must keep the original and the incoming
    // actor separately, including the rider in a different slot on disk.
    let with_data = |at, reverse: bool| {
        let mut tag = cart(at);
        let mut data = EntityData::default();
        let mut attach = |entity: &mut Tag, id, reverse| {
            let input = if reverse { "{a:2,q:1}" } else { "{q:1,a:2}" };
            let payload = nbt::parse_saved_snbt(input).unwrap().0;
            let Tag::Compound(fields) = entity else {
                panic!()
            };
            fields.insert("data".into(), payload.value().clone());
            data.insert(Some(id), Arc::new(payload));
        };
        attach(&mut tag, CART, reverse);
        let Some(Tag::List(passengers)) = tag.get_mut("Passengers") else {
            panic!()
        };
        attach(&mut passengers[0], RIDER, !reverse);
        (tag, data)
    };
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let (old, orders) = with_data(ENTRY, false);
    save.save_entity_snapshot(
        vec![((0, 0), vec![old])],
        HashMap::new(),
        true,
        None,
        None,
        &EntitySnapshot::new(orders),
    )
    .unwrap();
    let disk = |x: i32, reverse: bool| {
        let mut file =
            RegionFile::open(dir.path().join(format!("entities/r.{}.0.mca", x >> 5))).unwrap();
        let record = file.read(ChunkPos::new(x, 0)).unwrap().unwrap();
        let bytes = record
            .compression
            .decode(&record.compressed, Limits::saved().max_bytes)
            .unwrap();
        let find = |payload: &[u8]| {
            bytes
                .windows(payload.len())
                .position(|v| v == payload)
                .unwrap()
        };
        let qa = find(b"\x0a\0\x04data\x03\0\x01q\0\0\0\x01\x03\0\x01a\0\0\0\x02\0");
        let aq = find(b"\x0a\0\x04data\x03\0\x01a\0\0\0\x02\x03\0\x01q\0\0\0\x01\0");
        let riders = find(b"\x09\0\x0aPassengers");
        let (root, rider) = if reverse { (aq, qa) } else { (qa, aq) };
        assert!(root < riders && riders < rider);
    };
    disk(0, false);
    let (moved, live) = with_data(EXIT, true);
    let mut snapshot = EntitySnapshot::new(live);
    let prior = save.try_load_entity_data(0, 0, &mut snapshot).unwrap();
    refuse_region(&save, 1);
    assert!(
        save.save_entity_snapshot(
            vec![((0, 0), vec![cow()]), ((32, 0), vec![moved])],
            HashMap::from([((0, 0), prior)]),
            true,
            None,
            None,
            &snapshot,
        )
        .is_err()
    );
    disk(0, false);

    refuse_region(&save, 2);
    let (new, live) = with_data([1025.5, 65., 8.5], true);
    let remove = EntityEdit {
        remove: HashSet::from([CART, RIDER]),
        add: vec![],
    };
    let add = EntityEdit {
        remove: HashSet::new(),
        add: vec![new.clone()],
    };
    save.save_together_with_data(
        Together {
            entities: HashMap::from([((32, 0), remove), ((64, 0), add)]),
            apart: true,
            done: None,
        },
        None,
        live,
    )
    .unwrap();
    for _ in 0..2 {
        save.flush().unwrap();
        disk(0, false);
        assert!(on_disk(&save, 32).is_empty());
        assert!(on_disk(&save, 64).is_empty());
        save.write_refused(true).unwrap();
    }
    save.flush().unwrap();
    retry_unblocked(&save);
    assert_eq!(on_disk(&save, 0), [cow()]);
    assert!(on_disk(&save, 32).is_empty());
    assert_eq!(on_disk(&save, 64), [new]);
    disk(64, true);
}
