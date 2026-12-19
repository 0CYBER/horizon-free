//! Interrupt an integrated autosave between file commits. A child exits without
//! running Drop (in particular, without draining either writer). The parent
//! opens both dimensions from disk, never from the writer's pending map.
use super::backend_tests::{biomes, registry};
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
