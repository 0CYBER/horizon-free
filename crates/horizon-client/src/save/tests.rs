use crate::containers::BlockEntity;
use crate::mobs::spawner::SpawnDataExt;
use horizon_core::nbt::Tag;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[test]
fn dedicated_startup_refuses_incomplete_native_worlds_before_creation() {
    use super::*;
    let temp = tempfile::tempdir().unwrap();
    let orphan = temp.path().join("orphan");
    let incomplete = temp.path().join("incomplete");
    let store_path = |world: &Path| dimension_dir(world, "minecraft:overworld").join(NATIVE_STORE);
    assert!(dedicated_world_needs_creation(&orphan).unwrap());
    fs::create_dir_all(store_path(&orphan)).unwrap();
    fs::write(store_path(&orphan).join("commit.sec"), b"store").unwrap();
    assert!(dedicated_world_needs_creation(&orphan).is_err());

    Level::default().write_new_native(&incomplete).unwrap();
    assert!(!dedicated_world_needs_creation(&incomplete).unwrap());
    let store = store_path(&incomplete);
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::write(&store, b"not a directory").unwrap();
    assert!(dedicated_world_needs_creation(&incomplete).is_err());
    fs::remove_file(&store).unwrap();
    fs::create_dir(&store).unwrap();
    assert!(!dedicated_world_needs_creation(&incomplete).unwrap());
    finish_native_creation(&incomplete).unwrap();
    fs::remove_dir(&store).unwrap();
    assert!(dedicated_world_needs_creation(&incomplete).is_err());
    fs::write(incomplete.join(NATIVE_LEVEL), b"not NBT").unwrap();
    assert!(dedicated_world_needs_creation(&incomplete).is_err());
    fs::remove_file(incomplete.join(NATIVE_LEVEL)).unwrap();
    fs::remove_dir_all(incomplete.join("dimensions")).unwrap();
    assert!(
        dedicated_world_needs_creation(&incomplete).is_err(),
        "orphaned guard"
    );
}

#[test]
fn dedicated_startup_ignores_converter_backup_and_staging_native_stores() {
    use super::*;
    let temp = tempfile::tempdir().unwrap();

    // Anvil world converted back from native (keeping chunks.horizon.backup) and with a kept staging dir.
    let anvil = temp.path().join("anvil");
    Level::default().write(&anvil).unwrap();
    let overworld = dimension_dir(&anvil, "minecraft:overworld");
    let nested = dimension_dir(&anvil, "pack:nested/level");
    fs::create_dir_all(overworld.join("chunks.horizon.backup").join(NATIVE_STORE)).unwrap();
    fs::create_dir_all(
        overworld
            .join(".chunk-convert-staging-kept")
            .join(NATIVE_STORE),
    )
    .unwrap();
    fs::create_dir_all(nested.join("chunks.horizon.backup").join(NATIVE_STORE)).unwrap();
    assert!(!dedicated_world_needs_creation(&anvil).unwrap());

    // Dangling level.horizon.dat with only backup, staging, or non-dimension stores must be refused.
    let dangling = temp.path().join("dangling");
    Level::default().write_new_native(&dangling).unwrap();
    finish_native_creation(&dangling).unwrap();
    let dangling_overworld = dimension_dir(&dangling, "minecraft:overworld");
    fs::create_dir_all(
        dangling_overworld
            .join("chunks.horizon.backup")
            .join(NATIVE_STORE),
    )
    .unwrap();
    fs::create_dir_all(
        dangling_overworld
            .join(".chunk-convert-staging-kept")
            .join(NATIVE_STORE),
    )
    .unwrap();
    fs::create_dir_all(dangling.join("dimensions").join(NATIVE_STORE)).unwrap();
    fs::create_dir_all(dangling.join("dimensions/minecraft").join(NATIVE_STORE)).unwrap();
    assert!(dedicated_world_needs_creation(&dangling).is_err());

    // Once a real dimension store exists, dedicated startup accepts the native world.
    fs::create_dir_all(dimension_dir(&dangling, "pack:nested/level").join(NATIVE_STORE)).unwrap();
    assert!(!dedicated_world_needs_creation(&dangling).unwrap());
}

#[test]
fn dedicated_startup_accepts_anvil_dimension_named_like_a_native_store() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    Level::default().write(world.path()).unwrap();
    let dimension = dimension_dir(world.path(), "pack:chunks.horizon");
    fs::create_dir_all(dimension.join("region")).unwrap();
    let nested = dimension_dir(world.path(), "pack:a/chunks.horizon/b");
    fs::create_dir_all(nested.join("region")).unwrap();
    assert!(!dedicated_world_needs_creation(world.path()).unwrap());
    fs::create_dir(dimension.join(NATIVE_STORE)).unwrap();
    fs::write(dimension.join(NATIVE_STORE).join("r.0.0.sr"), b"store").unwrap();
    assert!(dedicated_world_needs_creation(world.path()).is_err());
}

#[test]
fn dedicated_startup_and_upload_accept_empty_anvil_dimension_named_like_a_native_store() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    Level::default().write(world.path()).unwrap();
    fs::create_dir_all(dimension_dir(world.path(), "pack:a").join("region")).unwrap();
    let empty = dimension_dir(world.path(), "pack:a/chunks.horizon");
    fs::create_dir_all(&empty).unwrap();
    assert!(!dedicated_world_needs_creation(world.path()).unwrap());
    require_anvil_upload(world.path()).unwrap();
    fs::write(empty.join("commit.sec"), b"store").unwrap();
    assert!(dedicated_world_needs_creation(world.path()).is_err());
    assert!(require_anvil_upload(world.path()).is_err());
}

#[test]
fn dedicated_startup_detects_native_store_under_backup_named_dimension() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    Level::default().write_new_native(world.path()).unwrap();
    finish_native_creation(world.path()).unwrap();
    let dimension = dimension_dir(world.path(), "pack:parent/chunks.anvil.backup");
    fs::create_dir_all(dimension.join(NATIVE_STORE)).unwrap();
    assert!(!dedicated_world_needs_creation(world.path()).unwrap());
}

#[test]
fn native_world_guard_precedes_metadata_and_refuses_legacy_open() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    let path = world.path();
    // Block the metadata write itself, after the guard. Saved-data errors only log a warning.
    let obstruction = path.join(format!("{NATIVE_LEVEL}_new"));
    fs::create_dir(&obstruction).unwrap();
    assert!(Level::default().write_new_native(path).is_err());
    fs::remove_dir(&obstruction).unwrap();
    assert!(!path.join(NATIVE_LEVEL).exists());
    let guard = path.join("level.dat");
    assert!(fs::read(&guard).unwrap().starts_with(&[0x1f, 0x8b]));
    let placeholder = read_dat(&guard).unwrap();
    let data = placeholder.get("Data").unwrap();
    assert_eq!(data.get("version"), Some(&Tag::Int(0)));
    assert_eq!(
        data.get("DataVersion"),
        Some(&Tag::Int(horizon_core::version::DATA_VERSION))
    );
    assert_eq!(
        incompatible_version(path).as_deref(),
        Some("Horizon native chunk storage")
    );
    assert!(Level::read(path).is_none());
    assert!(Level::default().write(path).is_err());
    assert!(!path.join("level.dat_old").exists());
    assert!(dedicated_world_needs_creation(path).unwrap());
    assert!(level_data_needs_recovery(path).is_none());
    Level::default().write_new_native(path).unwrap();
    assert!(Level::read(path).is_some());
    assert!(!dedicated_world_needs_creation(path).unwrap());
}

/// A symbolic link at the temporary name is unlinked, never written through: the file it
/// points at keeps its bytes.
#[cfg(unix)]
#[test]
fn native_metadata_save_leaves_an_existing_sibling_untouched() {
    let world = tempfile::tempdir().unwrap();
    let sibling = world.path().join("unrelated.dat");
    fs::write(&sibling, b"unrelated data").unwrap();
    let temporary = world.path().join("level.horizon.dat_new");
    std::os::unix::fs::symlink(&sibling, &temporary).unwrap();
    Level::default().write_new_native(world.path()).unwrap();
    assert!(Level::read(world.path()).is_some());
    assert_eq!(fs::read(&sibling).unwrap(), b"unrelated data");
    assert!(fs::symlink_metadata(&temporary).is_err());
}

#[test]
fn native_summary_and_recovery_check_the_real_storage_version() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    Level::default().write_new_native(world).unwrap();
    // The guard deliberately uses version 0, but the world itself is readable.
    assert!(Level::read_summary(world).is_some());
    assert_eq!(level_dat_issue(world, false), None);
    let mut root = read_current_level_dat(world).unwrap();
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        panic!("missing level data");
    };
    data.insert("version".into(), Tag::Int(19131));
    write_level_dat(world, root).unwrap();
    assert!(Level::read_summary(world).is_none());
    assert!(matches!(
        level_dat_issue(world, false),
        Some(DatIssue::Unreadable(_))
    ));
    assert_eq!(level_dat_issue(world, true), Some(DatIssue::Missing));
    assert!(dedicated_world_needs_creation(world).is_err());
}

#[test]
fn native_world_missing_guard_or_old_candidate_refuses_recovery() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    let path = world.path();
    let mut level = Level::default();
    level.write_new_native(path).unwrap();
    let guard = fs::read(path.join("level.dat")).unwrap();
    assert!(level_data_needs_recovery(path).is_none());
    fs::copy(path.join(NATIVE_LEVEL), path.join("level.dat_old")).unwrap();
    assert!(level_data_needs_recovery(path).is_some());
    assert!(!fall_back_to_level_dat_old(path));
    assert!(!restore_level_data_from_old(path));
    assert_eq!(fs::read(path.join("level.dat")).unwrap(), guard);
    fs::remove_file(path.join("level.dat_old")).unwrap();
    fs::remove_file(path.join("level.dat")).unwrap();
    assert!(level_data_needs_recovery(path).is_some());
    assert!(level.write(path).is_err());
    assert!(!path.join("level.dat").exists());
}

#[test]
fn conversion_journal_refuses_open_save_recovery_and_migration() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    let path = world.path();
    let mut level = Level::default();
    level.write(path).unwrap();
    level.write(path).unwrap();
    assert!(path.join("level.dat_old").exists());

    fs::write(path.join(CONVERT_JOURNAL), b"native\n").unwrap();
    assert!(has_conversion_journal(path));
    assert_eq!(
        conversion_journal_target(path).unwrap().as_deref(),
        Some("native")
    );
    assert!(
        require_no_conversion_journal(path)
            .unwrap_err()
            .to_string()
            .contains("re-run the conversion")
    );
    assert!(dedicated_world_needs_creation(path).is_err());
    assert!(prepare_world_storage(path, &mut level, true, true).is_err());
    assert!(SaveDir::for_world(path, "minecraft:overworld", LevelShape::OVERWORLD).is_err());
    assert!(level.write(path).is_err());
    assert!(write_level_dat(path, Tag::compound([("Data", Tag::Int(0))])).is_err());
    assert!(matches!(
        level_data_needs_recovery(path),
        Some(DatIssue::Unreadable(msg)) if msg.contains("re-run the conversion")
    ));
    assert!(!fall_back_to_level_dat_old(path));
    assert!(!restore_level_data_from_old(path));
    assert!(migrate_legacy(path).is_err());
    assert!(upgrade_older_world(path).is_err());
    assert!(write_world_seed(path, 99).is_err());
    assert!(write_world_gen_settings(path, 99, WorldGen::default()).is_err());
    assert!(biome_regions::choose(path, true, true).is_err());
    assert!(biome_regions::create(path).is_err());
    assert!(biome_regions::open(path).is_err());
    assert!(horizon_world::datafix::files::adopt_dimension_saved_data(path).is_err());
    assert!(horizon_world::world_storage::require_anvil(path, "upgrade").is_err());

    // Corrupt and non-file journals are also refused.
    fs::write(path.join(CONVERT_JOURNAL), b"invalid\n").unwrap();
    assert!(require_no_conversion_journal(path).is_err());
    fs::remove_file(path.join(CONVERT_JOURNAL)).unwrap();
    fs::create_dir(path.join(CONVERT_JOURNAL)).unwrap();
    assert!(require_no_conversion_journal(path).is_err());
    fs::remove_dir(path.join(CONVERT_JOURNAL)).unwrap();
    assert!(require_no_conversion_journal(path).is_ok());
}

/// A bare file name lives in the working directory: syncing its folder syncs `.`, not the
/// empty path, so a durable write there that renamed its file into place also succeeds.
#[test]
fn a_bare_file_name_syncs_the_working_directory() {
    super::sync_folder(std::path::Path::new("level-not-written.json")).unwrap();
}

#[test]
fn anvil_record_is_decoded_without_the_region_lock() {
    use super::*;
    let directory = tempfile::tempdir().unwrap();
    let position = ChunkPos::new(0, 0);
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([("marker", Tag::Int(7))]),
    };
    let record = ChunkRecord::from_nbt(&tag, Compression::Zlib, 0, Limits::saved()).unwrap();
    let mut file = RegionFile::open_writable(directory.path().join("r.0.0.mca"), true).unwrap();
    file.write(position, &record).unwrap();
    file.sync().unwrap();
    let region = Mutex::new(file);

    let loaded = read_anvil_record(&region, position, |record| {
        assert!(region.try_lock().is_ok());
        record.nbt(Limits::saved())
    })
    .unwrap();
    assert_eq!(loaded, Some(tag));
}

#[test]
fn strict_import_accepts_only_empty_known_unpacked_entities_at_non_entity_blocks() {
    use super::*;
    let directory = tempfile::tempdir().unwrap();
    let biomes = directory.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biomes).unwrap();
    fs::write(biomes.join("plains.json"), "{}").unwrap();
    let biomes = Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(directory.path().to_owned()),
    )
    .unwrap();
    let (registry, _) = BlockRegistry::from_facts_json_bytes(
        br#"{"states":[["minecraft:air",true,false,"",{"id":"minecraft:air"}]],"defaults":{"minecraft:air":0}}"#,
    )
    .unwrap();
    let mut tables = SaveTables::for_heightmaps(crate::assets::Properties::for_tests(&[(
        true, false, false, false,
    )]));
    tables.block_entity = vec![false];
    let context = BackendContext {
        registry: &registry,
        biomes: &biomes,
        tables: Some(&tables),
        shape: LevelShape::OVERWORLD,
    };
    for (id, packed, payload, valid) in [
        ("minecraft:comparator", 0, "", true),
        ("minecraft:comparator", 0, ",OutputSignal:0", false),
        ("minecraft:comparator", 1, "", false),
        ("test:unknown", 0, "", false),
    ] {
        let tag = horizon_core::nbt::parse_snbt(&format!(
            r#"{{xPos:0,zPos:0,sections:[],block_entities:[{{id:"{id}",x:1,y:2,z:3,keepPacked:{packed}b{payload}}}]}}"#,
        ))
        .unwrap()
        .0;
        let result = decode_saved_full_strict(
            &NamedTag {
                name: "".into(),
                tag,
            },
            &context,
        );
        assert_eq!(result.is_ok(), valid, "{id}, keepPacked={packed}{payload}");
    }
}

#[test]
fn a_dat_file_past_the_cap_is_refused_unread() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("level.dat");
    std::fs::write(&path, [0u8; 9]).unwrap();
    assert_eq!(super::read_dat_bytes(&path, 9).unwrap(), vec![0; 9]);
    assert_eq!(
        super::read_dat_bytes(&path, 8).unwrap_err(),
        DatIssue::Unreadable("file too large".into())
    );
    assert_eq!(
        super::read_dat_bytes(&dir.path().join("missing.dat"), 8).unwrap_err(),
        DatIssue::Missing
    );
}

#[test]
fn initial_spawn_search_centers_are_signed_and_scoped_to_each_world() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    write_world_gen_settings(&first, 8675309, WorldGen::default()).unwrap();
    write_world_gen_settings(&second, 8675309, WorldGen::default()).unwrap();

    set_initial_spawn_search_center(&first, Some([2298, -6656])).unwrap();
    set_initial_spawn_search_center(&second, Some([-91, 347])).unwrap();
    assert_eq!(initial_spawn_search_center(&first), Some([2298, -6656]));
    assert_eq!(initial_spawn_search_center(&second), Some([-91, 347]));

    // Old worlds and worlds without the optional key keep the default.
    let old = root.path().join("old");
    write_world_gen_settings(&old, -9223372036854775767, WorldGen::default()).unwrap();
    assert_eq!(initial_spawn_search_center(&old), None);
    set_initial_spawn_search_center(&first, None).unwrap();
    assert_eq!(initial_spawn_search_center(&first), None);

    // The widest center the ±5-chunk search can test is accepted, and one
    // block past it is refused by the setter and ignored by the getter.
    set_initial_spawn_search_center(&first, Some([2147483551, -2147483568])).unwrap();
    assert_eq!(
        initial_spawn_search_center(&first),
        Some([2147483551, -2147483568])
    );
    assert!(set_initial_spawn_search_center(&first, Some([2147483552, 0])).is_err());
    assert!(set_initial_spawn_search_center(&first, Some([-2147483569, 0])).is_err());
    assert!(set_initial_spawn_search_center(&first, Some([i32::MAX, 0])).is_err());
    assert_eq!(
        initial_spawn_search_center(&first),
        Some([2147483551, -2147483568])
    );

    // Hand-edited malformed or out-of-bounds values read as no center.
    let mut settings = world_gen_settings(&first).unwrap();
    for bad in [
        Tag::IntArray(vec![i32::MAX, 0]),
        Tag::IntArray(vec![1]),
        Tag::IntArray(vec![1, 2, 3]),
        Tag::Int(7),
    ] {
        let Tag::Compound(map) = &mut settings else {
            panic!("settings are a compound");
        };
        map.insert("horizon:initial_spawn_search_center".into(), bad);
        write_saved_data(&first, "world_gen_settings", settings.clone());
        assert_eq!(initial_spawn_search_center(&first), None);
    }
}

#[test]
fn setting_a_spawn_center_in_a_pre_4772_world_is_an_error() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("legacy");
    write_world_gen_settings(&world, 7, WorldGen::default()).unwrap();
    let settings = world_gen_settings(&world).unwrap();
    // 26.3 layout moved back to the old one: settings in level.dat, no saved data file.
    fs::remove_file(saved_data_path(&world, "world_gen_settings")).unwrap();
    write_dat(
        &world.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("DataVersion", Tag::Int(4700)),
                ("WorldGenSettings", settings),
            ]),
        )]),
    )
    .unwrap();
    assert!(set_initial_spawn_search_center(&world, Some([16, 16])).is_err());
    assert_eq!(initial_spawn_search_center(&world), None);
    assert!(!saved_data_path(&world, "world_gen_settings").exists());
}

#[test]
fn transient_mod_tickets_hold_chunks_without_reopening_them_on_restart() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let mut tickets = ModTickets::default();
    let block = ModTicket {
        controller: 0,
        owner: TicketOwner::Block([1, -2, 3]),
        chunk: (4, 5),
        natural_spawning: true,
    };
    let entity = ModTicket {
        owner: TicketOwner::Entity(0x1234_5678_9abc_def0_1122_3344_5566_7788),
        chunk: (6, 7),
        natural_spawning: false,
        ..block.clone()
    };
    tickets.insert_transient(crate::mod_chunk_tickets::TransientTicket {
        controller: 0,
        operation: 1,
        chunk: (8, 9),
        natural_spawning: false,
    });
    tickets.insert(block.clone());
    tickets.insert(entity.clone());
    assert!(tickets.holds((8, 9)));
    save.save_mod_tickets(&tickets, |_| Some("test:teleport"))
        .unwrap();
    let mut loaded = save.load_mod_tickets(|_| Some(0));
    loaded.sort();
    assert_eq!(loaded, [block, entity]);
}

#[test]
fn only_registered_controllers_can_open_a_dimension() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    assert_eq!(
        save.startup_mod_tickets(|_| true),
        (false, Some(Vec::new()))
    );
    let mut tickets = ModTickets::default();
    tickets.insert(ModTicket {
        controller: 0,
        owner: TicketOwner::Block([1, 2, 3]),
        chunk: (4, 5),
        natural_spawning: false,
    });
    save.save_mod_tickets(&tickets, |_| Some("test:quarry"))
        .unwrap();
    assert!(!save.startup_mod_tickets(|id| id == "test:other").0);
    assert!(save.startup_mod_tickets(|id| id == "test:quarry").0);
    // A file containing only unreadable entries does not report a ticket.
    write_dat(
        &save.mod_tickets_path(),
        Tag::compound([
            (
                "data",
                Tag::compound([(
                    "tickets",
                    Tag::List(vec![Tag::Compound(Default::default())]),
                )]),
            ),
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ]),
    )
    .unwrap();
    assert!(!save.startup_mod_tickets(|_| true).0);
}

#[test]
fn absent_controller_tickets_survive_reopen_and_save() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let initial = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let active = ModTicket {
        controller: 0,
        owner: TicketOwner::Block([1, 2, 3]),
        chunk: (4, 5),
        natural_spawning: false,
    };
    let absent = ModTicket {
        controller: 1,
        owner: TicketOwner::Block([6, 7, 8]),
        chunk: (9, 10),
        natural_spawning: true,
    };
    let mut tickets = ModTickets::default();
    tickets.insert(active.clone());
    tickets.insert(absent.clone());
    initial
        .save_mod_tickets(&tickets, |slot| match slot {
            0 => Some("test:active"),
            1 => Some("test:absent"),
            _ => None,
        })
        .unwrap();

    // Simulate idle-close and reopen with a fresh SaveDir.
    // Dropping the active ticket removes only the
    // registered controller's entry; saving twice must not duplicate or lose
    // the absent controller's record.
    let reopened = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    assert_eq!(
        reopened.load_mod_tickets(|id| (id == "test:active").then_some(0)),
        [active]
    );
    let empty = ModTickets::default();
    reopened
        .save_mod_tickets(&empty, |_| Some("test:active"))
        .unwrap();
    reopened
        .save_mod_tickets(&empty, |_| Some("test:active"))
        .unwrap();

    let check = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    assert!(
        check
            .load_mod_tickets(|id| (id == "test:active").then_some(0))
            .is_empty()
    );
    assert_eq!(
        check.load_mod_tickets(|id| (id == "test:absent").then_some(1)),
        [absent]
    );
}

/// A mod ticket of controller slot `controller`, held by a block of its own.
fn mod_ticket(controller: u32) -> super::ModTicket {
    super::ModTicket {
        controller,
        owner: super::TicketOwner::Block([controller as i32, 64, 0]),
        chunk: (4, 5),
        natural_spawning: false,
    }
}
fn mod_tickets(controllers: &[u32]) -> super::ModTickets {
    let mut tickets = super::ModTickets::default();
    for &controller in controllers {
        tickets.insert(mod_ticket(controller));
    }
    tickets
}
const MOD_CONTROLLERS: [&str; 2] = ["test:first", "test:second"];
fn mod_controller_id(slot: u32) -> Option<&'static str> {
    MOD_CONTROLLERS.get(slot as usize).copied()
}
fn mod_controller_slot(id: &str) -> Option<u32> {
    (0..)
        .zip(MOD_CONTROLLERS)
        .find_map(|(slot, known)| (known == id).then_some(slot))
}

#[test]
fn mod_tickets_left_only_in_the_old_file_load_and_stay_released() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let save = open();
    save.save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    // A crash between the two renames of a save.
    let path = save.mod_tickets_path();
    fs::rename(&path, path.with_extension("dat_old")).unwrap();

    assert!(open().startup_mod_tickets(|id| id == "test:first").0);
    let reopened = open();
    assert_eq!(
        reopened.load_mod_tickets(mod_controller_slot),
        [mod_ticket(0)]
    );
    // The mod releases it: the old file must not bring it back.
    reopened
        .save_mod_tickets(&mod_tickets(&[]), mod_controller_id)
        .unwrap();
    assert!(open().load_mod_tickets(mod_controller_slot).is_empty());
}

#[test]
fn mod_tickets_that_did_not_load_survive_a_save_once_they_read() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let first = open();
    first
        .save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    let path = first.mod_tickets_path();
    let good = fs::read(&path).unwrap();
    // A folder in the file's place doesn't read on any system.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let save = open();
    assert_eq!(save.startup_mod_tickets(|_| true), (false, None));
    assert!(save.load_mod_tickets(mod_controller_slot).is_empty());
    fs::remove_dir(&path).unwrap();
    fs::write(&path, good).unwrap();

    save.save_mod_tickets(&mod_tickets(&[1]), mod_controller_id)
        .unwrap();
    let mut saved = open().load_mod_tickets(mod_controller_slot);
    saved.sort();
    assert_eq!(saved, [mod_ticket(0), mod_ticket(1)]);
    // A ticket of this session still goes when it is released.
    save.save_mod_tickets(&mod_tickets(&[]), mod_controller_id)
        .unwrap();
    assert_eq!(
        open().load_mod_tickets(mod_controller_slot),
        [mod_ticket(0)]
    );
}

#[test]
fn an_opening_level_takes_the_mod_tickets_the_startup_scan_read() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let first = open();
    first
        .save_mod_tickets(&mod_tickets(&[0, 1]), mod_controller_id)
        .unwrap();
    let only_first = |id: &str| (id == "test:first").then_some(0);
    let (active, records) = open().startup_mod_tickets(|id| only_first(id).is_some());
    assert!(active);
    // The file stops reading before the level opens.
    fs::write(first.mod_tickets_path(), b"not valid nbt").unwrap();
    let opened = open();
    assert_eq!(
        opened.adopt_mod_tickets(&records.unwrap(), only_first),
        [mod_ticket(0)]
    );
    opened
        .save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    let mut saved = open().load_mod_tickets(mod_controller_slot);
    saved.sort();
    assert_eq!(saved, [mod_ticket(0), mod_ticket(1)]);
    // The bytes that stopped reading outlive the next save too.
    opened
        .save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    assert_eq!(
        fs::read(first.mod_tickets_path().with_extension("dat.corrupt")).unwrap(),
        b"not valid nbt"
    );
}

#[test]
fn a_carried_mod_ticket_asked_for_again_goes_when_released() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    open()
        .save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    // This level never loaded the file, so its save carries the record.
    let save = open();
    save.save_mod_tickets(&mod_tickets(&[]), mod_controller_id)
        .unwrap();
    assert_eq!(
        open().load_mod_tickets(mod_controller_slot),
        [mod_ticket(0)]
    );
    save.save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    save.save_mod_tickets(&mod_tickets(&[]), mod_controller_id)
        .unwrap();
    assert!(open().load_mod_tickets(mod_controller_slot).is_empty());
}

/// Neither a release between two saves nor a record saved without
/// `natural_spawning` hides that the mod owned the carried ticket.
#[test]
fn a_carried_mod_ticket_released_between_saves_is_gone() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let record = Tag::compound([
        ("controller", Tag::String("test:first".into())),
        (
            "owner",
            Tag::compound([("block", Tag::IntArray(vec![0, 64, 0]))]),
        ),
        ("chunk_pos", Tag::IntArray(vec![4, 5])),
    ]);
    write_dat(
        &open().mod_tickets_path(),
        Tag::compound([(
            "data",
            Tag::compound([("tickets", Tag::List(vec![record]))]),
        )]),
    )
    .unwrap();
    assert_eq!(
        open().load_mod_tickets(mod_controller_slot),
        [mod_ticket(0)]
    );
    let save = open();
    assert_eq!(save.carries_mod_tickets(), None);
    let mut tickets = mod_tickets(&[]);
    tickets.track_released();
    tickets.insert(mod_ticket(0));
    tickets.remove(&mod_ticket(0));
    save.save_mod_tickets(&tickets, mod_controller_id).unwrap();
    assert_eq!(save.carries_mod_tickets(), Some(false));
    assert!(open().load_mod_tickets(mod_controller_slot).is_empty());
}

#[test]
fn a_failed_replacement_puts_the_saved_file_back() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data.dat");
    let missing = root.path().join("data.dat_new");
    fs::write(&path, b"saved").unwrap();
    assert!(put_in_place(&path, &missing, || true).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"saved");
    assert!(replace_unreadable(&path, "damaged", &path, &missing).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"saved");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn a_rejected_replacement_preserves_both_generations() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data.dat");
    let old = path.with_extension("dat_old");
    let staged = path.with_extension("dat_new");
    fs::write(&path, b"saved").unwrap();
    fs::write(&old, b"earlier").unwrap();
    assert!(put_in_place(&path, &staged, || true).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"saved");
    assert_eq!(fs::read(&old).unwrap(), b"earlier");

    fs::write(&staged, b"next").unwrap();
    // The writer loses ownership as soon as the backup is staged.
    let allowed = || fs::read_dir(root.path()).unwrap().count() == 3;
    assert!(!put_in_place(&path, &staged, allowed).unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"saved");
    assert_eq!(fs::read(&old).unwrap(), b"earlier");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn forced_chunks_stay_readable_during_replacement() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_owned(), LevelShape::OVERWORLD);
    let save = open();
    let forced = HashSet::from([(1, 2)]);
    save.save_chunk_tickets(&forced, &[]).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            for x in 1..=500 {
                save.save_chunk_tickets(&HashSet::from([(x, 2)]), &[])
                    .unwrap();
            }
        });
        let reader = open();
        while !writer.is_finished() {
            assert_eq!(reader.load_forced_chunks().len(), 1);
        }
        writer.join().unwrap();
    });
    assert_eq!(open().load_forced_chunks(), HashSet::from([(500, 2)]));
    let path = saved_data_path(root.path(), "chunk_tickets");
    fs::rename(path.with_extension("dat_old"), path).unwrap();
    assert_eq!(open().load_forced_chunks(), HashSet::from([(499, 2)]));
}

#[cfg(windows)]
#[test]
fn a_reader_denying_delete_leaves_the_current_save_in_place() {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data.dat");
    let staged = path.with_extension("dat_new");
    fs::write(&path, b"saved").unwrap();
    fs::write(&staged, b"next").unwrap();
    fs::write(path.with_extension("dat_old"), b"earlier").unwrap();
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    assert!(put_in_place(&path, &staged, || true).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"saved");
    assert_eq!(
        fs::read(path.with_extension("dat_old")).unwrap(),
        b"earlier"
    );
    drop(reader);
    assert!(put_in_place(&path, &staged, || true).unwrap());
    assert_eq!(fs::read(&path).unwrap(), b"next");
    assert_eq!(fs::read(path.with_extension("dat_old")).unwrap(), b"saved");
}

#[test]
fn a_failed_mod_ticket_save_leaves_the_file_and_nothing_else() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let path = save.mod_tickets_path();
    // A folder where the new file is staged makes the save fail.
    let staged = path.with_extension("dat_new");
    fs::create_dir_all(&staged).unwrap();
    fs::write(&path, b"not valid nbt").unwrap();
    for _ in 0..2 {
        assert!(
            save.save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
                .is_err()
        );
    }
    assert_eq!(fs::read(&path).unwrap(), b"not valid nbt");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);

    fs::remove_dir(&staged).unwrap();
    save.save_mod_tickets(&mod_tickets(&[0]), mod_controller_id)
        .unwrap();
    assert_eq!(
        fs::read(path.with_extension("dat.corrupt")).unwrap(),
        b"not valid nbt"
    );
    assert_eq!(save.load_mod_tickets(mod_controller_slot), [mod_ticket(0)]);
}

#[test]
fn a_failed_chunk_ticket_save_is_an_error() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let path = saved_data_path(root.path(), "chunk_tickets");
    let staged = path.with_extension("dat_new");
    fs::create_dir_all(&staged).unwrap();
    let forced = HashSet::from([(1, 2)]);
    assert!(save.save_chunk_tickets(&forced, &[]).is_err());
    fs::remove_dir(&staged).unwrap();
    save.save_chunk_tickets(&forced, &[]).unwrap();
    assert_eq!(save.load_forced_chunks(), forced);
}

#[test]
fn a_failed_ticket_backup_leaves_no_partial_recovery_file() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let path = save.mod_tickets_path();
    fs::create_dir_all(&path).unwrap();
    let tickets = ModTickets::default();
    assert!(save.save_mod_tickets(&tickets, |_| None).is_err());
    assert!(path.is_dir());
    assert!(!path.with_extension("dat.corrupt").exists());
}

#[test]
fn unreadable_mod_tickets_file_is_kept_aside_before_save() {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_path_buf(), LevelShape::OVERWORLD);
    let path = save.mod_tickets_path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let existing = path.with_extension("dat.corrupt");
    fs::write(&existing, b"older corrupt").unwrap();
    fs::write(&path, b"not valid nbt").unwrap();

    save.save_mod_tickets(&ModTickets::default(), |_| Some("test:active"))
        .unwrap();

    assert_eq!(fs::read(&existing).unwrap(), b"older corrupt");
    assert_eq!(
        fs::read(path.with_extension("dat.corrupt.1")).unwrap(),
        b"not valid nbt"
    );
    assert!(path.exists());
    assert!(try_read_dat(&path).is_ok());
    assert!(save.load_mod_tickets(|_| Some(0)).is_empty());
}

#[test]
fn saved_preset_editor_stems_supply_shapes_and_facts_below_pack_stems() {
    use super::*;
    use horizon_world::worldgen::overrides::{DIMENSIONS, WorldgenOverrides};
    let dir = std::env::temp_dir().join(format!(
        "horizon-preset-shapes-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dimensions = json_tag(&serde_json::json!({
        "minecraft:overworld": {"type":"minecraft:the_nether","generator":{"type":"minecraft:debug"}},
        "example:pocket": {
            "type":{"min_y":-128,"height":448,"logical_height":320,"has_skylight":false,"has_ceiling":true},
            "generator":{"type":"minecraft:debug"}
        }
    }));
    write_world_gen_settings_with(&dir, 1, WorldGen::default(), None, None, Some(dimensions))
        .unwrap();
    let mut overrides = WorldgenOverrides::default();
    merge_saved_world_gen_dimensions(&dir, &mut overrides);
    let overworld = overrides.level_height("minecraft:overworld").unwrap();
    assert_eq!((overworld.min_y, overworld.height), (0, 256));
    assert!(overworld.has_ceiling && !overworld.has_skylight);
    let pocket = overrides.level_height("example:pocket").unwrap();
    assert_eq!(
        (pocket.min_y, pocket.height, pocket.logical_height),
        (-128, 448, 320)
    );
    assert!(pocket.has_ceiling && !pocket.has_skylight);
    assert!(
        overrides
            .level_facts("minecraft:overworld")
            .unwrap()
            .unwrap()
            .fast_lava
    );
    let pack_stem = r#"{"type":"minecraft:overworld","generator":{"type":"minecraft:debug"}}"#;
    overrides.set(DIMENSIONS, "minecraft:overworld", pack_stem.into());
    merge_saved_world_gen_dimensions(&dir, &mut overrides);
    assert_eq!(
        overrides
            .entries(DIMENSIONS)
            .find(|(id, _)| *id == "minecraft:overworld")
            .unwrap()
            .1,
        pack_stem
    );
    assert_eq!(
        overrides.level_height("minecraft:overworld").unwrap().min_y,
        -64
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A world generated with its saved stem keeps it when a content mod's file for the same level is
/// read for the first time; a data pack's still wins, as in vanilla.
#[test]
fn a_saved_stem_wins_over_a_content_mods_file() {
    use super::*;
    use horizon_world::worldgen::overrides::{DIMENSIONS, WorldgenOverrides};
    let settings = json_tag(&serde_json::json!({"dimensions": {"litho:deep": {
        "type": {"min_y": -128, "height": 448},
        "generator": {"type": "minecraft:debug"}
    }}}));
    let stem = r#"{"type":"minecraft:the_nether","generator":{"type":"minecraft:flat"}}"#;
    let range = |overrides: &WorldgenOverrides, level: &str| {
        let height = overrides.level_height(level).unwrap();
        (height.min_y, height.height)
    };
    let mut content = WorldgenOverrides::default();
    content.set_content_level("litho:deep", stem.into());
    content.set_content_level("litho:new", stem.into());
    let mut pack = content.clone();
    merge_saved_world_gen_dimensions_from(Some(&settings), &mut content);
    assert_eq!(range(&content, "litho:deep"), (-128, 448));
    assert_eq!(range(&content, "litho:new"), (0, 256));

    pack.set(DIMENSIONS, "litho:deep", stem.into());
    merge_saved_world_gen_dimensions_from(Some(&settings), &mut pack);
    assert_eq!(range(&pack, "litho:deep"), (0, 256));
}

/// The folder's path is long enough that `level.dat_corrupted_<time>` passes PATH_MAX while
/// `level.dat_old` does not, so only the first of the two renames fails.
#[cfg(target_os = "linux")]
#[test]
fn a_damaged_level_dat_that_cannot_be_set_aside_is_not_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let good = home.path().join("good.dat");
    super::write_dat(&good, super::Tag::Compound(Default::default())).unwrap();
    let mut world = home.path().to_owned();
    loop {
        let left = 4070 - world.as_os_str().len();
        if left == 0 {
            break;
        }
        world.push("w".repeat(if left > 202 { 200 } else { left - 1 }));
    }
    std::fs::create_dir_all(&world).unwrap();
    std::fs::write(world.join("level.dat"), b"damaged").unwrap();
    std::fs::copy(&good, world.join("level.dat_old")).unwrap();

    assert!(super::restore_level_dat(&world).is_err());
    assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"damaged");
    assert!(world.join("level.dat_old").exists());
}

#[test]
fn an_ender_chest_saves_none_of_the_players_items() {
    let mut slots = vec![None; 27];
    slots[0] = Some(crate::items::ItemStack::new("minecraft:diamond", 3));
    let chest = super::block_entity_encode::encode(
        (1, 2, 3),
        &BlockEntity::Chest(slots.clone()),
        "minecraft:chest",
    );
    assert!(
        chest.get("Items").is_some(),
        "control: a chest saves its items"
    );
    let ender = super::block_entity_encode::encode(
        (1, 2, 3),
        &BlockEntity::Chest(slots),
        "minecraft:ender_chest",
    );
    assert_eq!(
        ender.get("id"),
        Some(&super::string("minecraft:ender_chest"))
    );
    assert!(ender.get("Items").is_none(), "{ender:?}");
}
#[test]
fn registered_rule_survives_level_save_and_absence() {
    use crate::gamerules::{Rule, RuleRegistry, Value};
    let dir = std::env::temp_dir().join(format!("horizon-mod-rule-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rule = Rule {
        name: "example:enabled".into(),
        category: "example:machines".into(),
        default: Value::Bool(true),
        min: 0,
        max: 0,
    };
    let registry = std::sync::Arc::new(
        RuleRegistry::with_mod_rules(&["example:machines".into()], &[rule]).unwrap(),
    );
    let mut level = super::Level {
        rule_registry: registry.clone(),
        ..Default::default()
    };
    level.game_rules.insert("example:enabled".into(), 0);
    level.write(&dir).unwrap();
    assert_eq!(
        super::read_saved_data(&dir, "game_rules")
            .unwrap()
            .get("example:enabled"),
        Some(&super::Tag::Byte(0))
    );
    let mut absent = super::Level::read(&dir).unwrap();
    absent.write(&dir).unwrap();
    assert_eq!(
        super::read_saved_data(&dir, "game_rules")
            .unwrap()
            .get("example:enabled"),
        Some(&super::Tag::Byte(0))
    );
    let mut returned = super::Level::read_with_registry(&dir, registry).unwrap();
    assert_eq!(returned.game_rules.get("example:enabled"), Some(&0));
    returned.write(&dir).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_server_falls_back_to_level_dat_old_and_restores_it() {
    let world = std::env::temp_dir().join(format!("horizon-dat-old-{}", std::process::id()));
    let _ = fs::remove_dir_all(&world);
    fs::create_dir_all(&world).unwrap();
    let level = |name: &str| {
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String(name.into())),
                ("version", Tag::Int(19133)),
            ]),
        )])
    };
    // Both files broken, or only level.dat_old there: nothing to fall back to.
    fs::write(world.join("level.dat"), b"cut short").unwrap();
    assert!(!fall_back_to_level_dat_old(&world));
    fs::write(world.join("level.dat_old"), b"cut short").unwrap();
    assert!(!fall_back_to_level_dat_old(&world));
    // A good level.dat_old: it takes level.dat's place and the broken file is kept.
    write_dat(&world.join("level.dat_old"), level("old")).unwrap();
    assert!(fall_back_to_level_dat_old(&world));
    assert!(level_dat_issue(&world, false).is_none());
    let kept = fs::read_dir(&world)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("level.dat_corrupted_")
        })
        .count();
    assert_eq!(kept, 1);
    // A readable level.dat is left alone.
    assert!(!fall_back_to_level_dat_old(&world));
    let _ = fs::remove_dir_all(&world);
}

/// `LevelStorageSource.collectIssues`/`makeLevelSummary`: `Data.version` is
/// 19132 (Region) or 19133 (Anvil) only — `LevelVersion.parse` reads a
/// missing or non-numeric one as 0 — so a level.dat outside that set is an
/// issue for the recovery screen, has no summary for the world list, and
/// falls back to a good level.dat_old like any other unreadable file.
#[test]
fn a_level_dat_with_an_unknown_data_version_is_an_issue() {
    let world = std::env::temp_dir().join(format!("horizon-dat-version-{}", std::process::id()));
    let _ = fs::remove_dir_all(&world);
    fs::create_dir_all(&world).unwrap();
    let write = |version: Option<Tag>| {
        let mut data = vec![("LevelName", Tag::String("World".into()))];
        if let Some(version) = version {
            data.push(("version", version));
        }
        write_dat(
            &world.join("level.dat"),
            Tag::compound([("Data", Tag::compound(data))]),
        )
        .unwrap();
    };
    for version in [19132, 19133] {
        write(Some(Tag::Int(version)));
        assert_eq!(level_dat_issue(&world, false), None, "{version}");
        assert_eq!(level_data_needs_recovery(&world), None, "{version}");
        assert_eq!(
            Level::read_summary(&world).unwrap().name,
            "World",
            "{version}"
        );
    }
    // 19131 is a version before Anvil that no format vanilla accepts, and a
    // missing or mistyped `version` reads as 0 there (`LevelVersion.parse`).
    write(Some(Tag::Int(19131)));
    assert_eq!(
        level_dat_issue(&world, false),
        Some(DatIssue::Unreadable("Unknown data version: 4abb".into()))
    );
    assert!(level_data_needs_recovery(&world).is_some());
    assert!(Level::read_summary(&world).is_none());
    for version in [None, Some(Tag::String("19133".into()))] {
        write(version.clone());
        assert_eq!(
            level_dat_issue(&world, false),
            Some(DatIssue::Unreadable("Unknown data version: 0".into())),
            "{version:?}"
        );
        assert!(level_data_needs_recovery(&world).is_some(), "{version:?}");
        assert!(Level::read_summary(&world).is_none(), "{version:?}");
    }
    // A bad version falls back to a good level.dat_old, kept aside.
    write(Some(Tag::Int(19131)));
    write_dat(
        &world.join("level.dat_old"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("Old".into())),
                ("version", Tag::Int(19133)),
            ]),
        )]),
    )
    .unwrap();
    assert!(fall_back_to_level_dat_old(&world));
    assert_eq!(Level::read_summary(&world).unwrap().name, "Old");
    let _ = fs::remove_dir_all(&world);
}

#[test]
fn points_of_interest_save_as_poi_sections() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let assets = crate::assets::Assets::load(&PathBuf::from(root)).expect("assets");
    let tables = SaveTables::new(&assets);
    let state = |name: &str, props: &[(&str, &str)]| {
        let mut s = assets
            .registry
            .state(assets.registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (k, v) in props {
            s.properties.insert((*k).into(), (*v).into());
        }
        assets.registry.id(&s).unwrap().0
    };
    let mut chunk = Chunk::empty(2, -1);
    chunk.set(1, 70, 1, state("minecraft:red_bed", &[("part", "head")]));
    chunk.set(1, 70, 2, state("minecraft:red_bed", &[("part", "foot")]));
    chunk.set(5, 71, 5, state("minecraft:bell", &[]));
    chunk.set(6, 71, 5, state("minecraft:stone", &[]));
    chunk.set(9, 70, 9, state("minecraft:straw_bed", &[("part", "head")]));
    assert!(encode_poi(&Chunk::empty(0, 0), &tables, None, None).is_none());
    let saved = encode_poi(&chunk, &tables, None, None).expect("records");
    let Some(Tag::Compound(sections)) = saved.tag.get("Sections") else {
        panic!("no sections");
    };
    assert_eq!(sections.len(), 1);
    let section = &sections[&"4".into()];
    assert_eq!(section.get("Valid"), Some(&Tag::Byte(1)));
    let Some(Tag::List(records)) = section.get("Records") else {
        panic!("no records");
    };
    let records: Vec<_> = records
        .iter()
        .map(|r| {
            (
                text(r.get("type")).unwrap(),
                r.get("pos").cloned(),
                number(r.get("free_tickets")),
            )
        })
        .collect();
    assert_eq!(
        records,
        [
            (
                "minecraft:home".into(),
                Some(Tag::IntArray(vec![33, 70, -15])),
                Some(1)
            ),
            (
                "minecraft:meeting".into(),
                Some(Tag::IntArray(vec![37, 71, -11])),
                Some(32)
            ),
        ]
    );
}

/// A block a mod added to `minecraft:home` (`extend_poi_types`) saves as a
/// home record, as a bed head does.
#[test]
fn states_a_mod_added_to_a_poi_type_save_as_its_records() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let assets = crate::assets::Assets::load(&PathBuf::from(root)).expect("assets");
    let hay_states: Vec<_> = (0..assets.registry.len())
        .filter_map(|i| assets.registry.state(BlockStateId(i as u32)))
        .filter(|state| state.name == "minecraft:hay_block")
        .map(|state| horizon_world::poi::PoiExtension {
            state: state.clone(),
            poi: "minecraft:home".into(),
        })
        .collect();
    assert_eq!(hay_states.len(), 3);
    // The tables are built once per registry, so they keep the addition.
    let tables = horizon_world::poi::with_extensions(hay_states, |refusals| {
        assert_eq!(refusals, Vec::<String>::new());
        SaveTables::new(&assets)
    });
    let hay = assets
        .registry
        .default_state("minecraft:hay_block")
        .unwrap();
    assert_eq!(tables.poi[hay.0 as usize], Some(("minecraft:home", 1)));
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    assert_eq!(tables.poi[stone.0 as usize], None);
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(3, 70, 3, hay.0);
    chunk.set(4, 70, 3, stone.0);
    let saved = encode_poi(&chunk, &tables, None, None).expect("records");
    let Some(Tag::Compound(sections)) = saved.tag.get("Sections") else {
        panic!("no sections");
    };
    let Some(Tag::List(records)) = sections[&"4".into()].get("Records") else {
        panic!("no records");
    };
    let records: Vec<_> = records
        .iter()
        .map(|r| (text(r.get("type")).unwrap(), r.get("pos").cloned()))
        .collect();
    assert_eq!(
        records,
        [("minecraft:home".into(), Some(Tag::IntArray(vec![3, 70, 3])))]
    );
}

#[test]
fn a_chunk_that_loses_its_last_poi_saves_empty_sections() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let root = PathBuf::from(root);
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.to_path_buf(),
        ))
        .expect("biomes"),
    );
    let bell = assets.registry.default_state("minecraft:bell").unwrap().0;
    let dir = std::env::temp_dir().join(format!("horizon-poi-save-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let _ = save.tables.set(Arc::new(SaveTables::new(&assets)));
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(5, 71, 5, bell);
    let sections = |save: &SaveDir| match save.read_record("poi", 0, 0)?.tag.get("Sections") {
        Some(Tag::Compound(s)) => Some(s.len()),
        _ => None,
    };
    save.save_later(&[Arc::new(chunk.clone())], &assets.registry, &biomes)
        .unwrap();
    save.flush().unwrap();
    assert_eq!(sections(&save), Some(1));
    chunk.set(5, 71, 5, 0);
    save.save_later(&[Arc::new(chunk)], &assets.registry, &biomes)
        .unwrap();
    save.flush().unwrap();
    assert_eq!(
        sections(&SaveDir::new(dir.clone(), LevelShape::OVERWORLD)),
        Some(0)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn saved_poi_records_keep_their_claims() {
    let record = |pos: [i32; 3], kind: &str, tickets: Option<i32>| {
        let mut r = vec![("pos", Tag::IntArray(pos.to_vec())), ("type", string(kind))];
        if let Some(t) = tickets {
            r.push(("free_tickets", Tag::Int(t)));
        }
        Tag::compound(r)
    };
    let poi = |records: Vec<Tag>| {
        let mut sections = Compound::new();
        sections.insert(
            "4".into(),
            Tag::compound([("Valid", Tag::Byte(1)), ("Records", Tag::List(records))]),
        );
        poi_root(sections)
    };
    let old = poi(vec![
        record([1, 70, 1], "minecraft:home", None),
        record([5, 71, 5], "minecraft:meeting", Some(30)),
    ]);
    let mut saved = poi(vec![
        record([1, 70, 1], "minecraft:home", Some(1)),
        record([5, 71, 5], "minecraft:meeting", Some(32)),
        record([9, 71, 9], "minecraft:home", Some(1)),
    ]);
    keep_claims(&mut saved, &old);
    let expected = poi(vec![
        record([1, 70, 1], "minecraft:home", None),
        record([5, 71, 5], "minecraft:meeting", Some(30)),
        record([9, 71, 9], "minecraft:home", Some(1)),
    ]);
    assert_eq!(saved.tag, expected.tag);
}

/// `PoiSection.pack` writes each record's own free tickets: its type's max
/// minus the tickets taken on it. A claimed bed (max 1, one taken) omits
/// `free_tickets`; a meeting point (max 32, two taken) writes 30; a record
/// nobody holds stays at its max.
#[test]
fn poi_records_encode_their_taken_tickets() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let assets = crate::assets::Assets::load(&PathBuf::from(root)).expect("assets");
    let tables = SaveTables::new(&assets);
    let state = |name: &str, props: &[(&str, &str)]| {
        let mut s = assets
            .registry
            .state(assets.registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (k, v) in props {
            s.properties.insert((*k).into(), (*v).into());
        }
        assets.registry.id(&s).unwrap().0
    };
    let mut chunk = Chunk::empty(2, -1);
    chunk.set(1, 70, 1, state("minecraft:red_bed", &[("part", "head")]));
    chunk.set(5, 71, 5, state("minecraft:bell", &[]));
    let taken: HashMap<[i32; 3], i32> = HashMap::from([([33, 70, -15], 1), ([37, 71, -11], 2)]);
    let saved = encode_poi(&chunk, &tables, None, Some(&taken)).expect("records");
    let Some(Tag::Compound(sections)) = saved.tag.get("Sections") else {
        panic!("no sections");
    };
    let Some(Tag::List(records)) = sections[&"4".into()].get("Records") else {
        panic!("no records");
    };
    let free = |pos: &[i32; 3]| {
        let record = records
            .iter()
            .find(|r| r.get("pos") == Some(&Tag::IntArray(pos.to_vec())))
            .unwrap();
        number(record.get("free_tickets"))
    };
    assert_eq!(free(&[33, 70, -15]), None);
    assert_eq!(free(&[37, 71, -11]), Some(30));
}

#[test]
fn level_attachments_survive_save_and_load() {
    use horizon_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments,
    };
    let dir =
        std::env::temp_dir().join(format!("horizon-level-attachments-{}", std::process::id()));
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let key = AttachmentType {
        namespace: "test",
        name: "counter",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("count".into(), Tag::Int(*n))].into()),
            decode: |c: &Compound| match c.get(&"count".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    let mut map = Attachments::default();
    key.set(&mut map, horizon_mod_runtime::attachments::Holder::Level, 7)
        .unwrap();
    save.save_attachments(&map).unwrap();
    assert_eq!(
        key.get(
            &mut save.load_attachments(),
            horizon_mod_runtime::attachments::Holder::Level
        ),
        Ok(7)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn loaded_chunk_uses_saved_monument_from_its_referenced_start_chunk() {
    use horizon_core::{
        geometry::Direction,
        random::{LegacyRandom, WorldgenRandom},
    };
    use horizon_world::worldgen::structure::{
        legacy::{LegacyPiece, random_horizontal},
        monument::MonumentBuilding,
    };
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let assets = Arc::new(crate::assets::Assets::load(&root).expect("assets"));
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .expect("biomes"),
    );
    let item_data = crate::test_resources::item_data(
        &root,
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let inner = Arc::new(
        crate::vanillagen::VanillaTerrain::new(
            crate::vanillagen::TerrainResources {
                data: None,
                dir: &root.join("worldgen"),
                registry: &assets.registry,
                biomes: &biomes,
                item_data: &item_data,
            },
            12345,
        )
        .unwrap(),
    );
    // A moved, rotated monument that generation cannot reproduce at the owning chunk.
    // Vanilla reseeds, draws the default even with a saved orientation, then rebuilds.
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    random.set_large_feature_seed(12345, -2, 3);
    random_horizontal(&mut random);
    let top = MonumentBuilding::new(&mut random, 100, -300, Direction::East);
    // `StructureStart.createTag` writes no `id` since 26.4.
    let expected = Tag::compound([
        ("ChunkX", Tag::Int(-2)),
        ("ChunkZ", Tag::Int(3)),
        ("references", Tag::Int(5)),
        (
            "Children",
            Tag::List(vec![Tag::Compound(top.save().unwrap())]),
        ),
    ]);
    let mut saved = encode(&Chunk::empty(-2, 3), &assets.registry, &biomes);
    let Some(Tag::Compound(structures)) = saved.tag.get_mut("structures") else {
        panic!("structures")
    };
    structures.insert(
        "starts".into(),
        Tag::compound([("minecraft:monument", expected.clone())]),
    );
    let save = Arc::new(SaveDir::new(
        std::env::temp_dir().join(format!("horizon-saved-monument-{}", std::process::id())),
        LevelShape::OVERWORLD,
    ));
    save.pending
        .lock()
        .unwrap()
        .insert((Folder::Region, -2, 3), (0, Record::Tag(Arc::new(saved))));
    let generator = Persistent {
        inner: inner.clone(),
        save,
        registry: assets,
        biomes,
    };
    let mut worker = generator.worker();
    let mut referring = Chunk::empty(-1, 3);
    referring
        .structure_refs
        .push(("minecraft:monument".into(), (-2, 3)));
    generator.prepare_loaded(&mut worker, &referring);
    let starts = inner.starts_at(-2, 3);
    let restored = starts
        .iter()
        .find(|s| s.name == "minecraft:monument")
        .expect("referenced saved monument");
    assert_eq!(restored.save(), Some(expected));
}

#[test]
fn loaded_chunk_uses_saved_jigsaw_from_its_referenced_start_chunk() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let root = PathBuf::from(root);
    let assets = Arc::new(crate::assets::Assets::load(&root).expect("assets"));
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .expect("biomes"),
    );
    let item_data = crate::test_resources::item_data(
        &root,
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let inner = Arc::new(
        crate::vanillagen::VanillaTerrain::new(
            crate::vanillagen::TerrainResources {
                data: None,
                dir: &root.join("worldgen"),
                registry: &assets.registry,
                biomes: &biomes,
                item_data: &item_data,
            },
            12345,
        )
        .unwrap(),
    );
    let mut original = inner
        .structure_start("minecraft:ancient_city", 2, -3)
        .unwrap();
    Arc::get_mut(&mut original).unwrap().references = 4;
    let starts = Tag::compound([
        ("minecraft:ancient_city", original.save().unwrap()),
        (
            "minecraft:mineshaft",
            Tag::compound([("id", string("INVALID"))]),
        ),
    ]);
    let mut saved = encode(&Chunk::empty(2, -3), &assets.registry, &biomes);
    let Tag::Compound(root) = &mut saved.tag else {
        panic!("chunk root")
    };
    let Some(Tag::Compound(structures)) = root.get_mut(&"structures".into()) else {
        panic!("structures")
    };
    structures.insert("starts".into(), starts.clone());
    let loaded = decode(&saved, &assets.registry, &biomes).expect("chunk");
    let Tag::Compound(expected) = &starts else {
        unreachable!()
    };
    assert_eq!(loaded.saved_structure_starts(), Some(expected));
    let again = encode(&loaded, &assets.registry, &biomes);
    assert_eq!(
        again.tag.get("structures").and_then(|s| s.get("starts")),
        Some(&starts)
    );
    let save = Arc::new(SaveDir::new(
        std::env::temp_dir().join(format!("horizon-saved-starts-{}", std::process::id())),
        LevelShape::OVERWORLD,
    ));
    // A pending record is authoritative even before any region file exists.
    save.pending
        .lock()
        .unwrap()
        .insert((Folder::Region, 2, -3), (0, Record::Tag(Arc::new(saved))));
    let generator = Persistent {
        inner: inner.clone(),
        save,
        registry: assets,
        biomes,
    };
    let mut worker = generator.worker();
    let mut referring = Chunk::empty(3, -3);
    referring
        .structure_refs
        .push(("minecraft:ancient_city".into(), (2, -3)));
    generator.prepare_loaded(&mut worker, &referring);
    let starts = inner.starts_at(2, -3);
    let restored = starts
        .iter()
        .find(|s| s.name == original.name)
        .expect("referenced saved start");
    assert_eq!(restored.save(), original.save());
    assert_eq!(format!("{restored:?}"), format!("{original:?}"));
}

/// The three scattered-feature starts (desert pyramid, jungle temple,
/// buried treasure) are generated by the worldgen code, written through
/// the level's own chunk writer, read back with its reader, and the
/// generation that continues from them places the same chests, traps and
/// loot tables. A saved start that loses its state would regenerate the
/// loot or the buried-treasure search.
#[test]
fn saved_scattered_starts_reload_chests_traps_and_continue_placement() {
    use super::*;
    use crate::streaming::Proto;
    use crate::vanillagen::{TerrainResources, VanillaTerrain};
    use horizon_world::native_load_context::DataLoadOrigin;
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let root = PathBuf::from(root);
    if !root.join("worldgen/world_presets.json").exists() {
        eprintln!("skipping: no worldgen bundle at {}", root.display());
        return;
    }
    let assets = Arc::new(crate::assets::Assets::load(&root).expect("assets"));
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .expect("biomes"),
    );
    let item_data =
        crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).expect("item data");
    let worldgen = root.join("worldgen");
    let resources = TerrainResources {
        data: None,
        dir: &worldgen,
        registry: &assets.registry,
        biomes: &biomes,
        item_data: &item_data,
    };
    // The names, their placed loot, and the chest/trap flags a placed
    // start carries.
    let specs: [(&str, &[(&str, usize)], &[&str]); 3] = [
        (
            "minecraft:desert_pyramid",
            &[("minecraft:chests/desert_pyramid", 4)],
            &[
                "hasPlacedChest0",
                "hasPlacedChest1",
                "hasPlacedChest2",
                "hasPlacedChest3",
            ],
        ),
        (
            "minecraft:jungle_pyramid",
            &[
                ("minecraft:chests/jungle_temple", 2),
                ("minecraft:chests/jungle_temple_dispenser", 2),
            ],
            &[
                "placedMainChest",
                "placedHiddenChest",
                "placedTrap1",
                "placedTrap2",
            ],
        ),
        (
            "minecraft:buried_treasure",
            &[("minecraft:chests/buried_treasure", 1)],
            &[],
        ),
    ];
    let inner = Arc::new(VanillaTerrain::new(resources, 1234).expect("terrain"));
    let start_chunk = |name: &str| -> ChunkPos {
        let names = [name.to_owned()];
        // A placement-set start, as `/locate structure` and an exploration
        // map find one: generated by the worldgen code, not written here.
        for radius in [64, 256, 1024] {
            if let Some((found, at)) = inner.locate(&names, [0, 64, 0], radius) {
                assert_eq!(found, name);
                return ChunkPos::new(at[0] >> 4, at[2] >> 4);
            }
        }
        panic!("no {name} start near the origin");
    };
    let loot_table = |tag: &Tag| -> Option<String> {
        let Tag::Compound(map) = tag else { return None };
        let Tag::String(table) = map.get(&"LootTable".into())? else {
            return None;
        };
        Some(table.to_string_lossy())
    };
    let entities = |list: &[Tag], table: &str| -> Vec<Tag> {
        list.iter()
            .filter(|tag| loot_table(tag).as_deref() == Some(table))
            .cloned()
            .collect()
    };
    let flag = |tag: &Compound, key: &str| -> bool {
        matches!(tag.get(&key.into()), Some(Tag::Byte(v)) if *v != 0)
    };
    // The dimensions, settled height and chest/trap flags are the first
    // piece's fields, not the start's.
    fn piece_tag(start: &Compound) -> &Compound {
        match start.get(&"Children".into()) {
            Some(Tag::List(children)) => match children.first() {
                Some(Tag::Compound(piece)) => piece,
                _ => panic!("start has a piece"),
            },
            _ => panic!("start has children"),
        }
    }
    let raw_start = |proto: &SavedProto, name: &str| -> Compound {
        match proto
            .column
            .saved_structure_starts()
            .and_then(|starts| starts.get(&name.into()).cloned())
        {
            Some(Tag::Compound(map)) => map,
            other => panic!("{name}: no saved start: {other:?}"),
        }
    };
    let typed_start = |proto: &SavedProto, name: &str| -> Compound {
        match proto
            .column
            .structure_starts
            .iter()
            .find(|start| start.name == name)
            .and_then(|start| start.save())
        {
            Some(Tag::Compound(map)) => map,
            other => panic!("{name}: no generated start: {other:?}"),
        }
    };
    let save_dir = |which: &str, index: usize| -> PathBuf {
        std::env::temp_dir().join(format!(
            "horizon-saved-scattered-{which}-{}-{index}",
            std::process::id()
        ))
    };
    let write_protos = |dir: &Path, protos: Vec<SavedProto>| {
        let save = SaveDir::new(dir.to_path_buf(), LevelShape::OVERWORLD);
        let _ = save.tables.set(Arc::new(SaveTables::new(&assets)));
        save.save_protos(protos, &assets.registry, &biomes)
            .expect("save proto chunks");
        save.flush().expect("flush");
    };
    for (index, (name, loot, flags)) in specs.into_iter().enumerate() {
        let at = start_chunk(name);
        let (sx, sz) = (at.x, at.z);
        // The region at STATUS terrain: generation has made the start,
        // nothing has been placed yet.
        let mut worker = inner.worker();
        let terrain: [Proto; 9] = std::array::from_fn(|i| {
            inner.proto(&mut worker, sx + i as i32 % 3 - 1, sz + i as i32 / 3 - 1)
        });
        let before_region: Vec<SavedProto> = terrain
            .iter()
            .map(|proto| inner.saved_proto(proto).expect("proto"))
            .collect();
        let before = typed_start(&before_region[4], name);
        let start = before_region[4]
            .column
            .structure_starts
            .iter()
            .find(|start| start.name == name)
            .unwrap_or_else(|| panic!("{name} is the start of its chunk"));
        let bounds = start
            .pieces
            .iter()
            .map(|piece| piece.bounding_box())
            .reduce(|mut a, b| {
                a.encapsulate(&b);
                a
            })
            .expect("pieces");
        // Save the proto chunks and read the same record back. The
        // start is marked referenced as an exploration map that found it
        // would: a regenerated start has no references, a loaded one does.
        let mut before = before;
        before.insert("references".into(), Tag::Int(1));
        let first = save_dir("first", index);
        let save = SaveDir::new(first.clone(), LevelShape::OVERWORLD);
        let _ = save.tables.set(Arc::new(SaveTables::new(&assets)));
        let tables = save.tables.get().cloned().expect("save tables");
        let mut records = Vec::new();
        for (i, proto) in before_region.iter().enumerate() {
            let mut root = encode_proto(
                proto,
                &assets.registry,
                &biomes,
                Some(tables.as_ref()),
                LevelShape::OVERWORLD,
            );
            if i == 4 {
                let Tag::Compound(root) = &mut root.tag else {
                    panic!("{name}: root")
                };
                let Tag::Compound(structures) =
                    root.get_mut(&"structures".into()).expect("structures")
                else {
                    panic!("{name}: structures")
                };
                let Tag::Compound(starts) = structures.get_mut(&"starts".into()).expect("starts")
                else {
                    panic!("{name}: starts")
                };
                let Tag::Compound(start) = starts.get_mut(&name.into()).expect("start") else {
                    panic!("{name}: start")
                };
                start.insert("references".into(), Tag::Int(1));
            }
            records.push(((proto.column.x, proto.column.z), Some(root)));
        }
        save.write_records("region", records, true)
            .expect("write saved proto chunks");
        drop(save);
        let reader = SaveDir::new(first.clone(), LevelShape::OVERWORLD);
        let _ = reader.tables.set(Arc::new(SaveTables::new(&assets)));
        let loaded = reader
            .load_proto(sx, sz, &assets.registry, &biomes)
            .expect("saved proto chunk");
        assert!(!loaded.decorated, "{name}: saved before decoration");
        assert_eq!(
            raw_start(&loaded, name),
            before,
            "{name}: the saved start reads back before generation continues"
        );
        // A fresh generator over the save continues the statuses: the
        // saved start is loaded and its pieces place chests and traps.
        let reopened = Arc::new(VanillaTerrain::new(resources, 1234).expect("terrain"));
        let generator = Persistent {
            inner: reopened.clone(),
            save: Arc::new(reader),
            registry: assets.clone(),
            biomes: biomes.clone(),
        };
        let mut worker = generator.worker();
        let mut region: [Proto; 9] = std::array::from_fn(|i| {
            generator.proto(&mut worker, sx + i as i32 % 3 - 1, sz + i as i32 / 3 - 1)
        });
        generator.decorate(&mut worker, &mut region);
        let placed = reopened
            .saved_proto(&region[4])
            .unwrap_or_else(|| panic!("{name}: decorated proto chunk"));
        assert!(placed.decorated, "{name}: generation continued");
        let placed_start = typed_start(&placed, name);
        for &(table, count) in loot {
            let found = entities(&placed.block_entities, table);
            assert_eq!(
                found.len(),
                count,
                "{name}: {table} placed after loading the saved start"
            );
            for entity in &found {
                let Tag::Compound(map) = entity else {
                    unreachable!()
                };
                let pos = ["x", "y", "z"].map(|key| match map.get(&key.into()) {
                    Some(Tag::Int(v)) => *v,
                    other => panic!("{name}: {table} has {key}: {other:?}"),
                });
                // Chests and traps sit inside the piece's footprint;
                // some (the pyramid cellars) are below its saved box.
                assert!(
                    bounds.min[0] <= pos[0]
                        && pos[0] <= bounds.max[0]
                        && bounds.min[2] <= pos[2]
                        && pos[2] <= bounds.max[2],
                    "{name}: {table} at {pos:?} outside its pieces' footprint {bounds:?}"
                );
            }
        }
        assert_eq!(
            placed_start.get(&"references".into()),
            Some(&Tag::Int(1)),
            "{name}: placement uses the loaded start's references"
        );
        for &key in flags {
            assert!(
                flag(piece_tag(&placed_start), key),
                "{name}: {key} after placement"
            );
        }
        // The dimensions survive placement; the settled height is read
        // only after placement, and compared across the second save below.
        let before_piece = piece_tag(&before);
        let placed_piece = piece_tag(&placed_start);
        for key in ["Width", "Height", "Depth"] {
            assert_eq!(
                placed_piece.get(&key.into()),
                before_piece.get(&key.into()),
                "{name}: {key} survives save, load and placement"
            );
        }
        if name != "minecraft:buried_treasure" {
            assert!(
                matches!(placed_piece.get(&"HPos".into()), Some(Tag::Int(h)) if *h >= 0),
                "{name}: placement settled the height it saves"
            );
        }
        // Save the decorated proto chunks: block entities carry the loot
        // table and its seed, so a regenerated chest would differ.
        let decorated: Vec<SavedProto> = region
            .iter()
            .map(|proto| reopened.saved_proto(proto).expect("decorated proto"))
            .collect();
        let center_entities = decorated[4].block_entities.clone();
        let second = save_dir("second", index);
        write_protos(&second, decorated);
        let reader = SaveDir::new(second.clone(), LevelShape::OVERWORLD);
        let _ = reader.tables.set(Arc::new(SaveTables::new(&assets)));
        let loaded = reader
            .load_proto(sx, sz, &assets.registry, &biomes)
            .expect("saved decorated proto chunk");
        assert!(loaded.decorated, "{name}: chests saved with features");
        assert_eq!(
            loaded.block_entities, center_entities,
            "{name}: chests, traps and loot tables survive the save"
        );
        assert_eq!(
            raw_start(&loaded, name),
            placed_start,
            "{name}: the placed start survives the save"
        );
        for &(table, count) in loot {
            assert_eq!(
                entities(&loaded.block_entities, table).len(),
                count,
                "{name}: {table} kept by the reader"
            );
        }
        // And the next worker starts from the same saved state: generating
        // the saved chunk again restores its block entities rather than
        // placing new loot.
        let reopened = Arc::new(VanillaTerrain::new(resources, 1234).expect("terrain"));
        let generator = Persistent {
            inner: reopened.clone(),
            save: Arc::new(reader),
            registry: assets.clone(),
            biomes: biomes.clone(),
        };
        let mut worker = generator.worker();
        let restored = generator.proto(&mut worker, sx, sz);
        let restored = reopened
            .saved_proto(&restored)
            .expect("restored proto chunk");
        assert_eq!(
            restored.block_entities, center_entities,
            "{name}: a restored chunk keeps its chests, traps and loot seeds"
        );
        assert_eq!(
            typed_start(&restored, name),
            placed_start,
            "{name}: a restored chunk keeps its start"
        );
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }
}

pub(super) fn chunk_assets() -> Option<(crate::assets::Assets, Biomes)> {
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root,
    ))
    .expect("biomes");
    Some((assets, biomes))
}

#[test]
fn chunk_attachments_survive_save_and_load() {
    use horizon_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let key = AttachmentType {
        namespace: "test",
        name: "counter",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("count".into(), Tag::Int(*n))].into()),
            decode: |c: &Compound| match c.get(&"count".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    let mut chunk = Chunk::empty(2, 3);
    let mut extras = ChunkExtras::default();
    key.set(
        &mut extras.attachments,
        horizon_mod_runtime::attachments::Holder::Level,
        42,
    )
    .unwrap();
    let mut block_data = horizon_mod_runtime::attachments::Attachments::default();
    key.set(
        &mut block_data,
        horizon_mod_runtime::attachments::Holder::Level,
        21,
    )
    .unwrap();
    let pos = (33, 64, 50);
    let chest = assets.registry.default_state("minecraft:chest").unwrap();
    chunk.set(1, 64, 2, chest.0);
    chunk
        .block_entities
        .push((pos, BlockEntity::Chest(vec![None; 27])));
    extras.block_entity_attachments.push((pos, block_data));
    chunk.saved = Some(Arc::new(extras));
    let saved = encode(&chunk, &assets.registry, &biomes);
    let mut loaded = decode(&saved, &assets.registry, &biomes).expect("chunk");
    assert_eq!(
        key.get(
            &mut Arc::make_mut(loaded.saved.as_mut().unwrap()).attachments,
            horizon_mod_runtime::attachments::Holder::Level
        ),
        Ok(42)
    );
    let extras = Arc::make_mut(loaded.saved.as_mut().unwrap());
    assert_eq!(extras.block_entity_attachments[0].0, pos);
    assert_eq!(
        key.get(
            &mut extras.block_entity_attachments[0].1,
            horizon_mod_runtime::attachments::Holder::Level
        ),
        Ok(21)
    );
}

#[test]
fn unopened_pending_containers_save_their_loot_table() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let tables = SaveTables::new(&assets);
    let chest = assets.registry.default_state("minecraft:chest").unwrap();
    let mut slots = vec![None; 27];
    slots[3] = Some(crate::items::ItemStack::new("minecraft:bone", 2));
    let mut chunk = Chunk::empty(0, 0);
    chunk.set(1, 64, 2, chest.0);
    chunk
        .block_entities
        .push(((1, 64, 2), BlockEntity::Chest(slots.clone())));
    let pending = PendingContainerLoot {
        table: string("minecraft:chests/simple_dungeon"),
        seed: Some(Tag::Long(42)),
    };
    chunk.block_entities[0].1.slots_mut().fill(None);
    chunk.saved = Some(Arc::new(ChunkExtras {
        pending_loot: [((1, 64, 2), pending)].into_iter().collect(),
        ..ChunkExtras::default()
    }));
    let saved_chest = |chunk: &Chunk| -> Tag {
        let saved = encode_with(
            chunk,
            &assets.registry,
            &biomes,
            Some(&tables),
            LevelShape::OVERWORLD,
        );
        let Some(Tag::List(list)) = saved.tag.get("block_entities") else {
            panic!("no block entities");
        };
        list[0].clone()
    };
    let unopened = saved_chest(&chunk);
    assert_eq!(
        text(unopened.get("LootTable")).as_deref(),
        Some("minecraft:chests/simple_dungeon")
    );
    assert_eq!(number(unopened.get("LootTableSeed")), Some(42));
    assert!(unopened.get("Items").is_none());
    Arc::make_mut(chunk.saved.as_mut().unwrap())
        .pending_loot
        .remove(&(1, 64, 2));
    // The shared unpack transition consumes metadata before inventory changes.
    if let BlockEntity::Chest(s) = &mut chunk.block_entities[0].1 {
        s[3] = None;
        s[4] = Some(crate::items::ItemStack::new("minecraft:bone", 1));
    }
    let opened = saved_chest(&chunk);
    assert!(opened.get("LootTable").is_none());
    assert!(opened.get("Items").is_some());
    // Loaded with its table, rolled, then emptied: no table, or it refills on load.
    let mut extras = ChunkExtras::clone(chunk.saved.as_ref().unwrap());
    extras.block_entity_sources = vec![(
        (1, 64, 2),
        Tag::compound([
            ("id", string("minecraft:chest")),
            ("x", Tag::Int(1)),
            ("y", Tag::Int(64)),
            ("z", Tag::Int(2)),
            ("LootTable", string("minecraft:chests/simple_dungeon")),
            ("LootTableSeed", Tag::Long(42)),
        ]),
    )];
    chunk.saved = Some(Arc::new(extras));
    if let BlockEntity::Chest(s) = &mut chunk.block_entities[0].1 {
        s.fill(None);
    }
    let emptied = saved_chest(&chunk);
    assert!(emptied.get("LootTable").is_none());
    assert!(emptied.get("LootTableSeed").is_none());
}

#[test]
fn a_tall_level_saves_and_loads_its_whole_height() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let tables = SaveTables::new(&assets);
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    // To The Max's Overworld: -64..2032, 131 sections.
    let shape = LevelShape::new(-64, 2096, 2096, true, false).unwrap();
    let mut chunk = Chunk::with_layout(0, 0, shape.column());
    chunk.set(0, -64, 0, stone.0);
    chunk.set(0, 2000, 0, stone.0);
    let saved = encode_with(&chunk, &assets.registry, &biomes, Some(&tables), shape);
    assert_eq!(number(saved.tag.get("yPos")), Some(-4));
    let Some(Tag::List(sections)) = saved.tag.get("sections") else {
        panic!("no sections");
    };
    assert_eq!(sections.len(), 131);
    // 12-bit heightmap entries: y 2000's top reads 2001 - -64.
    let Some(Tag::LongArray(surface)) = saved
        .tag
        .get("Heightmaps")
        .and_then(|h| h.get("WORLD_SURFACE"))
    else {
        panic!("no WORLD_SURFACE");
    };
    assert_eq!(surface[0] & 0xfff, 2065);
    assert_eq!(number(saved.tag.get("DataVersion")), Some(5141));
    assert!(saved.tag.get("status").is_some() && saved.tag.get("Status").is_none());
    assert!(
        sections
            .iter()
            .all(|s| s.get("biomes").is_some() && s.get("noise_biomes").is_none())
    );
    let back = decode_with(
        &saved,
        &assets.registry,
        &biomes,
        Some(&tables),
        shape.column(),
    )
    .expect("decodes");
    assert_eq!(back.sections.len(), 131);
    assert_eq!(back.get(0, 2000, 0), stone.0);
    assert_eq!(back.get(0, -64, 0), stone.0);
    // Read into the vanilla column, the sections above it are left out.
    let short = decode_with(
        &saved,
        &assets.registry,
        &biomes,
        Some(&tables),
        ColumnLayout::VANILLA,
    )
    .expect("decodes");
    assert_eq!(short.sections.len(), SECTIONS);
    assert_eq!(short.get(0, 2000, 0), 0);
    assert_eq!(short.get(0, -64, 0), stone.0);
}

/// `BlockEntity.getPosFromTag`: a block entity saved under another chunk's
/// coordinates is read into the chunk that saved it (vanilla warns and
/// keeps the low four bits), instead of landing where that chunk has no
/// block.
#[test]
fn a_block_entity_saved_under_another_chunks_coordinates_moves_here() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    // The destination must contain a chest: the fork validates saved block
    // entity membership before loading, independently of position repair.
    // The current saved block-state codec uses `id`, not the old `Name` key.
    let tag = horizon_core::nbt::parse_snbt(
            r#"{xPos:0,zPos:0,yPos:-4,Status:"minecraft:full",sections:[{Y:4b,block_states:{palette:[{id:"minecraft:chest"}]}}],block_entities:[{id:"minecraft:chest",x:37,y:70,z:-3,Items:[]}]}"#,
        )
        .unwrap()
        .0;
    let chunk = decode_with(
        &NamedTag {
            name: "".into(),
            tag,
        },
        &assets.registry,
        &biomes,
        None,
        ColumnLayout::VANILLA,
    )
    .expect("chunk");
    let positions: Vec<(i32, i32, i32)> = chunk.block_entities.iter().map(|(p, _)| *p).collect();
    assert_eq!(
        positions,
        [(5, 70, 13)],
        "moved into the chunk that saved it"
    );
    let order = &chunk.saved.as_ref().expect("extras").block_entity_order;
    assert_eq!(
        order,
        &[(5, 70, 13)],
        "load order follows the moved position"
    );
}

#[test]
fn nether_and_end_chunks_save_with_their_own_height() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let tables = SaveTables::new(&assets);
    let rack = assets
        .registry
        .default_state("minecraft:netherrack")
        .unwrap();
    let mut chunk = Chunk::empty(0, 0);
    for y in 0..128 {
        chunk.set(0, y, 0, rack.0);
    }
    let saved = encode_with(
        &chunk,
        &assets.registry,
        &biomes,
        Some(&tables),
        LevelShape::NETHER,
    );
    assert_eq!(number(saved.tag.get("yPos")), Some(0));
    let Some(Tag::List(sections)) = saved.tag.get("sections") else {
        panic!("no sections");
    };
    let ys: Vec<i32> = sections
        .iter()
        .filter_map(|s| number(s.get("Y")).map(|y| y as i32))
        .collect();
    assert_eq!(ys, (0..16).collect::<Vec<_>>());
    let Some(Tag::List(post)) = saved.tag.get("PostProcessing") else {
        panic!("no PostProcessing");
    };
    assert_eq!(post.len(), 16);
    // Heightmap values count from the level's minimum: the column's top
    // block at y=127 reads 128 (vanilla), not 192 (from the Overworld's -64).
    let Some(Tag::LongArray(surface)) = saved
        .tag
        .get("Heightmaps")
        .and_then(|h| h.get("WORLD_SURFACE"))
    else {
        panic!("no WORLD_SURFACE");
    };
    assert_eq!(surface[0] & 0x1ff, 128);
    let overworld = encode_with(
        &chunk,
        &assets.registry,
        &biomes,
        Some(&tables),
        LevelShape::OVERWORLD,
    );
    assert_eq!(number(overworld.tag.get("yPos")), Some(-4));
}

/// The far ring's reads (`lan::far`): a chunk saved with its light, without the gameplay's region
/// cache; none for a chunk not saved, or saved without its light.
#[test]
fn far_reads_take_saved_lit_chunks_only() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let mut lit = Chunk::empty(4, -7);
    lit.set(1, 70, 2, stone.0);
    let mut dark = lit.clone();
    dark.x = 5;
    lit.lit = true;
    let dir = std::env::temp_dir().join(format!("horizon-far-save-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let records = [&lit, &dark].map(|c| ((c.x, c.z), Some(encode(c, &assets.registry, &biomes))));
    save.write_records("region", records.into(), true).unwrap();
    let reopened = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let far = reopened
        .load_far(4, -7, &assets.registry, &biomes)
        .expect("saved with its light");
    assert_eq!(far.block(1, 70, 2), stone);
    assert!(far.lit && far.light_loaded);
    assert!(
        reopened
            .load_far(5, -7, &assets.registry, &biomes)
            .is_none()
    );
    assert!(
        reopened
            .load_far(6, -7, &assets.registry, &biomes)
            .is_none()
    );
    assert!(reopened.regions.lock().unwrap().is_empty());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn saved_far_surface_reads_builds_and_water_without_gameplay_chunks() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let water = assets.registry.default_state("minecraft:water").unwrap();
    let sand = assets.registry.default_state("minecraft:sand").unwrap();
    let dirt = assets.registry.default_state("minecraft:dirt").unwrap();
    let leaves = assets
        .registry
        .default_state("minecraft:oak_leaves")
        .unwrap();
    let end_stone = assets
        .registry
        .default_state("minecraft:end_stone")
        .unwrap();
    let chorus = assets
        .registry
        .default_state("minecraft:chorus_plant")
        .unwrap();
    let flower = assets
        .registry
        .default_state("minecraft:chorus_flower")
        .unwrap();
    let mut chunk = Chunk::empty(-2, 3);
    chunk.set(0, 109, 0, stone.0);
    chunk.set(3, 121, 5, stone.0);
    chunk.set(3, 122, 5, stone.0);
    chunk.set(3, 120, 5, dirt.0);
    chunk.set(3, 119, 5, dirt.0);
    chunk.set(3, 115, 5, stone.0);
    chunk.set(11, 125, 11, stone.0);
    chunk.set(14, 127, 14, stone.0);
    chunk.set(14, 112, 14, stone.0);
    for y in 95..98 {
        chunk.set(2, y, 6, stone.0);
    }
    chunk.lit = true;
    let mut cave_light = Box::new([0x03; 4096]);
    cave_light[crate::chunk::index(12, 125, 11)] = 0xa7;
    Arc::make_mut(&mut chunk.sections[((121 - MIN_Y) >> 4) as usize]).light =
        Light::full(&cave_light);
    chunk.set(7, 90, 9, sand.0);
    chunk.set(7, 98, 9, leaves.0);
    let forest = biomes.id("minecraft:forest");
    chunk.set_biome_cell(7 / 4, (98 - MIN_Y) / 4, 9 / 4, forest);
    chunk.set(4, 54, 4, sand.0);
    for y in 55..64 {
        chunk.set(4, y, 4, water.0);
    }
    // Chorus is thin and non-solid but still part of the far End.
    chunk.set(12, 100, 2, end_stone.0);
    chunk.set(12, 101, 2, chorus.0);
    chunk.set(12, 102, 2, flower.0);
    let mut saved = encode(&chunk, &assets.registry, &biomes);
    put(
        &mut saved.tag,
        "block_entities",
        Tag::String("not decoded by far sampling".into()),
    );
    let dir = std::env::temp_dir().join(format!("horizon-lod-save-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    save.write_records("region", vec![((-2, 3), Some(saved))], true)
        .unwrap();
    let reopened = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let surfaces = reopened
        .lod_surfaces(-2, 3, &assets, &biomes)
        .expect("saved summary");
    assert_eq!(surfaces[0].surface.unwrap().height, 110);
    assert_eq!(surfaces[0].surface.unwrap().state, stone);
    let narrow_build = surfaces[5 * 16 + 3].surface.unwrap();
    assert_eq!((narrow_build.height, narrow_build.state), (123, stone));
    assert!(
        surfaces[5 * 16 + 2].surface.is_none(),
        "adjacent columns stay distinct"
    );
    let strata = &surfaces[5 * 16 + 3].spans;
    assert_eq!(
        strata
            .iter()
            .map(|span| (span.min, span.max, span.state))
            .collect::<Vec<_>>(),
        vec![(115, 116, stone), (119, 121, dirt), (121, 123, stone)]
    );
    assert!(
        strata.iter().all(|span| span.light == 0x3000),
        "saved cave darkness and block light survive"
    );
    assert_eq!(
        surfaces[11 * 16 + 11].spans[0].light,
        0x70a0,
        "neighbor face light uses separate sky/block channels"
    );
    let boundaries = &surfaces[14 * 16 + 14].spans;
    assert_eq!(boundaries.len(), 2);
    assert!(
        boundaries.iter().all(|span| span.light == 0x30f0),
        "face light crosses section boundaries above and below"
    );
    let across_sections = &surfaces[6 * 16 + 2].spans;
    assert_eq!(across_sections.len(), 1);
    assert_eq!((across_sections[0].min, across_sections[0].max), (95, 98));
    let canopy = surfaces[9 * 16 + 7].surface.unwrap();
    assert_eq!(
        (canopy.height, canopy.state, canopy.biome),
        (99, leaves, forest)
    );
    let underwater = surfaces[4 * 16 + 4].surface.unwrap();
    assert_eq!((underwater.height, underwater.state), (55, sand));
    assert_eq!(underwater.water, Some((64, water)));
    let chorus_column = &surfaces[2 * 16 + 12];
    assert_eq!(
        chorus_column
            .surface
            .map(|surface| (surface.height, surface.state)),
        Some((103, flower))
    );
    assert_eq!(
        chorus_column
            .spans
            .iter()
            .map(|span| (span.min, span.max, span.state))
            .collect::<Vec<_>>(),
        vec![
            (100, 101, end_stone),
            (101, 102, chorus),
            (102, 103, flower)
        ]
    );
    assert!(surfaces[15].surface.is_none(), "saved void stays empty");
    assert!(
        reopened.regions.lock().unwrap().is_empty(),
        "far reads do not grow gameplay region cache"
    );
    let mut proto = encode(&chunk, &assets.registry, &biomes);
    put(
        &mut proto.tag,
        "status",
        string(ChunkStatus::Terrain.name()),
    );
    put(&mut proto.tag, "xPos", Tag::Int(-3));
    save.write_records("region", vec![((-3, 3), Some(proto))], true)
        .unwrap();
    assert!(
        reopened.lod_surfaces(-3, 3, &assets, &biomes).is_none(),
        "unfinished proto saves must not suppress complete decoration"
    );
    let nether = SaveDir::new(dir.clone(), LevelShape::NETHER);
    let dark = nether.lod_surfaces(-2, 3, &assets, &biomes).unwrap();
    assert!(
        dark.iter()
            .flat_map(|c| &c.spans)
            .all(|s| s.light & 0xf0 == 0),
        "no invented skylight in Nether saves"
    );
    struct SavedOnly(Vec<crate::streaming::LodDetail>);
    impl crate::streaming::LodSampler for SavedOnly {
        fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
            panic!("saved data must win")
        }
        fn request_detail(&mut self, chunks: &[(i32, i32)], _: [i32; 2]) {
            assert!(
                chunks.is_empty(),
                "saved builds must not request speculative generation"
            );
        }
        fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
            std::mem::take(&mut self.0)
        }
    }
    let inner = Arc::new(crate::testgen::TestTerrain::new(&assets.registry, &biomes).unwrap());
    let generator = Arc::new(Persistent {
        inner,
        save: Arc::new(reopened),
        registry: Arc::new(assets),
        biomes: Arc::new(biomes),
    });
    let mut sampler = SavedLodSampler {
        stop: Arc::default(),
        generator,
        inner: Box::new(SavedOnly(Vec::new())),
        cache: Default::default(),
        details: Vec::new(),
        approximate: false,
        max_saved_stride: far_lod::SAVED_LOD_STRIDE,
        generated: Arc::new(crate::lod::cache::DiskCache::new(dir.join("far"), 1)),
        bake: None,
        seen: 0,
    };
    use crate::streaming::LodSampler;
    sampler.request_detail(&[(-2, 3)], [-32, 48]);
    let details = sampler.drain_details();
    assert_eq!(details.len(), 1);
    assert_eq!(&details[0].1[..], &surfaces[..]);
    sampler.cache.clear();
    let generated: LodSurfaces = Arc::new(std::array::from_fn(|_| crate::lod::Column::default()));
    sampler.inner = Box::new(SavedOnly(vec![
        ((-2, 3), generated.clone()),
        ((-9, 9), generated.clone()),
    ]));
    let details = sampler.drain_details();
    assert_eq!(
        &details[0].1[..],
        &surfaces[..],
        "unrequested batch neighbours must preserve saved builds"
    );
    assert!(Arc::ptr_eq(&details[1].1, &generated));
    assert!(
        sampler.generated.get(-2, 3).is_none(),
        "saved builds are not cached as generated"
    );
    assert_eq!(sampler.generated.get(-9, 9).unwrap(), generated);
    // A later session reads the generated chunk back instead of
    // generating it again.
    sampler.request_detail(&[(-9, 9)], [-144, 144]);
    assert_eq!(sampler.drain_details()[0].1, generated);
    sampler.inner = crate::streaming::ChunkGenerator::lod_sampler(sampler.generator.inner.clone());
    let grid = sampler.grid(-32, 48, 2, 16);
    for z in 0..8 {
        for x in 0..8 {
            assert_eq!(
                grid[z * 16 + x],
                crate::lod::Column::reduced(&surfaces, x * 2, z * 2, 2),
                "saved builds must override a batched direct grid"
            );
        }
    }
    drop((save, sampler, nether));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saved_far_surface_rejects_invalid_packed_palettes() {
    let mut states = Tag::compound([
        ("palette", Tag::List(vec![Tag::Byte(0), Tag::Byte(1)])),
        ("data", Tag::LongArray(vec![0; 256])),
    ]);
    let mut indices = [9u16; 4096];
    assert_eq!(lod_palette_indices(&states, &mut indices, 4), Some(2));
    assert_eq!(indices, [0; 4096]);
    // Two palette entries take 4 bits a block, 16 blocks a long: block 17
    // is the second of the second long, block 4095 the last of the last.
    let mut data = vec![0i64; 256];
    data[1] = 0x10;
    data[255] = 1 << 60;
    put(&mut states, "data", Tag::LongArray(data));
    assert_eq!(lod_palette_indices(&states, &mut indices, 4), Some(2));
    let set: Vec<usize> = (0..4096).filter(|&i| indices[i] != 0).collect();
    assert_eq!(set, [17, 4095]);
    assert_eq!((indices[17], indices[4095]), (1, 1));
    put(&mut states, "data", Tag::LongArray(vec![0; 255]));
    assert_eq!(lod_palette_indices(&states, &mut indices, 4), None);
    put(&mut states, "palette", Tag::List(Vec::new()));
    assert_eq!(lod_palette_indices(&states, &mut indices, 4), None);
    // One entry needs no data; the biomes' 64 cells pack from 1 bit.
    let one = Tag::compound([("palette", Tag::List(vec![Tag::Byte(0)]))]);
    let mut cells = [9u16; 64];
    assert_eq!(lod_palette_indices(&one, &mut cells, 1), Some(1));
    assert_eq!(cells, [0; 64]);
    let three = Tag::compound([
        ("palette", Tag::List(vec![Tag::Byte(0); 3])),
        // 2 bits a cell, 32 cells a long: cell 1 is 2, cell 33 is 1.
        ("data", Tag::LongArray(vec![0b1000, 0b0100])),
    ]);
    assert_eq!(lod_palette_indices(&three, &mut cells, 1), Some(3));
    assert_eq!((cells[0], cells[1], cells[33], cells[63]), (0, 2, 1, 0));
}

#[test]
#[ignore = "daily"]
fn saved_far_surface_checks_packed_indices_against_their_palettes() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let forest = biomes.id("minecraft:forest");
    let desert = biomes.id("minecraft:desert");
    assert!(forest != 0 && desert != 0 && forest != desert);
    // One section, y 0..16. Blocks: air and stone, 4 bits a block.
    // Biomes: three of them, 2 bits a 4x4x4 cell, 32 cells a long.
    let chunk = |blocks: Vec<i64>, cells: i64| NamedTag {
        name: "".into(),
        tag: Tag::compound([(
            "sections",
            Tag::List(vec![Tag::compound([
                ("Y", Tag::Byte(0)),
                (
                    "block_states",
                    Tag::compound([
                        (
                            "palette",
                            Tag::List(vec![
                                Tag::String("minecraft:air".into()),
                                Tag::String("minecraft:stone".into()),
                            ]),
                        ),
                        ("data", Tag::LongArray(blocks)),
                    ]),
                ),
                (
                    "biomes",
                    Tag::compound([
                        (
                            "palette",
                            Tag::List(vec![
                                Tag::String("minecraft:forest".into()),
                                Tag::String("minecraft:desert".into()),
                                Tag::String("minecraft:plains".into()),
                            ]),
                        ),
                        ("data", Tag::LongArray(vec![cells, 0])),
                    ]),
                ),
            ])]),
        )]),
    };
    let decode = |root: &NamedTag| {
        decode_lod_surfaces(root, &assets, &biomes, LevelShape::OVERWORLD.column(), true)
    };
    // Stone in the bottom layer (the first 256 blocks, 16 a long).
    let mut blocks = vec![0i64; 256];
    blocks[..16].fill(0x1111_1111_1111_1111);
    // The first cell (x 0..4) is desert, the second (x 4..8) names a
    // fourth biome the palette does not have, the others are forest.
    let columns = decode(&chunk(blocks.clone(), 0b1101)).expect("a valid section");
    let surface = |x: usize| columns[x].surface.unwrap();
    assert_eq!((surface(0).height, surface(0).state), (1, stone));
    assert_eq!(surface(0).biome, desert);
    assert_eq!(surface(4).biome, 0, "an index past the palette is no biome");
    assert_eq!(surface(8).biome, forest);
    // The last block names a third state the palette does not have.
    blocks[255] = 2 << 60;
    assert!(
        decode(&chunk(blocks, 0b1101)).is_none(),
        "a block index past the palette makes no far columns"
    );
}

/// #6386: far terrain looked a section's palette and data up by name for
/// each of its 4096 blocks, and its biomes again for each block it kept:
/// milliseconds for one saved chunk, most of them over the air above the
/// ground, on every far sampling thread.
#[test]
#[ignore = "daily"]
fn saved_far_surface_reads_a_section_once_not_once_a_block() {
    let Some((assets, biomes)) = chunk_assets() else {
        return;
    };
    let dandelion = assets
        .registry
        .default_state("minecraft:dandelion")
        .unwrap();
    // A flower in each section and air around it: nothing far terrain
    // keeps, so what is left to pay is reading the sections' blocks, as
    // loading the chunk for play does.
    let mut chunk = Chunk::empty(3, -5);
    for section in 0..chunk.sections.len() as i32 {
        chunk.set(8, MIN_Y + section * 16 + 8, 8, dandelion.0);
    }
    let saved = encode(&chunk, &assets.registry, &biomes);
    let layout = LevelShape::OVERWORLD.column();
    let far = || decode_lod_surfaces(&saved, &assets, &biomes, layout, true);
    let columns = far().expect("far columns");
    assert!(
        columns
            .iter()
            .all(|column| column.surface.is_none() && column.spans.is_empty()),
        "a flower is no far terrain"
    );
    // The fastest of several runs of each, taken in turns, so that a busy
    // machine does not decide.
    let time = |run: &dyn Fn()| {
        let started = std::time::Instant::now();
        run();
        started.elapsed()
    };
    let (mut far_time, mut load_time) = (Duration::MAX, Duration::MAX);
    for _ in 0..25 {
        far_time = far_time.min(time(&|| {
            std::hint::black_box(far());
        }));
        load_time = load_time.min(time(&|| {
            std::hint::black_box(decode_with(&saved, &assets.registry, &biomes, None, layout));
        }));
    }
    // Measured, optimized and not: 3 to 8 loads (the light layers come on
    // top of the blocks), and 100 to 300 with a lookup by name for each
    // block.
    assert!(
        far_time <= load_time * 32,
        "the far columns of a chunk took {far_time:?}, loading it {load_time:?}"
    );
}

#[test]
fn save_batch_preserves_order_coordinates_and_ownership() {
    let mut entities = HashMap::new();
    let mut names = HashMap::new();
    for x in [i32::MIN, -17, -16, -1, 0, 15, 16, i32::MAX] {
        for z in [-17, -16, -1, 0, 15, 16] {
            let p = (x, 64, z);
            entities.insert(p, BlockEntity::Chest(vec![None; 27]));
            names.insert(p, string(&format!("container {x},{z}")));
        }
    }
    // Names without a modelled entity must also survive the snapshot.
    names.insert((-2, 80, -3), string("orphan name"));
    let mut source = Chunk::empty(-1, -1);
    source
        .block_entities
        .push(((99, 0, 99), BlockEntity::Chest(vec![])));
    source.block_names.push(((99, 0, 99), string("stale")));
    source.saved = Some(Arc::new(ChunkExtras::default()));
    let source = Arc::new(source);
    let batch = vec![
        source.clone(),
        Arc::new(Chunk::empty(1, 1)),
        Arc::new(Chunk::empty(-2, 0)),
        source.clone(), // Preserve input order and repeated coordinates.
        Arc::new(Chunk::empty(i32::MIN >> 4, -2)),
        Arc::new(Chunk::empty(i32::MAX >> 4, 1)),
        Arc::new(Chunk::empty(100, 100)),
    ];
    let encode = |entries: &[((i32, i32, i32), BlockEntity)]| {
        entries
            .iter()
            .map(|(p, e)| block_entity_encode::encode(*p, e, "minecraft:chest"))
            .collect::<Vec<_>>()
    };
    for input in [&batch[..0], &batch[..1], &batch[..]] {
        let actual = chunks_with_block_entities(input, &entities, &names);
        assert_eq!(actual.len(), input.len());
        for (c, original) in actual.iter().zip(input) {
            let expected: Vec<_> = entities
                .iter()
                .filter(|(p, _)| (p.0 >> 4, p.2 >> 4) == (c.x, c.z))
                .map(|(p, e)| (*p, e.clone()))
                .collect();
            let expected_names: Vec<_> = names
                .iter()
                .filter(|(p, _)| (p.0 >> 4, p.2 >> 4) == (c.x, c.z))
                .map(|(p, n)| (*p, n.clone()))
                .collect();
            assert_eq!((c.x, c.z), (original.x, original.z));
            assert_eq!(encode(&c.block_entities), encode(&expected));
            assert_eq!(c.block_names, expected_names);
            assert!(Arc::ptr_eq(&c.sections[0], &original.sections[0]));
            if let Some(saved) = &original.saved {
                assert!(Arc::ptr_eq(c.saved.as_ref().unwrap(), saved));
            }
        }
    }
    let snapshot = chunks_with_block_entities(&batch, &entities, &names);
    entities.clear();
    names.clear();
    assert!(!snapshot[0].block_entities.is_empty());
    assert!(!snapshot[0].block_names.is_empty());
    assert_eq!(source.block_names[0].1, string("stale"));
    assert_eq!(source.block_entities[0].0, (99, 0, 99));
}

#[test]
fn work_shared_out_is_all_done_in_order_when_no_helper_can_start() {
    use super::share_out;
    let squares = |i: usize| i * i;
    let want: Vec<usize> = (0..40).map(squares).collect();
    // Every helper refused (a container at its thread limit): this thread does it all.
    assert_eq!(share_out(40, 4, squares, || false), want);
    // Some refused, some started.
    let mut asked = 0;
    let some = || {
        asked += 1;
        asked % 2 == 0
    };
    assert_eq!(share_out(40, 4, squares, some), want);
    assert_eq!(share_out(40, 4, squares, || true), want);
    assert_eq!(share_out(0, 4, squares, || true), Vec::<usize>::new());
}

/// `RegionFile.getVersion` writes a chunk with the version
/// `region-file-compression` selected: `compress_records` asks
/// `Compression::selected()` for every record it encodes, so a server told
/// to write lz4, gzip or uncompressed regions does
/// (`RegionFileVersion.configure`).
#[test]
fn a_chunk_is_written_with_the_selected_region_version() {
    use super::{Record, compress_records};
    let tag = Arc::new(NamedTag {
        name: "".into(),
        tag: Tag::compound([("xPos", Tag::Int(3))]),
    });
    let records = [((3, 4), Record::Tag(Arc::clone(&tag)))];
    let refs: Vec<_> = records.iter().map(|(k, r)| (*k, r)).collect();
    // Every other reader of the setting waits until the default is back.
    let _codec = super::compression_pool::SELECTED_CODEC
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for name in ["none", "lz4", "gzip", "deflate"] {
        assert!(Compression::configure(name), "{name}");
        let written = compress_records(&refs, 99)
            .pop()
            .expect("one record")
            .expect("an encoded record")
            .expect("a chunk, not a deletion");
        assert_eq!(
            written.compression,
            Compression::selected(),
            "written with {name}"
        );
        // The bytes are that codec's, and read back as the chunk.
        assert_eq!(written.nbt(Limits::default()).unwrap(), *tag);
    }
    // Leave the default behind for the rest of this process's tests.
    assert!(Compression::configure("deflate"));
}

#[test]
fn records_compressed_on_helpers_match_one_thread_in_order() {
    use super::{Record, compress_records};
    let records: Vec<((i32, i32), Record)> = (0..53i32)
        .map(|i| {
            let record = if i % 7 == 3 {
                Record::Delete
            } else {
                let payload: Vec<i64> = (0..i * 97 % 2000).map(|v| i64::from(v * i)).collect();
                Record::Tag(Arc::new(NamedTag {
                    name: "".into(),
                    tag: Tag::compound([("xPos", Tag::Int(i)), ("Data", Tag::LongArray(payload))]),
                }))
            };
            ((i, -i), record)
        })
        .collect();
    let refs: Vec<_> = records.iter().map(|(k, r)| (*k, r)).collect();
    let _codec = super::compression_pool::holding_selected_codec();
    let compressed = compress_records(&refs, 1234);
    assert_eq!(compressed.len(), records.len());
    for ((_, record), got) in records.iter().zip(compressed) {
        let want = record
            .tag()
            .map(|t| ChunkRecord::from_nbt(&t, Compression::selected(), 1234, Limits::default()))
            .transpose()
            .unwrap();
        let got = got.unwrap();
        assert_eq!(
            got.as_ref().map(|r| (&r.compressed, r.timestamp)),
            want.as_ref().map(|r| (&r.compressed, r.timestamp))
        );
    }
}

#[test]
fn world_upgrade_skips_player_recovery_copies_and_damaged_json() {
    use super::*;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write_dat(
        &dir.join("level.dat"),
        Tag::compound([("Data", Tag::compound([("DataVersion", Tag::Int(5136))]))]),
    )
    .unwrap();
    let player = dir.join("players/data/a.dat");
    write_dat(&player, Tag::compound([("DataVersion", Tag::Int(5136))])).unwrap();
    let before = fs::read(&player).unwrap();
    let intact = player.with_file_name("a_corrupted_1.dat");
    let broken = player.with_file_name("a_corrupted_2.dat");
    fs::write(&intact, &before).unwrap();
    fs::write(&broken, &before[..5]).unwrap();
    let json =
        ["stats", "advancements"].map(|folder| dir.join("players").join(folder).join("a.json"));
    for path in &json {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, br#"{"DataVersion":"#).unwrap();
    }

    upgrade_older_world(dir).unwrap();
    assert_eq!(fs::read(intact).unwrap(), before);
    assert_eq!(fs::read(broken).unwrap(), before[..5]);
    for path in json {
        assert_eq!(fs::read(path).unwrap(), br#"{"DataVersion":"#);
    }
    assert_eq!(
        read_dat(&player).unwrap().get("DataVersion"),
        Some(&Tag::Int(WORLD_DATA_VERSION))
    );
    assert!(!needs_world_upgrade(dir));
}

#[test]
fn world_upgrade_refuses_a_truncated_level_before_touching_player_data() {
    use super::*;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let level = dir.join("level.dat");
    let player = dir.join("players/data/a.dat");
    write_dat(&player, Tag::compound([("DataVersion", Tag::Int(5136))])).unwrap();
    let before = fs::read(&player).unwrap();
    fs::write(&level, &before[..5]).unwrap();
    let error = upgrade_older_world(dir).unwrap_err();
    assert!(error.to_string().contains("level.dat"), "{error}");
    assert_eq!(fs::read(level).unwrap(), before[..5]);
    assert_eq!(fs::read(player).unwrap(), before);
}

#[test]
fn older_worlds_are_upgraded_on_opening() {
    let dir = std::env::temp_dir().join(format!("horizon-dv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let level = |v: i32| Tag::compound([("Data", Tag::compound([("DataVersion", Tag::Int(v))]))]);
    let version = |dir: &std::path::Path| {
        super::read_dat(&dir.join("level.dat"))
            .and_then(|r| super::number(r.get("Data")?.get("DataVersion")))
    };
    // 1.12.2 and 1.16.5: upgraded too, every server fix is ported. Data from before 1.13
    // needs the data fixers' tables of the prepared resources: without them (a checkout
    // nothing was prepared in, CI's verify) only 1.16.5 is upgraded here.
    let olds: &[i32] = if horizon_world::datafix::tables_available() {
        &[1343, 2586]
    } else {
        &[2586]
    };
    for &old in olds {
        super::write_dat(&dir.join("level.dat"), level(old)).unwrap();
        assert!(super::needs_world_upgrade(&dir));
        super::upgrade_older_world(&dir).unwrap();
        assert_eq!(version(&dir), Some(i64::from(super::WORLD_DATA_VERSION)));
        assert!(!super::needs_world_upgrade(&dir));
    }
    // 1.21.1: upgraded to the current version.
    super::write_dat(&dir.join("level.dat"), level(3955)).unwrap();
    assert!(super::needs_world_upgrade(&dir));
    super::upgrade_older_world(&dir).unwrap();
    assert_eq!(version(&dir), Some(i64::from(super::WORLD_DATA_VERSION)));
    assert!(!super::needs_world_upgrade(&dir));
    super::upgrade_older_world(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A world stamped at the current version when an optimize run opened (and
/// was cancelled before it converted anything) still has its player file at
/// the old version: opening it runs the upgrade the stamp skipped, as
/// vanilla fixes the player file as it reads it.
#[test]
fn a_stamped_world_with_an_unconverted_player_file_is_upgraded_on_opening() {
    use super::*;
    let dir = std::env::temp_dir().join(format!("horizon-stamped-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let current = horizon_world::DATA_VERSION;
    let old = current - 1;
    write_dat(
        &dir.join("level.dat"),
        Tag::compound([("Data", Tag::compound([("DataVersion", Tag::Int(current))]))]),
    )
    .unwrap();
    let player = dir.join("players/data/a.dat");
    write_dat(&player, Tag::compound([("DataVersion", Tag::Int(old))])).unwrap();
    assert!(needs_world_upgrade(&dir));
    upgrade_older_world(&dir).unwrap();
    let upgraded = read_dat(&player).unwrap();
    assert_eq!(
        number(upgraded.get("DataVersion")),
        Some(i64::from(current))
    );
    assert!(!needs_world_upgrade(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same pending-conversion probe finds a statistics file (the JSON branch,
/// read at the version a missing `DataVersion` counts as 1343) still below the
/// current DataVersion under a current level.dat.
#[test]
fn a_stamped_world_with_an_old_statistics_file_needs_the_upgrade() {
    use super::*;
    let dir = std::env::temp_dir().join(format!("horizon-stamped-stats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let current = horizon_world::DATA_VERSION;
    write_dat(
        &dir.join("level.dat"),
        Tag::compound([("Data", Tag::compound([("DataVersion", Tag::Int(current))]))]),
    )
    .unwrap();
    assert!(!needs_world_upgrade(&dir));
    let stats = dir.join("players/stats/a.json");
    std::fs::create_dir_all(stats.parent().unwrap()).unwrap();
    std::fs::write(&stats, format!(r#"{{"DataVersion":{}}}"#, current - 1)).unwrap();
    assert!(needs_world_upgrade(&dir));
    std::fs::write(&stats, format!(r#"{{"DataVersion":{current}}}"#)).unwrap();
    assert!(!needs_world_upgrade(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn a_5023_world_is_upgraded_to_26_4_1_on_opening() {
    assert_eq!(super::WORLD_DATA_VERSION, 5141);
    assert_upgraded_on_opening(5023);
}
/// A 26.4 world (5136) is one data version step behind 26.4.1 and is converted on opening too.
#[test]
fn a_5136_world_is_upgraded_to_26_4_1_on_opening() {
    assert_upgraded_on_opening(5136);
}
fn assert_upgraded_on_opening(from: i32) {
    let dir = tempfile::tempdir().unwrap();
    let level = |v: i32| {
        Tag::compound([(
            "Data",
            Tag::compound([
                ("DataVersion", Tag::Int(v)),
                ("Version", Tag::compound([("Id", Tag::Int(v))])),
            ]),
        )])
    };
    super::write_dat(&dir.path().join("level.dat"), level(from)).unwrap();
    assert!(super::needs_world_upgrade(dir.path()));
    super::upgrade_older_world(dir.path()).unwrap();
    let after = super::read_dat(&dir.path().join("level.dat"))
        .and_then(|r| super::number(r.get("Data")?.get("DataVersion")));
    assert_eq!(after, Some(i64::from(super::WORLD_DATA_VERSION)));
    assert!(!super::needs_world_upgrade(dir.path()));
}
#[test]
fn region_files_kept_open_stay_under_vanillas_cache_size() {
    let open_fds = || std::fs::read_dir("/dev/fd").map_or(0, |d| d.count());
    let dir = std::env::temp_dir().join(format!("horizon-save-fds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let save = super::SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let before = open_fds();
    let held = super::cached_region(
        &save.regions,
        (0, 0),
        &save.region_path("region", 0, 0),
        true,
    )
    .unwrap()
    .unwrap();
    // A region whose write a failed sync left staged, held by no one, is
    // not closed for room either: the next write finishes that commit.
    let staged = super::cached_region(
        &save.regions,
        (-1, 0),
        &save.region_path("region", -1, 0),
        true,
    )
    .unwrap()
    .unwrap();
    staged
        .lock()
        .unwrap()
        .write(
            ChunkPos::new(-32, 0),
            &horizon_world::region::ChunkRecord {
                compression: horizon_world::compression::Compression::None,
                compressed: vec![1; 10],
                timestamp: 1,
            },
        )
        .unwrap();
    let staged = {
        let weak = Arc::downgrade(&staged);
        drop(staged);
        weak
    };
    for x in 1..=600 {
        super::cached_region(
            &save.regions,
            (x, 0),
            &save.region_path("region", x, 0),
            true,
        )
        .unwrap()
        .unwrap();
    }
    // Other tests open files at the same time: a margin, far below 600.
    let grown = open_fds().saturating_sub(before);
    assert!(
        grown <= super::MAX_OPEN_REGIONS + 32,
        "{grown} descriptors more"
    );
    let cache = save.regions.lock().unwrap();
    assert!(
        cache.open() <= super::MAX_OPEN_REGIONS,
        "{} open",
        cache.open()
    );
    // The one still held is never closed under its holder.
    assert!(Arc::ptr_eq(
        &cache.regions[&(0, 0)].0.clone().unwrap(),
        &held
    ));
    let kept = cache.regions[&(-1, 0)].0.clone().unwrap();
    assert!(std::ptr::eq(Arc::as_ptr(&kept), staged.as_ptr()));
    assert!(kept.lock().unwrap().has_staged_changes());
    drop(kept);
    drop(cache);
    // What was written to regions since closed reads back from the disk.
    let entity = |x: i32| Tag::compound([("x", Tag::Int(x))]);
    save.save_entities_later((0..300).map(|i| ((i * 32, 0), vec![entity(i)])).collect())
        .unwrap();
    save.flush().unwrap();
    assert!(save.entity_regions.lock().unwrap().open() <= super::MAX_OPEN_REGIONS);
    for i in [0, 1, 150, 299] {
        assert_eq!(save.load_entities(i * 32, 0), vec![entity(i)]);
    }
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pregen_closes_the_region_files_it_is_past() {
    let dir = tempfile::tempdir().unwrap();
    let save = super::SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let entity = |z: i32| Tag::compound([("z", Tag::Int(z))]);
    save.save_entities_later((0..4).map(|r| ((0, r * 32), vec![entity(r)])).collect())
        .unwrap();
    save.flush().unwrap();
    let open = || {
        let cache = save.entity_regions.lock().unwrap();
        let mut open: Vec<_> = (0..4)
            .filter(|&z| cache.regions.contains_key(&(0, z)))
            .collect();
        open.sort_unstable();
        open
    };
    // The sweep is past the first three regions, in a strip that ends inside them.
    let past = |x: i32, z: i32| z < 96 && x < 5;
    let held = save.entity_regions.lock().unwrap().regions[&(0, 1)]
        .0
        .clone();
    save.close_unused_regions(&past);
    assert_eq!(open(), [0, 1, 2, 3], "all were used since the level opened");
    assert_eq!(save.load_entities(0, 64), vec![entity(2)]);
    save.close_unused_regions(&past);
    assert_eq!(open(), [1, 2, 3], "one is held and one was just read");
    drop(held);
    save.close_unused_regions(&past);
    assert_eq!(open(), [3], "the sweep is not past the last");
    for r in 0..4 {
        assert_eq!(save.load_entities(0, r * 32), vec![entity(r)]);
    }
}

#[test]
fn the_last_idle_pass_closes_a_region_written_during_unload() {
    let dir = tempfile::tempdir().unwrap();
    let save = super::SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let entity = Tag::compound([("x", Tag::Int(7))]);
    save.save_entities_later(vec![((0, 0), vec![entity.clone()])])
        .unwrap();
    save.flush().unwrap();
    assert_eq!(save.entity_regions.lock().unwrap().open(), 1);
    save.close_idle_regions();
    assert_eq!(save.entity_regions.lock().unwrap().open(), 0);
    assert_eq!(save.load_entities(0, 0), vec![entity]);
}

/// A region with an old `.mcc` it could not remove stays open: only its handle knows to try again.
#[test]
fn a_region_with_an_mcc_left_to_remove_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let save = super::SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let path = save.region_path("region", 0, 0);
    let region = super::cached_region(&save.regions, (0, 0), &path, true)
        .unwrap()
        .unwrap();
    let write = |length: usize| {
        let mut region = region.lock().unwrap();
        let record = horizon_world::region::ChunkRecord {
            compression: horizon_world::compression::Compression::None,
            compressed: vec![1; length],
            timestamp: 1,
        };
        region.write(ChunkPos::new(0, 0), &record).unwrap();
        region.sync()
    };
    write(2 << 20).unwrap();
    // A folder with a file in it where the `.mcc` was: removing it fails.
    let mcc = path.with_file_name("c.0.0.mcc");
    std::fs::remove_file(&mcc).unwrap();
    std::fs::create_dir_all(mcc.join("x")).unwrap();
    let _ = write(10);
    assert!(region.lock().unwrap().needs_sync());
    std::fs::remove_dir_all(&mcc).unwrap();
    std::fs::write(&mcc, [1]).unwrap();
    drop(region);
    let is_open = || save.regions.lock().unwrap().open() == 1;
    for _ in 0..2 {
        save.close_unused_regions(&|_, _| true);
        assert!(is_open());
    }
    save.close_idle_regions();
    assert!(is_open());
    let region = save.regions.lock().unwrap().regions[&(0, 0)].0.clone();
    region.unwrap().lock().unwrap().sync().unwrap();
    assert!(!mcc.exists());
    save.close_unused_regions(&|_, _| true);
    assert!(!is_open());
}

#[test]
fn a_late_border_proto_cannot_replace_a_finished_chunk_until_deleted() {
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from) else {
        return;
    };
    let assets = crate::assets::Assets::load(&root).unwrap();
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root,
        ))
        .unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let save = open();
    let proto = |x| SavedProto {
        column: Chunk::empty(x, -33),
        decorated: true,
        block_entities: Vec::new(),
        entities: Vec::new(),
        noise_biomes: None,
        retrogen: None,
        terrain_pending: false,
        item_registry: None,
    };
    let full = Arc::new(Chunk::empty(-1, -33));
    save.save_later(&[full], &assets.registry, &biomes).unwrap();
    // An overlapping border arrives while the full write may still be pending.
    save.save_protos(vec![proto(-1)], &assets.registry, &biomes)
        .unwrap();
    save.flush().unwrap();
    // Another arrives after the writer has evicted its pending snapshot.
    // A different region with the same local column index is independent.
    save.save_protos(vec![proto(-1), proto(31)], &assets.registry, &biomes)
        .unwrap();
    save.flush().unwrap();
    assert!(save.saved_chunk_is_full(-1, -33));
    assert!(
        save.load_proto(31, -33, &assets.registry, &biomes)
            .is_some()
    );
    save.delete_chunks(&[(-1, -33)]).unwrap();
    save.save_protos(vec![proto(-1)], &assets.registry, &biomes)
        .unwrap();
    save.flush().unwrap();
    drop(save);
    assert!(
        open()
            .load_proto(-1, -33, &assets.registry, &biomes)
            .is_some()
    );
}

#[test]
fn write_completion_polls_without_waiting_and_keeps_latest_snapshot() {
    let dir = std::env::temp_dir().join(format!("horizon-save-poll-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let save = super::SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let lock = super::SessionLock::acquire(&dir).unwrap();
    let path = save.region_path("entities", 0, 0);
    let region = super::cached_region(&save.entity_regions, (0, 0), &path, true)
        .unwrap()
        .unwrap();
    // Hold the actual region lock, rather than relying on disk speed or sleeps.
    let blocked = region.lock().unwrap();
    let entity = |version| Tag::compound([("version", Tag::Int(version))]);
    save.save_entities_later(vec![((1, 2), vec![entity(1)])])
        .unwrap();
    save.save_entities_later(vec![((1, 2), vec![entity(2)])])
        .unwrap();
    assert!(!save.writes_finished().unwrap());
    assert_eq!(save.active_chunk_writes(), 0); // entity batches do not count
    save.write_records("region", vec![((0, 0), None), ((1, 0), None)], false)
        .unwrap();
    // The writer is blocked above: two chunk records in ONE queued batch.
    assert_eq!(save.active_chunk_writes(), 2);
    assert_eq!(save.load_entities(1, 2), vec![entity(2)]);
    assert!(super::SessionLock::acquire(&dir).is_err());
    drop(blocked);
    save.flush().unwrap();
    assert!(save.writes_finished().unwrap());
    assert_eq!(save.active_chunk_writes(), 0);
    let reopened = super::SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    assert_eq!(reopened.load_entities(1, 2), vec![entity(2)]);
    save.save_entities_later(vec![((1, 2), vec![])]).unwrap();
    save.flush().unwrap();
    assert!(
        super::SaveDir::new(dir.clone(), LevelShape::OVERWORLD)
            .load_entities(1, 2)
            .is_empty()
    );
    drop((reopened, save, lock));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_entity_read_preserves_the_stored_record_while_terrain_and_neighbours_save() {
    use super::section_nbt::tests::{test_biomes, test_registry};
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let registry = test_registry(&["minecraft:air", "minecraft:stone"], false);
    let biomes = test_biomes(&["plains"]);
    // Terrain for the chunk whose entities will fail to read, and its neighbour.
    let chunks: Vec<Arc<Chunk>> = [0, 1]
        .iter()
        .map(|&x| Arc::new(Chunk::empty(x, 0)))
        .collect();
    save.save(&chunks, &registry, &biomes).unwrap();
    let kept = Tag::compound([("id", string("minecraft:pig"))]);
    save.save_entities(vec![
        ((0, 0), vec![kept.clone()]),
        ((1, 0), vec![kept.clone()]),
    ])
    .unwrap();
    // Corrupt (0, 0)'s entity record in its region file: its bytes no longer decode.
    let path = save.region_path("entities", 0, 0);
    let region = super::cached_region(&save.entity_regions, (0, 0), &path, true)
        .unwrap()
        .unwrap();
    {
        let mut region = region.lock().unwrap();
        region
            .write(
                ChunkPos::new(0, 0),
                &horizon_world::region::ChunkRecord {
                    compression: Compression::Gzip,
                    compressed: vec![0xff; 16],
                    timestamp: 7,
                },
            )
            .unwrap();
        region.flush().unwrap();
    }
    let stored = |save: &SaveDir| {
        let region = super::cached_region(
            &save.entity_regions,
            (0, 0),
            &save.region_path("entities", 0, 0),
            true,
        )
        .unwrap()
        .unwrap();
        let record = region
            .lock()
            .unwrap()
            .read(ChunkPos::new(0, 0))
            .unwrap()
            .expect("the stored record stays");
        (record.compression, record.compressed)
    };
    let before = stored(&save);
    // The terrain still loads; the entity read fails and reads as no entities.
    assert!(save.load(0, 0, &registry, &biomes).is_some());
    assert!(save.load_entities(0, 0).is_empty());
    // A later entity save in one batch writes nothing for (0, 0) — the
    // empty-list delete that would erase the unread record — leaves its
    // stored bytes untouched, and still saves the healthy neighbour.
    let moved = Tag::compound([("id", string("minecraft:cow"))]);
    save.save_entities(vec![((0, 0), vec![]), ((1, 0), vec![moved.clone()])])
        .unwrap();
    save.flush().unwrap();
    assert_eq!(stored(&save), before);
    assert_eq!(save.load_entities(1, 0), vec![moved]);
    assert_eq!(stored(&save), before);
}

#[test]
fn a_column_barrier_waits_for_its_replacement_and_ignores_other_columns() {
    use super::*;
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let old = save
        .register(Folder::Entities, vec![((0, 0), Record::Delete)], Vec::new())
        .unwrap();
    let (entered, blocked) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let pause: PersistCallback = Box::new(move || {
        entered.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    save.queue_fenced_with_poi_and_callbacks(
        Folder::Entities,
        vec![((1, 0), Record::Delete, Some(pause))],
        Vec::new(),
        false,
        None,
    )
    .unwrap();
    blocked.recv_timeout(Duration::from_secs(5)).unwrap();
    let entity = Tag::compound([("version", Tag::Int(7))]);
    save.save_entities_later(vec![((0, 0), vec![entity.clone()])])
        .unwrap();
    save.submit(old).unwrap();
    std::thread::scope(|scope| {
        let (done, finished) = mpsc::channel();
        let writer = &save;
        scope.spawn(move || {
            writer
                .save_entities_for_census(Vec::new(), &HashSet::from([(2, 0)]), None)
                .unwrap();
            done.send(false).unwrap();
            writer.flush_columns(&[(2, 0), (0, 0)]).unwrap();
            done.send(true).unwrap();
        });
        assert!(!finished.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(finished.recv_timeout(Duration::from_millis(50)).is_err());
        let earlier = save
            .register(Folder::Entities, vec![((2, 0), Record::Delete)], Vec::new())
            .unwrap();
        release.send(()).unwrap();
        save.flush_columns(&[(0, 0)]).unwrap();
        assert!(finished.recv_timeout(Duration::from_millis(50)).is_err());
        save.submit(earlier).unwrap();
        assert!(finished.recv_timeout(Duration::from_secs(2)).unwrap());
    });
    let reopened = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    assert_eq!(reopened.load_entities(0, 0), vec![entity]);
}

#[test]
fn entity_census_reports_its_rejected_submission() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    let invalid = Tag::compound([("invalid", Tag::End)]);
    let error = save
        .save_entities_for_census(
            vec![((3, 4), vec![invalid])],
            &HashSet::from([(3, 4)]),
            None,
        )
        .unwrap_err();
    assert!(error.to_string().contains("entities record 3,4"), "{error}");
}

#[test]
fn failed_async_writes_are_readable_and_never_reported_durable() {
    let dir = std::env::temp_dir().join(format!("horizon-save-failure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A file where a directory is needed causes a real writer I/O error.
    std::fs::write(dir.join("entities"), b"blocked").unwrap();
    let save = super::SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let entity = Tag::compound([("version", Tag::Int(3))]);
    save.save_entities_later(vec![((0, 0), vec![entity.clone()])])
        .unwrap();
    assert!(save.flush_columns(&[(0, 0)]).is_err());
    assert!(save.flush().is_err());
    assert!(save.writes_finished().is_err());
    assert_eq!(save.load_entities(0, 0), vec![entity]);
    // The failure stays visible on subsequent barriers too.
    assert!(save.flush().is_err());
    drop(save);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn session_lock_is_exclusive() {
    let dir = std::env::temp_dir().join(format!("horizon-lock-{}", std::process::id()));
    let first = super::SessionLock::acquire(&dir).expect("first lock");
    assert!(super::SessionLock::acquire(&dir).is_err());
    drop(first);
    // Windows refuses a read through another handle while the file is
    // locked, so the bytes are read once the lock is released.
    assert_eq!(
        std::fs::read(dir.join("session.lock")).unwrap(),
        [0x26, 0x03]
    );
    assert!(super::SessionLock::acquire(&dir).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
/// Links a downloaded world planted at the names the game writes never take a write outside it:
/// a linked `session.lock` is refused, and a link at `level.dat_new` (the staged file) or at
/// `level.dat` itself is replaced by the saved file, as vanilla's `Util.safeReplaceFile` replaces
/// it.
#[cfg(unix)]
#[test]
fn planted_links_do_not_redirect_world_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (world, outside) = (dir.path().join("world"), dir.path().join("outside"));
    std::fs::create_dir_all(&world).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    for name in ["lock", "staged", "level", "durable"] {
        std::fs::write(outside.join(name), b"keep").unwrap();
    }
    let link = |target: &str, name: &str| {
        std::os::unix::fs::symlink(outside.join(target), world.join(name)).unwrap();
    };
    link("lock", "session.lock");
    assert!(!super::SessionLock::is_locked(&world));
    assert!(super::SessionLock::acquire(&world).is_err());

    link("staged", "level.dat_new");
    link("level", "level.dat");
    let tag = Tag::compound([("n", Tag::Int(1))]);
    super::write_dat(&world.join("level.dat"), tag.clone()).unwrap();
    assert!(
        std::fs::symlink_metadata(world.join("level.dat"))
            .unwrap()
            .is_file()
    );
    assert_eq!(
        std::fs::read_link(world.join("level.dat_old")).unwrap(),
        outside.join("level")
    );
    assert_eq!(super::read_dat(&world.join("level.dat")), Some(tag.clone()));

    link("durable", "player.dat_new");
    super::write_dat_durable(&world.join("player.dat"), tag.clone()).unwrap();
    assert_eq!(super::read_dat(&world.join("player.dat")), Some(tag));
    for name in ["lock", "staged", "level", "durable"] {
        assert_eq!(
            std::fs::read(outside.join(name)).unwrap(),
            b"keep",
            "{name}"
        );
    }
}

/// #749: a copy of the lock's descriptor (a child process spawned on
/// another thread holds one until it execs) must not keep a released
/// world locked.
#[test]
fn session_lock_releases_while_a_descriptor_copy_lives() {
    let dir = std::env::temp_dir().join(format!("horizon-lock-copy-{}", std::process::id()));
    let lock = super::SessionLock::acquire(&dir).expect("first lock");
    let copy = lock.file().try_clone().unwrap();
    drop(lock);
    assert!(super::SessionLock::acquire(&dir).is_ok());
    drop(copy);
    let _ = std::fs::remove_dir_all(&dir);
}
/// #20841: vanilla's `DirectoryLock` takes Java's `FileChannel.tryLock()`, a POSIX
/// record lock (`fcntl` `F_SETLK` over the whole file). A world it holds is locked
/// for Horizon, and a world Horizon holds is locked for it. A POSIX lock is the
/// process's, and closing any descriptor of the file in the process drops it, so
/// it is taken again after each of Horizon's probes; Java, another process, keeps it.
#[cfg(target_os = "linux")]
#[test]
fn session_lock_and_javas_file_lock_exclude_each_other() {
    use rustix::fs::{FlockOperation, fcntl_lock};
    let dir = std::env::temp_dir().join(format!("horizon-lock-java-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let java = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("session.lock"))
        .unwrap();
    let java_lock = || fcntl_lock(&java, FlockOperation::NonBlockingLockExclusive);
    java_lock().unwrap();
    assert!(super::SessionLock::acquire(&dir).is_err());
    java_lock().unwrap();
    assert!(super::SessionLock::is_locked(&dir));
    fcntl_lock(&java, FlockOperation::Unlock).unwrap();
    let horizon = super::SessionLock::acquire(&dir).expect("unlocked world");
    assert!(java_lock().is_err());
    drop(horizon);
    assert!(java_lock().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
/// A Horizon built before #20841 takes only `flock`, which Linux keeps apart from
/// the OFD lock: an older and a newer build still exclude each other, in either order.
#[cfg(target_os = "linux")]
#[test]
fn session_lock_and_an_older_horizons_flock_exclude_each_other() {
    let dir = std::env::temp_dir().join(format!("horizon-lock-flock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let older = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("session.lock"))
        .unwrap();
    older.try_lock().unwrap();
    assert!(super::SessionLock::acquire(&dir).is_err());
    assert!(super::SessionLock::is_locked(&dir));
    older.unlock().unwrap();
    let newer = super::SessionLock::acquire(&dir).expect("unlocked world");
    assert!(matches!(
        older.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(newer);
    assert!(older.try_lock().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn crafter_block_entity_round_trips() {
    let mut crafter = crate::containers::Crafter::default();
    crafter.items[2] = Some(crate::items::ItemStack::new("minecraft:stick", 5));
    crafter.disabled[4] = true;
    crafter.triggered = 1;
    crafter.crafting_ticks = 3;
    let tag = block_entity_encode::encode(
        (7, 8, 9),
        &BlockEntity::Crafter(crafter),
        "minecraft:crafter",
    );
    let (pos, back) = decode_block_entity(&tag).expect("crafter");
    assert_eq!(pos, (7, 8, 9));
    let BlockEntity::Crafter(back) = back else {
        panic!("not a crafter");
    };
    assert_eq!(back.items[2].as_ref().map(|s| s.count), Some(5));
    assert!(back.disabled[4] && !back.disabled[3]);
    assert!(back.is_triggered());
    assert_eq!(back.crafting_ticks, 3);
    assert_eq!(back.redstone_signal(), 2);
}
/// `triggered` is an int vanilla saves as it is and calls triggered only at 1, so other
/// values come back unchanged and untriggered.
#[test]
fn crafter_triggered_keeps_the_whole_int() {
    for value in [0, 1, 5, -1, 65537] {
        let crafter = crate::containers::Crafter {
            triggered: value,
            ..Default::default()
        };
        let tag = block_entity_encode::encode(
            (0, 0, 0),
            &BlockEntity::Crafter(crafter),
            "minecraft:crafter",
        );
        let (_, back) = decode_block_entity(&tag).expect("crafter");
        let BlockEntity::Crafter(back) = back else {
            panic!("not a crafter");
        };
        assert_eq!(back.triggered, value);
        assert_eq!(back.is_triggered(), value == 1, "triggered {value}");
    }
}
#[test]
fn crafter_triggered_double_load_floors_and_saturates() {
    for (value, expected) in [(-0.5_f64, -1), (1.5, 1), (4294967297.0, i32::MAX)] {
        let tag = Tag::compound([
            ("id", string("minecraft:crafter")),
            ("x", Tag::Int(0)),
            ("y", Tag::Int(0)),
            ("z", Tag::Int(0)),
            ("triggered", Tag::Double(value.to_bits())),
        ]);
        let (_, back) = decode_block_entity(&tag).expect("crafter");
        let BlockEntity::Crafter(back) = back else {
            panic!("not a crafter");
        };
        assert_eq!(back.triggered, expected, "triggered {value}d");
        assert_eq!(back.is_triggered(), expected == 1, "triggered {value}d");
    }
}
#[test]
fn campfire_block_entity_round_trips() {
    let mut c = crate::containers::Campfire::default();
    c.items[1] = Some(crate::items::ItemStack::new("minecraft:beef", 1));
    c.progress[1] = 120;
    c.total[1] = 600;
    let tag = block_entity_encode::encode(
        (3, 64, -2),
        &BlockEntity::Campfire(Box::new(c.clone())),
        "minecraft:soul_campfire",
    );
    // One block entity type for both campfires.
    assert_eq!(text(tag.get("id")).as_deref(), Some("minecraft:campfire"));
    let (pos, back) = decode_block_entity(&tag).expect("campfire");
    assert_eq!(pos, (3, 64, -2));
    let BlockEntity::Campfire(back) = back else {
        panic!("not a campfire");
    };
    assert_eq!(*back, c);
    // The update tag a server's clients get: the items alone.
    let campfire = BlockEntity::Campfire(Box::new(c));
    let update = crate::lan::chunks::entity_tag(&campfire, false).expect("update tag");
    assert!(update.get("Items").is_some() && update.get("CookingTimes").is_none());
}
/// `LecternBlockEntity.loadAdditional`: `Page` goes through
/// `getPageInRange` (`Math.clamp(Page, 0, Math.max(pageCount - 1, 0))`), so
/// a stored page outside the book loads as the first or last page the block
/// holds. A bookless lectern counts no pages and loads page 0.
#[test]
fn a_lecterns_page_loads_within_its_book() {
    let page_of = |tag: &str| {
        let tag = horizon_core::nbt::parse_snbt(tag).unwrap().0;
        let (_, entity) = decode_block_entity(&tag).expect("lectern");
        let BlockEntity::Lectern(l) = entity else {
            panic!("not a lectern");
        };
        l.page
    };
    let book = |pages: &str| {
        format!(
            r#"id:"minecraft:written_book",count:1,components:{{
                    "minecraft:written_book_content":{{title:"t",author:"a",pages:[{pages}]}}
                }}"#
        )
    };
    // Two pages: a stored 7 is the last page, a stored -3 the first.
    assert_eq!(
        page_of(&format!(
            r#"{{id:"minecraft:lectern",x:1,y:64,z:2,Page:7,Book:{{{}}}}}"#,
            book(r#""one","two""#)
        )),
        1
    );
    assert_eq!(
        page_of(&format!(
            r#"{{id:"minecraft:lectern",x:1,y:64,z:2,Page:-3,Book:{{{}}}}}"#,
            book(r#""one","two""#)
        )),
        0
    );
    // No book counts no pages, so any page loads as 0, as vanilla's.
    assert_eq!(
        page_of(r#"{id:"minecraft:lectern",x:1,y:64,z:2,Page:4}"#),
        0
    );
    // A page already inside the book is kept, and saved back as it is.
    let tag = format!(
        r#"{{id:"minecraft:lectern",x:1,y:64,z:2,Page:1,Book:{{{}}}}}"#,
        book(r#""one","two","three""#)
    );
    let tag = horizon_core::nbt::parse_snbt(&tag).unwrap().0;
    let (pos, entity) = decode_block_entity(&tag).expect("lectern");
    let BlockEntity::Lectern(l) = entity else {
        panic!("not a lectern");
    };
    assert_eq!(l.page, 1);
    let saved = block_entity_encode::encode(pos, &BlockEntity::Lectern(l), "minecraft:lectern");
    assert_eq!(number(saved.get("Page")), Some(1));
}
/// `LecternBlockEntity.saveAdditional` after `loadAdditional`: the load-faithful
/// save (a chunk save, and `data get block` through `full_block_entity_data`)
/// writes the page the load clamped to, not the raw stored one, and no `Page`
/// at all without a book. A page turned since loading saves as turned.
#[test]
fn a_loaded_lecterns_page_saves_clamped() {
    let book = |pages: &str| {
        format!(
            r#"id:"minecraft:written_book",count:1,components:{{
                    "minecraft:written_book_content":{{title:"t",author:"a",pages:[{pages}]}}
                }}"#
        )
    };
    let saved_page = |snbt: &str, flip: Option<i32>| {
        let source = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        let (pos, mut entity) = decode_block_entity(&source).expect("lectern");
        if let Some(page) = flip {
            let BlockEntity::Lectern(l) = &mut entity else {
                panic!("not a lectern");
            };
            l.page = page;
        }
        let saved = saved_block_entity(pos, &entity, "minecraft:lectern", None, Some(&source));
        number(saved.get("Page"))
    };
    let stored = |page: i32, pages: &str| {
        format!(
            r#"{{id:"minecraft:lectern",x:1,y:64,z:2,Page:{page},Book:{{{}}}}}"#,
            book(pages)
        )
    };
    // Past the last page and before the first: the clamped page saves.
    assert_eq!(saved_page(&stored(7, r#""one","two""#), None), Some(1));
    assert_eq!(saved_page(&stored(-3, r#""one","two""#), None), Some(0));
    // An in-range page saves as it was loaded.
    assert_eq!(
        saved_page(&stored(1, r#""one","two","three""#), None),
        Some(1)
    );
    // Turned back since loading (the load clamped 7 to 1): saves the turned
    // page, not the raw stored one.
    assert_eq!(saved_page(&stored(7, r#""one","two""#), Some(0)), Some(0));
    // No book: `saveAdditional` writes neither `Book` nor `Page`.
    assert_eq!(
        saved_page(r#"{id:"minecraft:lectern",x:1,y:64,z:2,Page:4}"#, None),
        None
    );
    // `data get block` shares the merge: it shows the clamped page too.
    let source = horizon_core::nbt::parse_snbt(&stored(7, r#""one","two""#))
        .unwrap()
        .0;
    let (pos, entity) = decode_block_entity(&source).expect("lectern");
    let full = full_block_entity_data(pos, &entity, "minecraft:lectern", Some(&source), None, None);
    assert_eq!(number(full.get("Page")), Some(1));
    // A loaded pageless book counts 0 pages, so `loadAdditional`'s clamp loads
    // page 0 and the save writes 0, like a freshly placed pageless book
    // (`setBook` starts at page 0). The encode writes the field as it stands.
    let pageless = r#"{id:"minecraft:lectern",x:1,y:64,z:2,Page:3,Book:{id:"minecraft:writable_book",count:1}}"#;
    assert_eq!(saved_page(pageless, None), Some(0));
    let source = horizon_core::nbt::parse_snbt(pageless).unwrap().0;
    let (pos, entity) = decode_block_entity(&source).expect("lectern");
    let encoded = block_entity_encode::encode(pos, &entity, "minecraft:lectern");
    assert_eq!(number(encoded.get("Page")), Some(0));
    let BlockEntity::Lectern(mut l) = entity else {
        panic!("not a lectern");
    };
    l.page = 0;
    let encoded = block_entity_encode::encode(pos, &BlockEntity::Lectern(l), "minecraft:lectern");
    assert_eq!(number(encoded.get("Page")), Some(0));
}
/// `BeaconBlockEntity.loadAdditional` never reads `Levels`: a load-faithful
/// save before the first tick writes 0, not the stored levels, and once the
/// tick recomputes the pyramid the live levels save.
#[test]
fn a_loaded_beacon_saves_zero_levels_until_ticked() {
    let source = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:beacon",x:1,y:64,z:2,Levels:4,primary_effect:"minecraft:speed"}"#,
    )
    .unwrap()
    .0;
    let (pos, mut entity) = decode_block_entity(&source).expect("beacon");
    // Saved before any tick: `Levels: 0`, in a chunk save and in `data get block`.
    let saved = saved_block_entity(pos, &entity, "minecraft:beacon", None, Some(&source));
    assert_eq!(number(saved.get("Levels")), Some(0));
    let full = full_block_entity_data(pos, &entity, "minecraft:beacon", Some(&source), None, None);
    assert_eq!(number(full.get("Levels")), Some(0));
    // The tick recomputed the pyramid to two levels: those save now.
    let BlockEntity::Beacon(b) = &mut entity else {
        panic!("not a beacon");
    };
    b.levels = 2;
    let saved = saved_block_entity(pos, &entity, "minecraft:beacon", None, Some(&source));
    assert_eq!(number(saved.get("Levels")), Some(2));
}
#[test]
fn a_chest_loot_table_takes_precedence_over_saved_items() {
    let mut saved = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:chest",x:1,y:2,z:3,Items:[{Slot:3b,id:"minecraft:diamond",count:7}],LootTable:"minecraft:chests/simple_dungeon",LootTableSeed:42L}"#,
        )
        .unwrap()
        .0;
    let (_, chest) = decode_block_entity(&saved).expect("chest");
    assert!(
        chest.slots().iter().all(Option::is_none),
        "ChestBlockEntity.loadAdditional ignores Items when a loot table loads"
    );
    // The command path keeps an empty inventory and the pending table/seed
    // for data get and saving. No loot resources are needed to keep that state.
    let pending = PendingContainerLoot::from_tag(&saved).unwrap();
    let mut stored = block_entity_data((1, 2, 3), &chest, "minecraft:chest", None);
    let Tag::Compound(fields) = &mut stored else {
        panic!("compound");
    };
    pending.write_tags(fields);
    assert_eq!(stored.get("LootTable"), saved.get("LootTable"));
    assert_eq!(stored.get("LootTableSeed"), saved.get("LootTableSeed"));
    assert!(stored.get("Items").is_none());
    let Tag::Compound(fields) = &mut saved else {
        panic!("compound");
    };
    fields.remove(&"LootTable".into());
    let (_, chest) = decode_block_entity(&saved).expect("chest without table");
    let item = chest.slots()[3].as_ref().expect("saved item");
    assert_eq!(item.item.as_ref(), "minecraft:diamond");
    assert_eq!(item.count, 7);
}

/// `tryLoadLootTable` in every `RandomizableContainer`'s `loadAdditional`
/// (barrel, shulker boxes, hopper, dispenser, dropper):
/// a valid table leaves the saved `Items` unread, as for the chest.
#[test]
fn every_randomizable_container_lets_its_loot_table_win_over_saved_items() {
    for (id, size) in [
        ("minecraft:barrel", 27),
        ("minecraft:shulker_box", 27),
        ("minecraft:white_shulker_box", 27),
        ("minecraft:hopper", crate::containers::HOPPER_SLOTS),
        ("minecraft:dispenser", 9),
        ("minecraft:dropper", 9),
    ] {
        let mut saved = horizon_core::nbt::parse_snbt(&format!(
                r#"{{id:"{id}",x:1,y:2,z:3,Items:[{{Slot:3b,id:"minecraft:diamond",count:7}}],LootTable:"minecraft:chests/simple_dungeon",LootTableSeed:42L}}"#
            ))
            .unwrap()
            .0;
        let (_, container) = decode_block_entity(&saved).expect(id);
        assert_eq!(container.slots().len(), size, "{id}");
        assert!(
            container.slots().iter().all(Option::is_none),
            "{id}: loadAdditional ignores Items when a loot table loads"
        );
        let pending = PendingContainerLoot::from_tag(&saved).unwrap();
        let mut stored = block_entity_data((1, 2, 3), &container, id, None);
        let Tag::Compound(fields) = &mut stored else {
            panic!("compound");
        };
        pending.write_tags(fields);
        assert_eq!(stored.get("LootTable"), saved.get("LootTable"), "{id}");
        assert_eq!(
            stored.get("LootTableSeed"),
            saved.get("LootTableSeed"),
            "{id}"
        );
        assert!(stored.get("Items").is_none(), "{id}");
        let Tag::Compound(fields) = &mut saved else {
            panic!("compound");
        };
        fields.remove(&"LootTable".into());
        let (_, container) = decode_block_entity(&saved).expect(id);
        let item = container.slots()[3].as_ref().expect("saved item");
        assert_eq!(item.item.as_ref(), "minecraft:diamond", "{id}");
        assert_eq!(item.count, 7, "{id}");
    }
}

#[test]
fn invalid_container_loot_tables_leave_saved_items_intact() {
    for id in [
        "minecraft:chest",
        "minecraft:trapped_chest",
        "minecraft:barrel",
        "minecraft:shulker_box",
        "minecraft:hopper",
        "minecraft:dispenser",
        "minecraft:dropper",
    ] {
        for invalid in ["INVALID TABLE", "bad:table/with spaces", "bad@id"] {
            let saved = horizon_core::nbt::parse_snbt(&format!(
                    r#"{{id:"{id}",x:1,y:2,z:3,Items:[{{Slot:0b,id:"minecraft:diamond",count:3}}],LootTable:"{invalid}"}}"#
                ))
                .unwrap()
                .0;
            let (_, container) = decode_block_entity(&saved).expect(id);
            let item = container.slots()[0]
                .as_ref()
                .expect("saved item with invalid table");
            assert_eq!(item.item.as_ref(), "minecraft:diamond");
            assert_eq!(item.count, 3);
        }
    }
}

/// `LockCode`: a chest's `lock` is not in Horizon's model, so `data get`
/// takes it from the tag the block entity was loaded (or set) with.
#[test]
fn a_locked_chest_keeps_its_lock_through_decode_and_encode() {
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:chest",x:1,y:2,z:3,lock:{items:"minecraft:gold_ingot"}}"#,
    )
    .unwrap()
    .0;
    let (pos, chest) = decode_block_entity(&saved).expect("chest");
    assert_eq!(chest.slots().len(), 27);
    assert_eq!(pos, (1, 2, 3));
    // The encoded entity has no field to carry the lock...
    let plain = block_entity_encode::encode(pos, &chest, "minecraft:chest");
    assert!(plain.get("lock").is_none());
    // ...so `data get` puts back the one it was loaded with.
    let data = block_entity_data(pos, &chest, "minecraft:chest", saved.get("lock"));
    let lock = horizon_core::nbt::parse_snbt(r#"{items:"minecraft:gold_ingot"}"#)
        .unwrap()
        .0;
    assert_eq!(data.get("lock"), Some(&lock));
}
/// A loot roll's block entity keeps the `components` and `lock` a model
/// does not hold, merged the way a chunk save merges them.
#[test]
fn a_loot_chest_keeps_the_components_and_lock_it_was_loaded_with() {
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:chest",x:1,y:2,z:3,CustomName:"Loot",lock:{items:"minecraft:gold_ingot"},components:{"minecraft:custom_data":{k:1}}}"#,
    )
    .unwrap()
    .0;
    let (pos, chest) = decode_block_entity(&saved).expect("chest");
    let name = Tag::String("Loot".into());
    let full = full_block_entity_data(
        pos,
        &chest,
        "minecraft:chest",
        Some(&saved),
        Some(&name),
        saved.get("lock"),
    );
    assert_eq!(full.get("components"), saved.get("components"));
    assert_eq!(full.get("lock"), saved.get("lock"));
    assert_eq!(full.get("CustomName"), Some(&name));
    assert!(full.get("keepPacked").is_none());
}
/// `SerializableChunkData.postLoadChunk` keeps a `keepPacked` entity packed,
/// and `LevelChunk.getBlockEntityNbtForSaving` resaves its tag as saved
/// (with `keepPacked` true): load-only fields (`hit_direction`, which
/// `BrushableBlockEntity.saveAdditional` never writes) and fields no model
/// holds survive a load-save that never touched the entity. Once the game
/// changes it, the save is the decoded form, as an unpacked entity's is.
#[test]
fn a_packed_block_entity_resaves_the_tag_it_was_loaded_with() {
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:brushable_block",x:1,y:64,z:2,keepPacked:1b,hit_direction:3,held_field:{future:42}}"#,
    )
    .unwrap()
    .0;
    let (pos, mut entity) = decode_block_entity(&saved).expect("brushable");
    let packed = saved_block_entity(
        pos,
        &entity,
        "minecraft:suspicious_sand",
        None,
        Some(&saved),
    );
    assert_eq!(packed.get("keepPacked"), Some(&Tag::Byte(1)));
    assert_eq!(packed.get("hit_direction"), Some(&Tag::Int(3)));
    assert_eq!(packed.get("held_field"), saved.get("held_field"));
    // Brushing sets `hit_direction` on the model, a field the encode never
    // writes: the encoded tags still match, but the entity was unpacked by
    // the brush, so it saves decoded (vanilla's live branch), with no
    // `hit_direction` and `keepPacked` false.
    if let BlockEntity::Brushable(b) = &mut entity {
        b.hit_direction = Some(5);
    }
    let brushed = saved_block_entity(
        pos,
        &entity,
        "minecraft:suspicious_sand",
        None,
        Some(&saved),
    );
    assert_eq!(brushed.get("keepPacked"), Some(&Tag::Byte(0)));
    assert!(brushed.get("hit_direction").is_none());
    assert!(brushed.get("held_field").is_none());
    if let BlockEntity::Brushable(b) = &mut entity {
        b.item = Some(crate::items::ItemStack::new("minecraft:sand", 1));
    }
    let decoded = saved_block_entity(
        pos,
        &entity,
        "minecraft:suspicious_sand",
        None,
        Some(&saved),
    );
    assert_eq!(decoded.get("keepPacked"), Some(&Tag::Byte(0)));
    assert!(decoded.get("hit_direction").is_none());
    assert!(decoded.get("held_field").is_none());
    assert!(decoded.get("item").is_some());
}
#[test]
fn trial_spawner_save_overlay_uses_normalized_inline_configs() {
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,normal_config:{spawn_range:4,total_mobs:6.0f},ominous_config:{spawn_range:5,total_mobs:6.0f},components:{"minecraft:custom_data":{k:1}}}"#,
    )
    .unwrap()
    .0;
    let (pos, spawner) = decode_block_entity(&saved).expect("trial_spawner");
    let full = full_block_entity_data(
        pos,
        &spawner,
        "minecraft:trial_spawner",
        Some(&saved),
        None,
        None,
    );
    assert_eq!(full.get("normal_config"), None);
    assert_eq!(
        full.get("ominous_config"),
        Some(&horizon_core::nbt::parse_snbt("{spawn_range:5}").unwrap().0)
    );
    assert_eq!(full.get("components"), saved.get("components"));
}
#[test]
fn spawner_block_entity_round_trips() {
    // A dungeon spawner as vanilla saves it (`id` is mob_spawner, not the block).
    let saved = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:mob_spawner",x:67,y:-52,z:-64,Delay:20s,SpawnData:{entity:{id:"minecraft:zombie"}},SpawnPotentials:[]}"#,
        )
        .unwrap()
        .0;
    let (pos, back) = decode_block_entity(&saved).expect("spawner");
    assert_eq!(pos, (67, -52, -64));
    let BlockEntity::Spawner(spawner) = &back else {
        panic!("not a spawner");
    };
    let next = spawner.next_data().and_then(|d| d.id());
    assert_eq!(next.as_deref(), Some("minecraft:zombie"));
    let tag = block_entity_encode::encode(pos, &back, "minecraft:spawner");
    let (_, again) = decode_block_entity(&tag).expect("spawner again");
    let BlockEntity::Spawner(again) = again else {
        panic!("not a spawner");
    };
    assert_eq!(again.update_tag(), spawner.update_tag());
}
#[test]
#[ignore = "daily"]
fn native_saved_ids_must_match_the_declared_block_membership() {
    // The production registry is immutable. Exercise its real readers in a fresh process.
    const CHILD: &str = "HORIZON_TEST_NATIVE_SAVED_MEMBERSHIP";
    if std::env::var_os(CHILD).is_none() {
        for mode in ["accepted", "revoked"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "save::tests::native_saved_ids_must_match_the_declared_block_membership",
                    "--nocapture",
                ])
                .env(CHILD, mode)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "test=save::tests::native_saved_ids_must_match_the_declared_block_membership exit_code={:?} category=fixture-child-failed",
                output.status.code()
            );
        }
        return;
    }
    use crate::block_entity_types::{self, BlockEntityTypes};
    let mut types = BlockEntityTypes::new(
        [
            ("test:press".into(), "test:machine".into()),
            ("test:mill".into(), "test:machine".into()),
            ("test:board".into(), "test:other".into()),
        ]
        .into(),
        vec![
            "test:machine".into(),
            "test:other".into(),
            "minecraft:chest".into(),
        ],
    );
    // Seed the same canonical pairs as production when resources are available.
    // The explicit shared-representation cases below also run without resources.
    let mut vanilla_blocks: Vec<String> = [
        "chest",
        "trapped_chest",
        "barrel",
        "dropper",
        "dispenser",
        "hopper",
        "shulker_box",
    ]
    .into_iter()
    .map(|name| format!("minecraft:{name}"))
    .collect();
    for color in [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ] {
        vanilla_blocks.push(format!("minecraft:{color}_shulker_box"));
    }
    if let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") {
        let path = horizon_protocol::registry::Builtin::find(&PathBuf::from(root))
            .expect("registries.json");
        let builtin = horizon_protocol::registry::Builtin::load(&path).unwrap();
        vanilla_blocks.extend(
            builtin
                .get("minecraft:block")
                .unwrap()
                .names
                .iter()
                .cloned(),
        );
    }
    for block in vanilla_blocks {
        if let Some(kind) = crate::lan::chunks::block_entity_type(&block) {
            types.template(block.clone(), block, kind.into());
        }
    }
    types.template(
        "minecraft:trapped_chest".into(),
        "minecraft:trapped_chest".into(),
        "minecraft:trapped_chest".into(),
    );
    let accepted = std::env::var(CHILD).unwrap() == "accepted";
    if accepted {
        types
            .add_valid("minecraft:trapped_chest", "minecraft:chest")
            .unwrap();
    }
    block_entity_types::install(types).unwrap();
    let tag = |id: &str| {
        horizon_core::nbt::parse_snbt(&format!(r#"{{id:"{id}",x:1,y:64,z:2,energy:900L}}"#,))
            .unwrap()
            .0
    };
    for (block, kind) in block_entity_types::current().unwrap().memberships() {
        if block.starts_with("minecraft:") {
            let saved = tag(kind);
            // Some vanilla types have no client representation yet. Membership
            // must not discard any entity that the decoder can represent.
            assert_eq!(
                decode_block_entity_for_block(&saved, block).is_some(),
                decode_block_entity(&saved).is_some(),
                "{kind} on {block}"
            );
        }
    }
    assert_eq!(
        decode_block_entity_for_block(&tag("minecraft:chest"), "minecraft:trapped_chest").is_some(),
        accepted
    );
    assert!(decode_block_entity_for_block(&tag("minecraft:banner"), "minecraft:stone").is_none());
    assert!(
        decode_block_entity_for_block(&tag("minecraft:banner"), "minecraft:trapped_chest")
            .is_none()
    );
    for block in [
        "trapped_chest",
        "barrel",
        "dropper",
        "dispenser",
        "hopper",
        "shulker_box",
        "red_shulker_box",
    ] {
        let block = format!("minecraft:{block}");
        let kind = crate::lan::chunks::block_entity_type(&block).unwrap();
        assert!(
            decode_block_entity_for_block(&tag(kind), &block).is_some(),
            "{kind} on {block}"
        );
    }
    for block in ["test:press", "test:mill"] {
        let (_, entity) = decode_block_entity_for_block(&tag("test:machine"), block).unwrap();
        assert!(entity.fits(block));
        assert_eq!(entity.id(), "test:machine");
        let BlockEntity::Mod(m) = entity else {
            panic!("not native");
        };
        assert_eq!(m.nbt.get(&"energy".into()), Some(&Tag::Long(900)));
        for id in [
            "test:press",
            "test:other",
            "test:unknown",
            "minecraft:banner",
        ] {
            assert!(
                decode_block_entity_for_block(&tag(id), block).is_none(),
                "{id}"
            );
        }
    }
    for block in [
        "test:casing",
        "test:board",
        "other:press",
        "minecraft:stone",
    ] {
        assert!(decode_block_entity_for_block(&tag("test:machine"), block).is_none());
    }
    assert!(
        decode_block_entity_for_block(&tag("minecraft:banner"), "minecraft:white_banner").is_some()
    );
}

/// A shelf's saved tag (the chunk and `/setblock` shape: the shared type id
/// `minecraft:shelf`, its `Items` and `align_items_to_bottom`) decodes under
/// any wood shelf block, as vanilla's chunk load and `loadWithComponents`
/// read it.
#[test]
fn a_saved_shelf_tag_decodes_its_items_and_alignment() {
    use super::*;
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:shelf",x:1,y:64,z:2,Items:[{Slot:0b,id:"minecraft:stone",count:3}],align_items_to_bottom:1b,components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}}"#,
    )
    .unwrap()
    .0;
    let (_, entity) =
        decode_block_entity_for_block(&saved, "minecraft:oak_shelf").expect("a saved shelf");
    let BlockEntity::Shelf(shelf) = &entity else {
        panic!("not a shelf: {entity:?}");
    };
    let held = shelf.items[0].as_ref().expect("slot 0 held");
    assert_eq!(&*held.item, "minecraft:stone");
    assert_eq!(held.count, 3);
    assert!(shelf.align_to_bottom);
    // Reloading what a shelf encodes keeps the same stack and flag.
    let encoded =
        crate::save::block_entity_encode::encode((1, 64, 2), &entity, "minecraft:oak_shelf");
    let (_, back) =
        decode_block_entity_for_block(&encoded, "minecraft:oak_shelf").expect("encoded shelf");
    let BlockEntity::Shelf(back) = &back else {
        panic!("not a shelf: {back:?}");
    };
    let held = back.items[0].as_ref().expect("slot 0 still held");
    assert_eq!(&*held.item, "minecraft:stone");
    assert_eq!(held.count, 3);
    assert!(back.align_to_bottom);
    assert!(decode_block_entity_for_block(&saved, "minecraft:stone").is_none());
}

/// A chest's and a barrel's saved `Items` decode into their slots (a barrel
/// saves under the chest type's representation but its own type id).
#[test]
fn chest_and_barrel_saved_tags_keep_their_items() {
    use super::*;
    for id in ["minecraft:chest", "minecraft:barrel"] {
        let saved = horizon_core::nbt::parse_snbt(&format!(
            r#"{{id:"{id}",x:1,y:64,z:2,Items:[{{Slot:9b,id:"minecraft:apple",count:1}}]}}"#
        ))
        .unwrap()
        .0;
        let (_, entity) = decode_block_entity_for_block(&saved, id).expect("saved container");
        let held = entity.slots()[9].as_ref().expect("slot 9 held");
        assert_eq!(&*held.item, "minecraft:apple", "{id}");
        assert_eq!(held.count, 1, "{id}");
    }
}

#[test]
fn queued_client_update_fields_are_not_saved_or_taken_by_a_save() {
    let saved = horizon_core::nbt::parse_snbt(r#"{id:"test:machine",x:5,y:-60,z:12,progress:7}"#)
        .unwrap()
        .0;
    let (pos, entity) = decode_block_entity(&saved).unwrap();
    let BlockEntity::Mod(machine) = &entity else {
        panic!("not a mod's");
    };
    let batch = Compound::from([("effect".into(), Tag::Int(23))]);
    machine.set_client_update_fields(batch.clone());
    assert_eq!(
        block_entity_encode::encode(pos, &entity, "test:machine"),
        saved
    );
    assert_eq!(machine.take_client_update_fields(), Some(batch));
}

#[test]
fn mod_block_entity_round_trips() {
    let saved = horizon_core::nbt::parse_snbt(
            r#"{id:"gtmod:macerator",x:5,y:-60,z:12,energy:1200L,progress:7,Items:[{Slot:0b,id:"minecraft:iron_ore",count:3}]}"#,
        )
        .unwrap()
        .0;
    let (pos, back) = decode_block_entity(&saved).expect("mod block entity");
    assert_eq!(pos, (5, -60, 12));
    let BlockEntity::Mod(m) = &back else {
        panic!("not a mod's");
    };
    assert_eq!(m.id(), "gtmod:macerator");
    // The mod sees its own fields only.
    for key in ["id", "x", "y", "z"] {
        assert!(!m.nbt.contains_key(&key.into()), "{key}");
    }
    assert_eq!(m.nbt.get(&"energy".into()), Some(&Tag::Long(1200)));
    // `Items` are its slots, not the mod's compound.
    assert!(!m.nbt.contains_key(&"Items".into()));
    assert_eq!(m.items.len(), 1);
    assert_eq!(m.items[0].as_ref().map(|s| s.count), Some(3));
    assert_eq!(
        block_entity_encode::encode(pos, &back, "gtmod:macerator"),
        saved
    );
    // A stack saved with a value equal to its item's default (`max_stack_size:64`) is
    // still an item list: the plain decode keeps the patch as saved, so the list
    // re-encodes exactly and its slots load.
    let saved = horizon_core::nbt::parse_snbt(
        r#"{id:"gtmod:macerator",x:5,y:-60,z:12,Items:[{Slot:0b,id:"minecraft:iron_ore",count:3,components:{"minecraft:max_stack_size":64}}]}"#,
    )
    .unwrap()
    .0;
    let (pos, back) = decode_block_entity(&saved).expect("mod block entity");
    let BlockEntity::Mod(m) = &back else {
        panic!("not a mod's");
    };
    assert!(!m.nbt.contains_key(&"Items".into()));
    assert_eq!(m.items[0].as_ref().map(|s| s.count), Some(3));
    assert_eq!(
        block_entity_encode::encode(pos, &back, "gtmod:macerator"),
        saved
    );
    // Taken in against the world's prototypes the slots are canonical, and a save over
    // the loaded tag writes them so, keeping every other field as loaded.
    let snbt = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let Tag::Compound(ore) = snbt(r#"{"minecraft:max_stack_size":64}"#) else {
        unreachable!()
    };
    let prototypes =
        crate::item_data::ItemPrototypes::from([("minecraft:iron_ore".to_owned(), ore)]);
    let slot =
        r#"{Slot:0b,id:"minecraft:iron_ore",count:3,components:{"minecraft:max_stack_size":64}}"#;
    let clean_slot = r#"{Slot:0b,id:"minecraft:iron_ore",count:3}"#;
    let source = snbt(&format!(
        r#"{{id:"gtmod:macerator",x:5,y:-60,z:12,energy:1200L,Items:[{slot}]}}"#
    ));
    let (pos, mut back) = decode_block_entity(&source).expect("mod block entity");
    assert!(back.clean_stacks(&prototypes));
    assert!(
        !back.clean_stacks(&prototypes),
        "a second clean changes nothing"
    );
    assert_eq!(
        full_block_entity_data(pos, &back, "gtmod:macerator", Some(&source), None, None),
        snbt(&format!(
            r#"{{id:"gtmod:macerator",x:5,y:-60,z:12,energy:1200L,Items:[{clean_slot}]}}"#
        ))
    );
    // A chest saves the cleaned slot over its loaded tag.
    let source = snbt(&format!(
        r#"{{id:"minecraft:chest",x:0,y:0,z:0,Items:[{slot}]}}"#
    ));
    let (pos, mut chest) = decode_block_entity(&source).expect("chest");
    assert!(chest.clean_stacks(&prototypes));
    let saved = full_block_entity_data(pos, &chest, "minecraft:chest", Some(&source), None, None);
    let Some(Tag::List(items)) = saved.get("Items") else {
        panic!("chest items")
    };
    assert_eq!(items.as_slice(), [snbt(clean_slot)].as_slice());
    // `Items` that are not an item list stay the mod's, as saved.
    for items in [
        r#"Items:{energy:5}"#,
        r#"Items:[1,2,3]"#,
        r#"Items:[{Slot:0b,id:"minecraft:air",count:1}]"#,
        r#"Items:[{Slot:0b,id:"minecraft:stone",count:1,note:"mine"}]"#,
    ] {
        let saved =
            horizon_core::nbt::parse_snbt(&format!(r#"{{id:"gtmod:cable",x:0,y:0,z:0,{items}}}"#))
                .unwrap()
                .0;
        let (pos, back) = decode_block_entity(&saved).expect("mod block entity");
        let BlockEntity::Mod(m) = &back else {
            panic!("not a mod's");
        };
        assert!(m.items.is_empty(), "{items}");
        assert_eq!(
            block_entity_encode::encode(pos, &back, "gtmod:cable"),
            saved,
            "{items}"
        );
    }
    // Vanilla's types are never a mod's, modelled or not.
    let ender = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:ender_chest",x:0,y:0,z:0}"#)
        .unwrap()
        .0;
    assert!(!matches!(
        decode_block_entity(&ender),
        Some((_, crate::containers::BlockEntity::Mod(_)))
    ));
}
/// `CopperGolemStatueBlockEntity.createStatue`: the golem's styled custom
/// name lives in the statue's components, through every weathering stage,
/// a save and its item.
#[test]
fn copper_golem_statue_keeps_the_golem_name() {
    let name = Tag::compound([
        ("text", string("Bob")),
        ("color", string("gold")),
        ("bold", Tag::Byte(1)),
    ]);
    let components: Compound = [("minecraft:custom_name".into(), name.clone())].into();
    for block in [
        "minecraft:copper_golem_statue",
        "minecraft:exposed_copper_golem_statue",
        "minecraft:weathered_copper_golem_statue",
        "minecraft:oxidized_copper_golem_statue",
        "minecraft:waxed_oxidized_copper_golem_statue",
    ] {
        // Scraping and waxing swap the block, so every stage keeps the entity.
        let entity = BlockEntity::for_block(block).expect(block);
        assert!(entity.fits(block), "{block}");
        let BlockEntity::CopperGolemStatue(_) = entity else {
            panic!("{block}: not a statue");
        };
    }
    let entity = BlockEntity::CopperGolemStatue(components.clone());
    let tag =
        block_entity_encode::encode((1, 2, 3), &entity, "minecraft:oxidized_copper_golem_statue");
    assert_eq!(
        tag.get("id"),
        Some(&string("minecraft:copper_golem_statue"))
    );
    let (pos, back) = decode_block_entity(&tag).expect("statue");
    assert_eq!(pos, (1, 2, 3));
    let BlockEntity::CopperGolemStatue(back) = back else {
        panic!("not a statue");
    };
    assert_eq!(back, components);
    // The statue item carries the name (`getItem`: collectComponents).
    let saved = crate::block_entity_nbt::canonical(&tag).expect("canonical statue");
    let patch = crate::block_entity_item::pick(&saved);
    assert_eq!(patch.get(&"minecraft:custom_name".into()), Some(&name));
    // Placing that item gives the entity the name back.
    let fresh = crate::block_entity_nbt::canonical(&block_entity_encode::encode(
        (1, 2, 3),
        &BlockEntity::CopperGolemStatue(Compound::new()),
        "minecraft:copper_golem_statue",
    ))
    .expect("canonical statue");
    let placed = crate::block_entity_item::place(&fresh, &patch, false);
    let (_, placed) = decode_block_entity(&placed).expect("placed statue");
    assert!(matches!(placed, BlockEntity::CopperGolemStatue(c) if c == components));
}
#[test]
fn banner_block_entity_round_trips() {
    let banner = crate::containers::Banner {
        layers: vec![crate::banner::BannerLayer::new("minecraft:creeper", "lime")],
        name: Some(string("Flag")),
        components: [("minecraft:rarity".into(), string("uncommon"))].into(),
    };
    let tag = block_entity_encode::encode(
        (1, 2, 3),
        &BlockEntity::Banner(banner.clone()),
        "minecraft:red_banner",
    );
    let (pos, back) = decode_block_entity(&tag).expect("banner");
    assert_eq!(pos, (1, 2, 3));
    let BlockEntity::Banner(back) = back else {
        panic!("not a banner");
    };
    assert_eq!(back.layers, banner.layers);
    assert_eq!(back.name, banner.name);
    assert_eq!(back.components, banner.components);
}
use super::*;
use crate::chunk::{MIN_Y, SECTIONS};

/// `TheEndGatewayBlockEntity.loadAdditional` reads `ExactTeleport` with
/// `getBooleanOr`: a number is true when its byte value is not 0, so an
/// int 256 is false and 257 true.
#[test]
fn an_end_gateways_exact_teleport_is_read_as_a_byte() {
    let exact =
        |saved: Tag| decode_end_gateway(&Tag::compound([("ExactTeleport", saved)])).exact_teleport;
    assert!(exact(Tag::Byte(1)));
    assert!(!exact(Tag::Byte(0)));
    assert!(!exact(Tag::Int(256)));
    assert!(exact(Tag::Int(257)));
    assert!(!decode_end_gateway(&Tag::compound([("Age", Tag::Long(1))])).exact_teleport);
}

#[test]
fn a_mods_fluid_ticks_are_saved_by_name() {
    use horizon_world::fluid::{FluidKind, ModFluidRules, ModFluidType, register_mod_fluid};
    let fluid = register_mod_fluid(ModFluidType {
        id: "savetest:oil".into(),
        flowing_id: "savetest:flowing_oil".into(),
        bucket: None,
        entities: None,
        rules: ModFluidRules {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            converts_to_source: false,
        },
    });
    let fluid = fluid.unwrap();
    // Scheduled fluid ticks carry the fluid's unified type id (26.4 has one registry
    // entry per fluid), so a flowing kind's tick saves and loads as its fluid.
    let tick = |kind: FluidKind| SavedTick {
        kind: horizon_core::ticks::TickTypeId(kind.tick_type_id()),
        pos: BlockPos::new(1, 64, 2),
        delay: 3,
        priority: horizon_core::ticks::TickPriority::Normal,
    };
    let ticks = [
        tick(FluidKind::ModFlowing(fluid)),
        tick(FluidKind::Mod(fluid)),
        tick(FluidKind::FlowingWater),
        tick(FluidKind::Lava),
    ];
    let tag = tick_list(&ticks, fluid_name);
    let names: Vec<_> = match &tag {
        Tag::List(list) => list.iter().filter_map(|t| text(t.get("i"))).collect(),
        _ => Vec::new(),
    };
    assert_eq!(
        names,
        [
            "savetest:oil",
            "savetest:oil",
            "minecraft:water",
            "minecraft:lava"
        ]
    );
    let back = read_ticks(Some(&tag), (0, 0), fluid_id);
    assert_eq!(
        back.iter().map(|t| t.kind).collect::<Vec<_>>(),
        ticks.iter().map(|t| t.kind).collect::<Vec<_>>()
    );
}

#[test]
fn only_server_disk_records_intern_saved_fluid_names() {
    // The game initializes the platform at startup; the unresolved-fluid table lives there,
    // and without it nothing is interned. Alone, nothing else in this process has done it.
    mod_platform::__private::initialize().unwrap();
    let root = std::env::temp_dir().join(format!("horizon-fluid-source-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut save = SaveDir::new(root.clone(), LevelShape::OVERWORLD);
    save.enable_trusted_fluid_load();
    let record = |id: &str| NamedTag {
        name: "".into(),
        tag: Tag::compound([(
            "block_entities",
            Tag::List(vec![Tag::compound([(
                "fluids",
                Tag::List(vec![Tag::compound([("Fluid", Tag::String(id.into()))])]),
            )])]),
        )]),
    };
    let disk = "fixture:trusted_saved_fluid";
    let live = "fixture:untrusted_pending_fluid";
    fs::create_dir_all(root.join("region")).unwrap();
    let mut region = RegionFile::open_writable(save.region_path("region", 0, 0), true).unwrap();
    region
        .write(
            ChunkPos::new(0, 0),
            &ChunkRecord::from_nbt(&record(disk), Compression::Zlib, 0, Limits::saved()).unwrap(),
        )
        .unwrap();
    drop(region);
    save.read_record_raw("region", 0, 0).unwrap();
    assert!(mod_api::__private::lookup_unresolved_fluid(disk).is_some());
    let oversized = format!("fixture:{}", "x".repeat(257));
    let original = record(&oversized);
    intern_saved_fluids(&original);
    assert!(mod_api::__private::lookup_unresolved_fluid(&oversized).is_none());
    assert_eq!(original, record(&oversized));
    save.pending.lock().unwrap().insert(
        (Folder::Region, 1, 0),
        (0, Record::Tag(Arc::new(record(live)))),
    );
    save.read_record_raw("region", 1, 0).unwrap();
    assert!(mod_api::__private::lookup_unresolved_fluid(live).is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn end_gateway_block_entity_round_trips() {
    use crate::containers::EndGateway;
    let plain = BlockEntity::for_block("minecraft:end_gateway").expect("gateway");
    assert!(matches!(&plain, BlockEntity::EndGateway(g) if *g == EndGateway::default()));
    for exit in [None, Some([8, 100, 0])] {
        for exact in [false, true] {
            let gateway = EndGateway {
                age: 201,
                exit_portal: exit,
                exact_teleport: exact,
            };
            let tag = block_entity_encode::encode(
                (702, 100, 0),
                &BlockEntity::EndGateway(gateway.clone()),
                "minecraft:end_gateway",
            );
            assert_eq!(
                text(tag.get("id")).as_deref(),
                Some("minecraft:end_gateway")
            );
            assert_eq!(tag.get("Age"), Some(&Tag::Long(201)));
            assert_eq!(
                tag.get("exit_portal"),
                exit.map(|p| Tag::IntArray(p.to_vec())).as_ref()
            );
            assert_eq!(
                tag.get("ExactTeleport"),
                exact.then_some(Tag::Byte(1)).as_ref()
            );
            let (pos, back) = decode_block_entity(&tag).expect("gateway");
            assert_eq!(pos, (702, 100, 0));
            assert!(matches!(back, BlockEntity::EndGateway(g) if g == gateway));
        }
    }
}

#[test]
fn end_gateway_exit_requires_spawnable_bounds() {
    for (exit, valid) in [
        (vec![-30_000_000, -20_000_000, -30_000_000], true),
        (vec![29_999_999, 19_999_999, 29_999_999], true),
        (vec![30_000_000, 0, 0], false),
        (vec![0, 0, 30_000_000], false),
        (vec![-30_000_001, 0, 0], false),
        (vec![0, 0, -30_000_001], false),
        (vec![0, 20_000_000, 0], false),
        (vec![0, -20_000_001, 0], false),
        (vec![i32::MIN, 0, 0], false),
        (vec![0, 100], false),
    ] {
        let tag = Tag::compound([
            ("id", string("minecraft:end_gateway")),
            ("x", Tag::Int(702)),
            ("y", Tag::Int(100)),
            ("z", Tag::Int(0)),
            ("exit_portal", Tag::IntArray(exit)),
        ]);
        let (_, BlockEntity::EndGateway(g)) = decode_block_entity(&tag).unwrap() else {
            panic!("gateway");
        };
        assert_eq!(g.exit_portal.is_some(), valid);
        let canonical = crate::block_entity_nbt::canonical(&tag).expect("gateway NBT");
        assert_eq!(canonical.get("exit_portal").is_some(), valid);
    }
    assert_eq!(
        decode_end_gateway(&Tag::Compound(Compound::new())),
        crate::containers::EndGateway::default()
    );
}

#[test]
fn skull_block_entity_keeps_its_profile() {
    // A placed `player_head` as vanilla saves it: the owning player's
    // `profile` survives load, encode and `canonical`.
    let saved = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:skull",x:10,y:64,z:20,profile:{name:"Steve",id:[I;1,2,3,4],properties:[{name:"textures",value:"abc"}]},note_block_sound:"minecraft:entity.player.hurt",custom_name:"Trophy"}"#,
        )
        .unwrap()
        .0;
    let (pos, back) = decode_block_entity(&saved).expect("skull");
    assert_eq!(pos, (10, 64, 20));
    let crate::containers::BlockEntity::Skull(skull) = &back else {
        panic!("not a skull");
    };
    assert_eq!(skull.profile, saved.get("profile").cloned());
    assert_eq!(
        skull.note_block_sound.as_deref(),
        Some("minecraft:entity.player.hurt")
    );
    assert_eq!(back.id(), "minecraft:skull");
    let tag = block_entity_encode::encode(pos, &back, "minecraft:player_head");
    assert_eq!(
        crate::block_entity_nbt::id(&tag).as_deref(),
        Some("minecraft:skull")
    );
    assert_eq!(tag.get("profile"), saved.get("profile"));
    let (_, again) = decode_block_entity(&tag).expect("skull again");
    let crate::containers::BlockEntity::Skull(again) = again else {
        panic!("not a skull");
    };
    assert_eq!(again.profile, skull.profile);
    // A profile-less head (skeleton, creeper) round-trips too.
    let plain = block_entity_encode::encode(
        pos,
        &crate::containers::BlockEntity::Skull(crate::containers::Skull::default()),
        "minecraft:creeper_head",
    );
    let (_, decoded) = decode_block_entity(&plain).expect("plain skull");
    assert!(matches!(decoded, crate::containers::BlockEntity::Skull(_)));
    // The heads and skulls have one; the piston's head is no skull.
    assert!(matches!(
        BlockEntity::for_block("minecraft:player_wall_head"),
        Some(BlockEntity::Skull(_))
    ));
    assert!(BlockEntity::for_block("minecraft:piston_head").is_none());
}

#[test]
fn uuid_text_round_trips() {
    let u = [-158327916, 1572358581, -2125825222, -487948715];
    assert_eq!(uuid_from_text(&uuid_text(u)), Some(u));
    assert_eq!(
        uuid_text([0, 1, 2, 3]),
        "00000000-0000-0001-0000-000200000003"
    );
    let r = random_uuid();
    assert_eq!((r[1] >> 12) & 0xF, 4, "version 4");
}
#[test]
fn random_uuids_made_at_once_differ() {
    let made: std::collections::HashSet<[i32; 4]> = (0..10_000).map(|_| random_uuid()).collect();
    assert_eq!(made.len(), 10_000);
}
#[test]
fn creaking_heart_keeps_its_protector_uuid() {
    use crate::containers::CreakingHeart;
    let heart = CreakingHeart {
        creaking: Some((Some(7), [1, 2, 3, 4])),
        ..Default::default()
    };
    let tag = block_entity_encode::encode(
        (3, 70, -5),
        &BlockEntity::CreakingHeart(Box::new(heart)),
        "minecraft:creaking_heart",
    );
    assert_eq!(
        tag.get("creaking"),
        Some(&Tag::IntArray(vec![1, 2, 3, 4])),
        "vanilla stores the protector's UUID under `creaking`"
    );
    let (pos, entity) = decode_block_entity(&tag).expect("heart decodes");
    assert_eq!(pos, (3, 70, -5));
    let BlockEntity::CreakingHeart(h) = entity else {
        panic!("a creaking heart");
    };
    // The entity id is resolved again once the creaking is loaded.
    assert_eq!(h.creaking, Some((None, [1, 2, 3, 4])));
    let lonely = block_entity_encode::encode(
        (0, 0, 0),
        &BlockEntity::CreakingHeart(Box::default()),
        "minecraft:creaking_heart",
    );
    assert!(lonely.get("creaking").is_none());
}
#[test]
fn light_nibbles_use_vanilla_order() {
    let mut a = Box::new([0u8; 4096]);
    a[0] = 0xF3; // sky 15, block 3 at x=0
    a[1] = 0x52; // sky 5, block 2 at x=1
    let light = Light::full(&a);
    assert_eq!(nibbles(&light, false)[0], 0x23);
    assert_eq!(nibbles(&light, true)[0], 0x5F);
}
/// The independent reference: parse the saved layers and let
/// `crate::light::light_from_layers` expand and repack them.
fn reference(tag: &Tag, chunk: &mut Chunk, sky_light: bool) {
    if tag.get("isLightOn") != Some(&Tag::Byte(1)) {
        return;
    }
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return;
    };
    let mut layers: Vec<(Option<&[u8]>, Option<&[u8]>)> = vec![(None, None); SECTIONS];
    for section in sections {
        let Some(y) = number(section.get("Y")) else {
            continue;
        };
        let si = y as i32 - (MIN_Y >> 4);
        if !(0..SECTIONS as i32).contains(&si) {
            continue;
        }
        let layer = |name: &str| match section.get(name) {
            Some(Tag::ByteArray(a)) if a.len() == 2048 => Some(&a[..]),
            _ => None,
        };
        layers[si as usize] = (layer("SkyLight"), layer("BlockLight"));
    }
    let above = [if sky_light { 15 } else { 0 }; 256];
    crate::light::light_from_layers(chunk, &layers, above, sky_light);
}

#[test]
fn stored_light_loads_with_vanilla_defaults() {
    let mut sky = vec![0u8; 2048];
    sky[0] = 0x5A; // x=0 -> 10, x=1 -> 5
    let section = |y: i8, entries: Vec<(&str, Tag)>| {
        let mut all = vec![("Y", Tag::Byte(y))];
        all.extend(entries);
        Tag::compound(all)
    };
    let tag = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(vec![
                section(
                    -4,
                    vec![
                        ("SkyLight", Tag::ByteArray(sky)),
                        ("BlockLight", Tag::ByteArray(vec![0x21; 2048])),
                    ],
                ),
                // No sky layer: repeats the bottom layer of the section above.
                section(-3, vec![]),
            ]),
        ),
    ]);
    let mut chunk = Chunk::empty(0, 0);
    load_light(&tag, &mut chunk, true);
    assert!(chunk.lit && chunk.light_loaded);
    let at = |c: &Chunk, si: usize, i: usize| c.sections[si].light(i);
    assert_eq!(at(&chunk, 0, 0), 0xA1, "stored sky 10, block 1");
    assert_eq!(at(&chunk, 0, 1), 0x52, "stored sky 5, block 2");
    // Section -3 has no layers; above it (-2..) sky defaults to 15.
    assert_eq!(at(&chunk, 1, 0), 0xF0);
    assert_eq!(at(&chunk, SECTIONS - 1, 5), 0xF0);
    let mut dark = Chunk::empty(0, 0);
    load_light(&tag, &mut dark, false);
    assert_eq!(at(&dark, 1, 0), 0x00, "no skylight dimension");
    let mut unlit = Chunk::empty(0, 0);
    load_light(
        &Tag::compound([("isLightOn", Tag::Byte(0))]),
        &mut unlit,
        true,
    );
    assert!(!unlit.lit && !unlit.light_loaded);
}
#[test]
#[ignore = "daily"]
fn saved_light_matches_reference_for_layers_and_metadata() {
    let section = |y: Tag, sky: Option<Tag>, block: Option<Tag>| {
        let mut entries = vec![("Y", y)];
        if let Some(v) = sky {
            entries.push(("SkyLight", v));
        }
        if let Some(v) = block {
            entries.push(("BlockLight", v));
        }
        Tag::compound(entries)
    };
    let root = |sections| {
        Tag::compound([
            ("isLightOn", Tag::Byte(1)),
            ("sections", Tag::List(sections)),
        ])
    };
    let check = |tag: &Tag| {
        for sky_light in [false, true] {
            let mut expected = Chunk::empty(-3, 5);
            let s = Arc::make_mut(&mut expected.sections[0]);
            s.light = Light::full(&[0xab; 4096]);
            s.blocks.set(0, 1);
            s.blocks.set(0, 0);
            s.biomes.set(0, 1);
            s.biomes.set(0, 0);
            let mut actual = expected.clone();
            reference(tag, &mut expected, sky_light);
            load_light(tag, &mut actual, sky_light);
            assert_eq!(
                (actual.lit, actual.light_loaded),
                (expected.lit, expected.light_loaded)
            );
            for (a, b) in actual.sections.iter().zip(&expected.sections) {
                assert_eq!(
                    std::mem::discriminant(&a.light),
                    std::mem::discriminant(&b.light)
                );
                assert_eq!(
                    format!("{:?}", a.blocks.to_wire()),
                    format!("{:?}", b.blocks.to_wire())
                );
                assert_eq!(
                    format!("{:?}", a.biomes.to_wire()),
                    format!("{:?}", b.biomes.to_wire())
                );
                for i in 0..4096 {
                    assert_eq!(a.light(i), b.light(i), "index {i}, sky {sky_light}");
                }
            }
        }
    };
    for tag in [
        Tag::compound(Vec::<(&str, Tag)>::new()),
        Tag::compound([("isLightOn", Tag::Byte(0))]),
        Tag::compound([("isLightOn", Tag::Byte(2))]),
        Tag::compound([("isLightOn", Tag::Int(1)), ("sections", Tag::List(vec![]))]),
        Tag::compound([("isLightOn", Tag::Byte(1)), ("sections", Tag::Int(0))]),
        root(vec![]),
    ] {
        check(&tag);
    }
    // Cover every repeated byte, including 0xF0/0x0F: a uniform byte
    // array need not hold uniform nibbles.
    for byte in 0..=255u8 {
        check(&root(vec![section(
            Tag::Byte(19),
            Some(Tag::ByteArray(vec![byte; 2048])),
            Some(Tag::ByteArray(vec![255 - byte; 2048])),
        )]));
    }
    // Every pair of uniform sky/block nibble values, with missing
    // sections below inheriting the stored bottom row.
    for sky in 0..16u8 {
        for block in 0..16u8 {
            check(&root(vec![section(
                Tag::Byte(1),
                Some(Tag::ByteArray(vec![sky * 17; 2048])),
                Some(Tag::ByteArray(vec![block * 17; 2048])),
            )]));
        }
    }
    for length in [0, 1, 2047, 2048, 2049] {
        for invalid in [
            Tag::Int(1),
            Tag::List(vec![]),
            Tag::ByteArray(vec![0xf0; length]),
        ] {
            check(&root(vec![section(
                Tag::Byte(-4),
                Some(invalid.clone()),
                Some(invalid),
            )]));
        }
    }
    let varied: Vec<u8> = (0..2048)
        .map(|i| (i as u8).wrapping_mul(73).wrapping_add(31))
        .collect();
    check(&root(vec![
        section(Tag::Byte(-5), Some(Tag::ByteArray(varied.clone())), None),
        section(Tag::Byte(20), Some(Tag::ByteArray(varied.clone())), None),
        section(
            Tag::String("19".into()),
            Some(Tag::ByteArray(varied.clone())),
            None,
        ),
        section(Tag::Byte(19), Some(Tag::ByteArray(varied.clone())), None),
        section(Tag::Byte(17), None, Some(Tag::ByteArray(varied.clone()))),
        section(Tag::Byte(-4), Some(Tag::ByteArray(varied.clone())), None),
        // Last duplicate wins, even when its arrays have wrong types.
        section(
            Tag::Byte(-4),
            Some(Tag::Int(15)),
            Some(Tag::ByteArray(vec![7; 2047])),
        ),
        section(Tag::Byte(0), None, Some(Tag::ByteArray(varied))),
    ]));
}
/// A saved sky layer is the resident `Light::Sky` layer byte for byte,
/// so a section whose block light is uniformly zero can adopt it.
#[test]
fn a_varying_sky_layer_is_adopted_without_expansion() {
    let saved: Vec<u8> = (0..2048).map(|i| (i as u8).wrapping_mul(29)).collect();
    let tag = Tag::compound([
        ("isLightOn", Tag::Byte(1)),
        (
            "sections",
            Tag::List(vec![Tag::compound([
                ("Y", Tag::Byte(3)),
                ("SkyLight", Tag::ByteArray(saved.clone())),
            ])]),
        ),
    ]);
    let mut chunk = Chunk::empty(0, 0);
    let mut expected = chunk.clone();
    load_light(&tag, &mut chunk, true);
    reference(&tag, &mut expected, true);
    for i in 0..4096 {
        assert_eq!(chunk.sections[7].light(i), expected.sections[7].light(i));
    }
    let Light::Sky(rows, 0) = &chunk.sections[7].light else {
        panic!("varying sky with no block light is Light::Sky(_, 0)");
    };
    let layer = rows.to_layer();
    assert_eq!(
        &layer[..],
        &saved[..],
        "resident layer equals the saved one"
    );
}
/// #2571: the difficulty is a property of the world: the level data
/// holds it, so a world that was set to hard is hard when it is opened
/// again, and a world that was downloaded keeps the difficulty it was
/// made with.
#[test]
fn the_level_data_holds_the_difficulty() {
    let dir = std::env::temp_dir().join(format!("horizon-difficulty-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut level = Level {
        name: "Test".into(),
        ..Level::default()
    };
    // The world's difficulty is the level data's.
    level.set_difficulty(3);
    assert_eq!(level.difficulty, "hard");
    assert_eq!(level.difficulty_id(), 3);
    // It survives the save, so the world comes back with it.
    level.write(&dir).unwrap();
    let back = Level::read(&dir).unwrap();
    assert_eq!(back.difficulty, "hard");
    assert_eq!(back.difficulty_id(), 3);
    // A world whose difficulty is not one of ours is normal.
    let other = Level {
        difficulty: "extreme".into(),
        ..Level::default()
    };
    assert_eq!(other.difficulty_id(), 2);
    let _ = fs::remove_dir_all(&dir);
}

/// Dedicated world saves must not overwrite separately managed player data.
#[test]
fn dedicated_world_save_preserves_player_file() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-dedicated-player-save-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);

    let mut level = Level {
        name: "Test".into(),
        position: Some([12.5, 70.0, -8.25]),
        inventory: vec![(0, "minecraft:diamond".into(), 7, 0)],
        ..Level::default()
    };

    // Create a real player file using the existing singleplayer writer.
    level.write(&dir).unwrap();
    let uuid = level.player_uuid.unwrap();
    let player_file = dir
        .join("players")
        .join("data")
        .join(format!("{}.dat", uuid_text(uuid)));

    let before = fs::read(&player_file).unwrap();

    // Simulate an incomplete world-level player state.
    level.position = None;
    level.inventory.clear();
    level.day_time = 12345;

    // Dedicated saves must update metadata without touching player data.
    level.write_without_player(&dir).unwrap();

    let after = fs::read(&player_file).unwrap();
    assert_eq!(before, after, "dedicated save overwrote player data");

    // The world metadata must still be persisted.
    let reopened = Level::read(&dir).unwrap();
    assert_eq!(reopened.day_time, 12345);

    let _ = fs::remove_dir_all(&dir);
}

/// A crash's save before the first normal one keeps a legacy owner's only copy (#18117).
#[test]
fn a_crash_save_keeps_a_legacy_level_dat_player() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-crash-legacy-player-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let mut level = Level {
        name: "Test".into(),
        inventory: vec![(0, "minecraft:diamond".into(), 7, 0)],
        ..Level::default()
    };
    level.write(&dir).unwrap();
    // The owner's file moves into level.dat's Data.Player, as an older world keeps it.
    let player_file = dir
        .join("players")
        .join("data")
        .join(format!("{}.dat", uuid_text(level.player_uuid.unwrap())));
    let player = read_dat(&player_file).unwrap();
    fs::remove_file(&player_file).unwrap();
    let mut root = read_dat(&dir.join("level.dat")).unwrap();
    if let Some(data) = root.get_mut("Data") {
        put(data, "Player", player);
    }
    write_dat(&dir.join("level.dat"), root).unwrap();

    let mut crashed = Level::read(&dir).unwrap();
    crashed.inventory.clear();
    crashed.write_keeping_player(&dir).unwrap();

    let reopened = Level::read(&dir).unwrap();
    assert_eq!(
        reopened.inventory,
        vec![(0, "minecraft:diamond".to_owned(), 7, 0)]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_ends_clock_keeps_its_own_time() {
    let dir = std::env::temp_dir().join(format!("horizon-end-clock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut level = Level {
        name: "Test".into(),
        time: 5000,
        day_time: 9000,
        ..Level::default()
    };
    // A world without one starts the End's clock at its game time.
    level.write(&dir).unwrap();
    assert_eq!(Level::read(&dir).unwrap().end_clock, Some(5000));
    // Then it keeps its own count, apart from the game time and the day.
    level.time = 8000;
    level.end_clock = Some(321);
    level.write(&dir).unwrap();
    let back = Level::read(&dir).unwrap();
    assert_eq!(
        (back.time, back.day_time, back.end_clock),
        (8000, 9000, Some(321))
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn level_round_trips_through_the_vanilla_files() {
    let dir = std::env::temp_dir().join(format!("horizon-level-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut level = Level {
        name: "Test".into(),
        seed: -42,
        time: 1234,
        day_time: 25000,
        creative: true,
        position: Some([1.5, 70.0, -3.25]),
        rotation: [90.0, 10.0],
        health: 17.0,
        absorption: 5.0,
        food: 15,
        saturation: 2.5,
        inventory: vec![
            (0, "minecraft:stone".into(), 12, 0),
            (5, "minecraft:iron_sword".into(), 1, 3),
            (103, "minecraft:iron_helmet".into(), 1, 0),
        ],
        xp_level: 3,
        xp_progress: 0.5,
        xp_total: 30,
        dimension: "minecraft:the_nether".into(),
        world_spawn: Some([8, 64, 8]),
        world_spawn_angle: [45.0, -10.0],
        world_spawn_dimension: Some("minecraft:the_nether".into()),
        spawn: Some([20.0, 70.0, 20.0]),
        difficulty_locked: true,
        flying: true,
        ..Level::default()
    };
    level.weather.raining = true;
    level.weather.rain_time = 500;
    level
        .game_rules
        .insert("minecraft:keep_inventory".into(), 1);
    level.write(&dir).unwrap();
    let back = Level::read(&dir).unwrap();
    assert_eq!(back.name, "Test");
    assert_eq!(back.seed, -42);
    assert_eq!((back.time, back.day_time), (1234, 25000));
    assert!(back.creative);
    assert!(back.flying);
    assert_eq!(back.position, Some([1.5, 70.0, -3.25]));
    assert_eq!(back.rotation, [90.0, 10.0]);
    assert_eq!((back.health, back.food, back.saturation), (17.0, 15, 2.5));
    assert_eq!(back.absorption, 5.0);
    let mut inv = back.inventory.clone();
    inv.sort();
    assert_eq!(
        inv,
        vec![
            (0, "minecraft:stone".into(), 12, 0),
            (5, "minecraft:iron_sword".into(), 1, 3),
            (103, "minecraft:iron_helmet".into(), 1, 0)
        ]
    );
    assert_eq!(
        (back.xp_level, back.xp_progress, back.xp_total),
        (3, 0.5, 30)
    );
    assert_eq!(back.dimension, "minecraft:the_nether");
    assert_eq!(back.world_spawn, Some([8, 64, 8]));
    assert_eq!(back.world_spawn_angle, [45.0, -10.0]);
    assert_eq!(
        back.world_spawn_dimension.as_deref(),
        Some("minecraft:the_nether")
    );
    assert_eq!(back.spawn, Some([8.0, 64.0, 8.0]));
    assert_eq!(
        back.respawn_elsewhere,
        Some(("minecraft:overworld".into(), [20, 70, 20], 0.0, 0.0, true))
    );
    assert!(back.difficulty_locked);
    assert!(back.weather.raining);
    assert_eq!(back.weather.rain_time, 500);
    assert_eq!(back.game_rule("keep_inventory"), 1);
    assert_eq!(back.game_rule("random_tick_speed"), 3);
    // Unknown player data survives another save.
    let mut extra = back.player_extra.clone().unwrap();
    put(
        &mut extra,
        "ShoulderEntityLeft",
        Tag::compound([("id", string("minecraft:parrot"))]),
    );
    let mut ender = vec![None; 27];
    ender[3] = Some(crate::items::ItemStack::new("minecraft:diamond", 2));
    let mut again = Level {
        player_extra: Some(extra),
        ender_items: ender,
        // The live amount, not the one the loaded compound held (#1307).
        absorption: 2.0,
        ..back
    };
    again.write(&dir).unwrap();
    let third = Level::read(&dir).unwrap();
    assert_eq!(third.absorption, 2.0);
    assert!(matches!(
        third
            .player_extra
            .as_ref()
            .and_then(|p| p.get("ShoulderEntityLeft")),
        Some(Tag::Compound(_))
    ));
    // EnderItems round-trip by slot.
    assert_eq!(
        third.ender_items[3].as_ref().map(|s| (&*s.item, s.count)),
        Some(("minecraft:diamond", 2))
    );
    // A dead player's empty inventory replaces the previously loaded items.
    let mut dead = third;
    dead.health = 0.0;
    dead.inventory.clear();
    dead.inventory_components.clear();
    dead.write(&dir).unwrap();
    let dead = Level::read(&dir).unwrap();
    assert_eq!(dead.health, 0.0);
    assert!(dead.inventory.is_empty());
    assert!(dead.inventory_components.is_empty());
    assert!(dead.player_extra.unwrap().get("equipment").is_none());
    assert!(dir.join("data/minecraft/world_gen_settings.dat").exists());
    let _ = fs::remove_dir_all(&dir);
}

/// An item nested past the writer's depth bound (a mod's component or an
/// `/item ... custom_data`): the player file keeps the rest of the player
/// instead of failing whole (#18384).
#[test]
fn an_item_past_the_save_depth_limit_is_dropped_from_the_player_file() {
    let dir = std::env::temp_dir().join(format!("horizon-deep-item-save-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // One compound per level, nested here by a loop: the item's depth is
    // this test's own, and only the bound it passes comes from `Limits`.
    let mut deep = Tag::compound([("bottom", Tag::Int(1))]);
    for _ in 0..Limits::saved().max_depth {
        deep = Tag::compound([("nested", deep)]);
    }
    let mut lost = crate::items::ItemStack::new("minecraft:stone", 1);
    lost.data_mut()
        .other
        .push(("minecraft:custom_data".into(), deep));
    let mut ender = vec![None; 27];
    ender[0] = Some(lost);
    ender[1] = Some(crate::items::ItemStack::new("minecraft:diamond", 2));
    let mut level = Level {
        inventory: vec![(0, "minecraft:torch".into(), 4, 0)],
        ender_items: ender,
        ..Level::default()
    };
    level.write_player(&dir).unwrap();

    let file = dir
        .join("players")
        .join("data")
        .join(format!("{}.dat", uuid_text(level.player_uuid.unwrap())));
    let saved = read_dat(&file).unwrap();
    let ender = decode_items(saved.get("EnderItems"), 27);
    assert_eq!(ender[0], None);
    assert_eq!(
        ender[1].as_ref().map(|s| (&*s.item, s.count)),
        Some(("minecraft:diamond", 2))
    );
    let inventory = decode_items(saved.get("Inventory"), 36);
    assert_eq!(
        inventory[0].as_ref().map(|s| (&*s.item, s.count)),
        Some(("minecraft:torch", 4))
    );
    let _ = fs::remove_dir_all(&dir);
}

fn eff(
    id: &str,
    duration: i32,
    amplifier: i32,
    ambient: bool,
    particles: bool,
    icon: bool,
) -> crate::effects::SavedEffect {
    crate::effects::SavedEffect {
        ambient,
        particles,
        icon,
        ..crate::effects::SavedEffect::new(id, duration, amplifier)
    }
}

#[test]
fn a_player_keeps_the_effects_hidden_under_a_stronger_one() {
    // MobEffectInstance.Details.CODEC nests `hidden_effect` (no id of its
    // own): Poison II for 6 s over Poison I for 30 s over Poison I
    // forever, as `/effect give` leaves them.
    let tag = Tag::compound([(
        "active_effects",
        Tag::List(vec![Tag::compound([
            ("id", string("minecraft:poison")),
            ("duration", Tag::Int(120)),
            ("amplifier", Tag::Byte(1)),
            ("show_icon", Tag::Byte(1)),
            (
                "hidden_effect",
                Tag::compound([
                    ("duration", Tag::Int(600)),
                    ("ambient", Tag::Byte(1)),
                    ("show_icon", Tag::Byte(1)),
                    (
                        "hidden_effect",
                        Tag::compound([
                            ("duration", Tag::Int(-1)),
                            ("show_particles", Tag::Byte(0)),
                            ("show_icon", Tag::Byte(0)),
                        ]),
                    ),
                ]),
            ),
        ])]),
    )]);
    let mut level = Level::default();
    level.read_player(&tag);
    let expected = crate::effects::SavedEffect {
        hidden: Some(Box::new(crate::effects::SavedEffect {
            hidden: Some(Box::new(eff(
                "minecraft:poison",
                -1,
                0,
                false,
                false,
                false,
            ))),
            ..eff("minecraft:poison", 600, 0, true, true, true)
        })),
        ..eff("minecraft:poison", 120, 1, false, true, true)
    };
    assert_eq!(level.active_effects, [expected]);
    // Written back, the chain is the same compound.
    assert_eq!(
        level.player_tag().get("active_effects"),
        tag.get("active_effects")
    );
}

#[test]
fn a_saved_effect_without_show_icon_takes_show_particles() {
    // MobEffectInstance.Details.CODEC: `show_icon` defaults to
    // `show_particles`; an explicit one is kept apart from it.
    let effect = |extra: Vec<(&'static str, Tag)>| {
        let mut e = vec![
            ("id", string("minecraft:darkness")),
            ("duration", Tag::Int(260)),
        ];
        e.extend(extra);
        Tag::compound(e)
    };
    let mut level = Level::default();
    level.read_player(&Tag::compound([(
        "active_effects",
        Tag::List(vec![
            effect(vec![("show_particles", Tag::Byte(0))]),
            effect(vec![]),
            effect(vec![("show_icon", Tag::Byte(0))]),
        ]),
    )]));
    let flags: Vec<_> = level
        .active_effects
        .iter()
        .map(|e| (e.particles, e.icon))
        .collect();
    assert_eq!(flags, [(false, false), (true, true), (true, false)]);
}

#[test]
fn effects_that_ended_are_not_saved_again() {
    // A player loaded with an effect that has since run out: the loaded
    // compound still holds it, but the save writes only what is active.
    let mut level = Level {
        active_effects: vec![eff("minecraft:speed", 200, 1, false, true, true)],
        ..Level::default()
    };
    let loaded = level.player_tag();
    assert!(loaded.get("active_effects").is_some());
    level.player_extra = Some(loaded);
    level.active_effects.clear();
    assert!(level.player_tag().get("active_effects").is_none());
}

#[test]
fn effect_amplifier_default_is_omitted_from_saved_players() {
    let effects = vec![
        eff("minecraft:luck", -1, 0, false, false, false),
        eff("minecraft:speed", 200, 1, true, false, true),
        eff("minecraft:regeneration", 40, 128, false, true, false),
        eff("minecraft:strength", -1, 255, false, true, true),
    ];
    for raw in [
        None,
        Some(Tag::compound([
            ("H100Keep", Tag::Int(7)),
            (
                "active_effects",
                Tag::List(vec![Tag::compound([
                    ("id", string("minecraft:luck")),
                    ("amplifier", Tag::Byte(42)),
                ])]),
            ),
        ])),
    ] {
        let level = Level {
            active_effects: effects.clone(),
            player_extra: raw.clone(),
            ..Level::default()
        };
        let saved = level.player_tag();
        let Some(Tag::List(entries)) = saved.get("active_effects") else {
            panic!("modeled live effects must be saved even without raw input")
        };
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries
                .iter()
                .map(|e| e.get("amplifier").cloned())
                .collect::<Vec<_>>(),
            vec![
                None,
                Some(Tag::Byte(1)),
                Some(Tag::Byte(-128)),
                Some(Tag::Byte(-1))
            ],
        );
        for (entry, e) in entries.iter().zip(&effects) {
            assert_eq!(entry.get("id"), Some(&string(&e.id)));
            assert_eq!(entry.get("duration"), Some(&Tag::Int(e.duration)));
            // MobEffectInstance.Details.MAP_CODEC leaves out ambient false
            // and show_particles true.
            let ambient_tag = e.ambient.then_some(Tag::Byte(1));
            assert_eq!(entry.get("ambient"), ambient_tag.as_ref());
            let particles_tag = (!e.particles).then_some(Tag::Byte(0));
            assert_eq!(entry.get("show_particles"), particles_tag.as_ref());
            assert_eq!(entry.get("show_icon"), Some(&Tag::Byte(i8::from(e.icon))));
        }
        assert_eq!(
            level.active_effects, effects,
            "saving must not mutate live state"
        );
        assert_eq!(
            saved.get("H100Keep"),
            raw.as_ref().and_then(|t| t.get("H100Keep"))
        );
    }
}

#[test]
fn effect_amplifier_255_reloads_as_an_unsigned_byte() {
    // `MobEffectInstance.MAX_AMPLIFIER` is 255. `Details.MAP_CODEC` writes
    // it with `ExtraCodecs.UNSIGNED_BYTE`: `255.byteValue()` is -1 and
    // `128.byteValue()` is -128; `UnsignedBytes.toInt` restores both.
    let effects = vec![
        eff("minecraft:strength", -1, 255, false, true, true),
        eff("minecraft:regeneration", -1, 128, false, true, true),
        eff("minecraft:speed", 40, 1, false, true, true),
    ];
    let level = Level {
        active_effects: effects.clone(),
        ..Level::default()
    };
    let tag = level.player_tag();
    let Tag::List(saved) = tag.get("active_effects").expect("active_effects") else {
        panic!("active_effects list");
    };
    assert_eq!(
        saved
            .iter()
            .map(|e| e.get("amplifier").cloned())
            .collect::<Vec<_>>(),
        vec![
            Some(Tag::Byte(-1)),
            Some(Tag::Byte(-128)),
            Some(Tag::Byte(1)),
        ]
    );
    let mut loaded = Level::default();
    loaded.read_player(&tag);
    assert_eq!(loaded.active_effects, effects);
}

#[test]
fn forced_overworld_spawnpoint_reloads_as_a_configuration() {
    // A personal point coinciding with the world spawn must still keep
    // its forced flag and yaw, rather than turning into a world fallback.
    for pos in [[5, 64, 5], [0, 80, 0]] {
        let point = ("minecraft:overworld".to_owned(), pos, 37.0, 0.0, true);
        let level = Level {
            respawn_elsewhere: Some(point.clone()),
            ..Level::default()
        };
        let mut loaded = Level {
            spawn: Some([0.0, 80.0, 0.0]),
            world_spawn: Some([0, 80, 0]),
            ..Level::default()
        };
        loaded.read_player(&level.player_tag());
        assert_eq!(loaded.respawn_elsewhere, Some(point));
        assert_eq!(loaded.spawn, Some([0.0, 80.0, 0.0]));
        assert_eq!(
            loaded.player_tag().get("respawn"),
            level.player_tag().get("respawn")
        );
    }
}

#[test]
fn creative_flight_status_persists_in_save_and_resets_for_survival() {
    let mut level = Level {
        creative: true,
        flying: true,
        ..Level::default()
    };
    let tag = level.player_tag();
    let flying_byte = tag
        .get("abilities")
        .and_then(|a| number(a.get("flying")))
        .unwrap_or(0);
    assert_eq!(flying_byte, 1);

    let mut loaded = Level::default();
    loaded.read_player(&tag);
    assert!(loaded.flying);

    // Survival mode resets flying ability to 0 in save.
    level.creative = false;
    level.game_mode = 0;
    let tag_survival = level.player_tag();
    let flying_survival = tag_survival
        .get("abilities")
        .and_then(|a| number(a.get("flying")))
        .unwrap_or(0);
    assert_eq!(flying_survival, 0);
}

#[test]
fn unconsumed_root_vehicle_keeps_the_complete_vanilla_tree() {
    let entity = Tag::compound([
        ("id", Tag::String("minecraft:horse".into())),
        ("UUID", uuid_tag([5, 6, 7, 8])),
        (
            "Passengers",
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:pig".into())),
                ("UUID", uuid_tag([1, 2, 3, 4])),
            ])]),
        ),
    ]);
    let vehicle = Tag::compound([("Attach", uuid_tag([1, 2, 3, 4])), ("Entity", entity)]);
    let raw = Tag::compound([("RootVehicle", vehicle.clone())]);
    let mut level = Level::default();
    level.read_player(&raw);
    level.player_extra = Some(raw);
    assert_eq!(level.root_vehicle, Some([1, 2, 3, 4]));
    assert_eq!(level.player_tag().get("RootVehicle"), Some(&vehicle));
    // Even saving before the vehicle is restored must not destroy it.
    level.root_vehicle = None;
    assert_eq!(level.player_tag().get("RootVehicle"), Some(&vehicle));
}

/// `RecipesUsed` is what a furnace owes in experience, so a save that drops it pays the
/// player nothing after a reload.
#[test]
fn a_furnaces_recipes_used_survive_a_save() {
    let Some(BlockEntity::Furnace(mut f)) = BlockEntity::for_block("minecraft:furnace") else {
        panic!("a furnace");
    };
    f.recipes_used
        .insert("minecraft:cooked_porkchop".to_owned(), 3);
    let tag =
        block_entity_encode::encode((1, 64, 2), &BlockEntity::Furnace(f), "minecraft:furnace");
    let Some((_, BlockEntity::Furnace(back))) = decode_block_entity(&tag) else {
        panic!("a furnace back");
    };
    assert_eq!(back.recipes_used.get("minecraft:cooked_porkchop"), Some(&3));
}
/// The world's save (Level.write) writes the rules as they are now, and a
/// world opened again reads them back (#74).
#[test]
fn level_save_keeps_changed_rules() {
    use crate::gamerules::{GameRules, Value};
    let dir = std::env::temp_dir().join(format!("horizon-gamerules-level-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut level = super::Level::default();
    level.write(&dir).unwrap();
    // Rules changed while playing, then saved and loaded again.
    let mut rules = GameRules::load(&dir);
    assert_eq!(rules, GameRules::default());
    assert!(rules.set("advance_time", Value::Bool(false)));
    assert!(rules.set("advance_weather", Value::Bool(false)));
    assert!(rules.set("random_tick_speed", Value::Int(0)));
    level.game_rules = rules.by_name();
    level.write(&dir).unwrap();
    assert_eq!(GameRules::load(&dir), rules);
    let read = super::Level::read(&dir).unwrap();
    assert_eq!(read.game_rules, rules.by_name());
    assert_eq!(read.game_rule("advance_time"), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn level_save_rule_files_round_trip_without_byte_changes() {
    for absent_mod in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "horizon-rule-file-roundtrip-{}-{absent_mod}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut level = super::Level::default();
        level.write(&dir).unwrap();
        if absent_mod {
            let mut data = super::read_saved_data(&dir, "game_rules").unwrap();
            super::put(&mut data, "absent:rule", super::Tag::Long(42));
            super::write_saved_data(&dir, "game_rules", data);
        }
        let mut before_level = super::read_dat(&dir.join("level.dat")).unwrap();
        let path = super::saved_data_path(&dir, "game_rules");
        let before_rules = std::fs::read(&path).unwrap();
        super::Level::read(&dir).unwrap().write(&dir).unwrap();
        let mut after_level = super::read_dat(&dir.join("level.dat")).unwrap();
        for level in [&mut before_level, &mut after_level] {
            if let super::Tag::Compound(root) = level
                && let Some(super::Tag::Compound(data)) = root.get_mut(&"Data".into())
            {
                data.remove(&"LastPlayed".into());
            }
        }
        assert_eq!(after_level, before_level);
        assert_eq!(std::fs::read(path).unwrap(), before_rules);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn level_read_retains_the_session_registry() {
    let dir = std::env::temp_dir().join(format!("horizon-level-registry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let first = std::sync::Arc::new(crate::gamerules::RuleRegistry::vanilla());
    let second = std::sync::Arc::new(crate::gamerules::RuleRegistry::vanilla());
    let mut level = super::Level {
        rule_registry: first.clone(),
        ..Default::default()
    };
    level.write(&dir).unwrap();
    let loaded = super::Level::read_with_registry(&dir, first.clone()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&loaded.rule_registry, &first));
    let next = super::Level::read_with_registry(&dir, second.clone()).unwrap();
    assert!(!std::sync::Arc::ptr_eq(
        &loaded.rule_registry,
        &next.rule_registry
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn level_saved_rules_have_vanilla_keys_types_and_defaults() {
    let dir = std::env::temp_dir().join(format!("horizon-rule-defaults-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut level = super::Level::default();
    level.write(&dir).unwrap();
    let super::Tag::Compound(rules) = super::read_saved_data(&dir, "game_rules").unwrap() else {
        panic!("rule compound")
    };
    assert_eq!(rules.len(), 58);
    assert!(
        rules
            .keys()
            .all(|key| key.to_string().unwrap().starts_with("minecraft:"))
    );
    assert_eq!(
        rules.get(&"minecraft:random_tick_speed".into()),
        Some(&super::Tag::Int(3))
    );
    assert_eq!(
        rules.get(&"minecraft:keep_inventory".into()),
        Some(&super::Tag::Byte(0))
    );
    assert_eq!(
        rules.get(&"minecraft:max_snow_accumulation_height".into()),
        Some(&super::Tag::Int(1))
    );
    assert!(!rules.contains_key(&"minecraft:max_minecart_speed".into()));
    level.enabled_features = [crate::gamerules::MINECART_IMPROVEMENTS.to_owned()].into();
    level.game_rules =
        crate::gamerules::GameRules::with_features(&level.enabled_features).by_name();
    level.write(&dir).unwrap();
    assert_eq!(
        super::read_saved_data(&dir, "game_rules")
            .unwrap()
            .get("minecraft:max_minecart_speed"),
        Some(&super::Tag::Int(8))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_bare_saved_rules_load_under_canonical_keys() {
    let dir = std::env::temp_dir().join(format!("horizon-rule-legacy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    super::Level::default().write(&dir).unwrap();
    super::write_saved_data(
        &dir,
        "game_rules",
        super::Tag::compound([
            ("keep_inventory", super::Tag::Byte(1)),
            ("random_tick_speed", super::Tag::Int(7)),
        ]),
    );
    let level = super::Level::read(&dir).unwrap();
    assert_eq!(level.game_rules.get("minecraft:keep_inventory"), Some(&1));
    assert_eq!(
        level.game_rules.get("minecraft:random_tick_speed"),
        Some(&7)
    );
    assert!(!level.game_rules.contains_key("keep_inventory"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn level_save_preserves_absent_mod_rules() {
    let dir =
        std::env::temp_dir().join(format!("horizon-gamerules-unknown-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut level = super::Level::default();
    level.write(&dir).unwrap();
    super::write_saved_data(
        &dir,
        "game_rules",
        super::Tag::compound([("absent:rule", super::Tag::Long(42))]),
    );
    level.game_rules.insert("minecraft:advance_time".into(), 0);
    level.write(&dir).unwrap();
    assert_eq!(
        super::read_saved_data(&dir, "game_rules")
            .unwrap()
            .get("absent:rule"),
        Some(&super::Tag::Long(42))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A save written before the key was namespaced holds an id twice, once bare: vanilla
/// refuses such a furnace, so a load merges them under the full id.
#[test]
fn a_furnaces_recipes_used_merges_bare_and_full_ids() {
    let Some(BlockEntity::Furnace(mut f)) = BlockEntity::for_block("minecraft:furnace") else {
        panic!("a furnace");
    };
    f.recipes_used
        .insert("iron_ingot_from_smelting_iron_ore".to_owned(), 2);
    f.recipes_used
        .insert("minecraft:iron_ingot_from_smelting_iron_ore".to_owned(), 3);
    let tag =
        block_entity_encode::encode((1, 64, 2), &BlockEntity::Furnace(f), "minecraft:furnace");
    let Some((_, BlockEntity::Furnace(back))) = decode_block_entity(&tag) else {
        panic!("a furnace back");
    };
    assert_eq!(back.recipes_used.len(), 1);
    assert_eq!(
        back.recipes_used
            .get("minecraft:iron_ingot_from_smelting_iron_ore"),
        Some(&5)
    );
}

/// `WorldDataConfiguration.MAP_CODEC`'s `lenientOptionalFieldOf
/// ("enabled_features", DEFAULT_FLAGS)`: a picked experiment's list
/// round-trips, a vanilla-only selection leaves the tag out.
#[test]
fn enabled_features_round_trip_and_omit_the_vanilla_default() {
    let dir = gen_world("enabled-features");
    let mut level = Level {
        name: "Features".into(),
        enabled_features: [
            "minecraft:vanilla".into(),
            "minecraft:minecart_improvements".into(),
        ]
        .into(),
        ..Level::default()
    };
    level.write(&dir).unwrap();
    let back = Level::read(&dir).unwrap();
    assert_eq!(back.enabled_features, level.enabled_features);
    // The tag is in the file.
    let raw = crate::save::read_level_dat(&dir).unwrap();
    if let Tag::Compound(data) = &raw {
        let data = data.get(&JavaString::from("Data")).unwrap();
        assert!(matches!(data.get("enabled_features"), Some(Tag::List(_))));
    }
    // A vanilla-only selection writes no tag, and reads back as the
    // same vanilla-only list. A fresh folder: write_internal keeps an
    // older file's fields.
    let dir2 = gen_world("enabled-features-vanilla");
    level.enabled_features = ["minecraft:vanilla".into()].into();
    level.write(&dir2).unwrap();
    let raw = crate::save::read_level_dat(&dir2).unwrap();
    if let Tag::Compound(data) = &raw {
        let data = data.get(&JavaString::from("Data")).unwrap();
        assert!(data.get("enabled_features").is_none());
    }
    let back = Level::read(&dir2).unwrap();
    // The read side keeps its own convention: empty is the vanilla
    // default the file omitted.
    assert!(back.enabled_features.is_empty());
    let _ = fs::remove_dir_all(dir);
    let _ = fs::remove_dir_all(dir2);
}

fn gen_world(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// `WorldOpenFlows.openWorldCheckWorldStemCompatibility`: every world a preset makes is
/// stable, and a world with a changed dimension, a custom one or a customized generator
/// is asked about.
#[test]
fn world_stem_compatibility_flags_unstable_and_customized_worlds() {
    for preset in [
        WorldPreset::Normal,
        WorldPreset::Flat,
        WorldPreset::LargeBiomes,
        WorldPreset::Amplified,
        WorldPreset::SingleBiomeSurface,
        WorldPreset::Debug,
    ] {
        let dir = gen_world("stem-stable");
        write_world_gen_settings(
            &dir,
            7,
            WorldGen {
                preset,
                structures: true,
                bonus_chest: false,
            },
        )
        .unwrap();
        assert!(!world_gen_unstable(&dir), "{preset:?}");
        assert!(!is_old_customized_world(&dir));
        let _ = fs::remove_dir_all(dir);
    }
    // Without world_gen_settings there is nothing to ask about.
    let dir = gen_world("stem-none");
    assert!(!world_gen_unstable(&dir) && !is_old_customized_world(&dir));
    let _ = fs::remove_dir_all(dir);

    let dir = gen_world("stem-edit");
    write_world_gen_settings(&dir, 7, WorldGen::default()).unwrap();
    let settings = world_gen_settings(&dir).unwrap();
    let edit = |change: &dyn Fn(&mut Tag)| {
        let mut tag = settings.clone();
        change(&mut tag);
        write_saved_data(&dir, "world_gen_settings", tag);
    };
    fn dimension<'a>(tag: &'a mut Tag, key: &str) -> &'a mut Tag {
        tag.get_mut("dimensions").unwrap().get_mut(key).unwrap()
    }
    // A custom biome source in the Nether is not the preset.
    edit(&|tag| {
        let nether = dimension(tag, "minecraft:the_nether");
        let generator = nether.get_mut("generator").unwrap();
        *generator.get_mut("biome_source").unwrap() = Tag::compound([
            ("type", string("minecraft:fixed")),
            ("biome", string("minecraft:plains")),
        ]);
    });
    assert!(world_gen_unstable(&dir));
    // The End on another dimension type.
    edit(&|tag| {
        let end = dimension(tag, "minecraft:the_end");
        *end.get_mut("type").unwrap() = string("minecraft:overworld");
    });
    assert!(world_gen_unstable(&dir));
    // Another noise settings in the Overworld is fine (amplified), in the Nether it is not.
    edit(&|tag| {
        let nether = dimension(tag, "minecraft:the_nether");
        *nether
            .get_mut("generator")
            .unwrap()
            .get_mut("settings")
            .unwrap() = string("minecraft:overworld");
    });
    assert!(world_gen_unstable(&dir));
    // A fourth dimension, and a missing builtin one.
    edit(&|tag| {
        if let Some(Tag::Compound(dimensions)) = tag.get_mut("dimensions") {
            let end = dimensions.get(&"minecraft:the_end".into()).unwrap().clone();
            dimensions.insert("mypack:moon".into(), end);
        }
    });
    assert!(world_gen_unstable(&dir));
    edit(&|tag| {
        if let Some(Tag::Compound(dimensions)) = tag.get_mut("dimensions") {
            dimensions.remove(&"minecraft:the_end".into());
        }
    });
    assert!(world_gen_unstable(&dir));
    // legacy_custom_options marks an old customized world.
    edit(&|tag| {
        if let Tag::Compound(map) = tag {
            map.insert("legacy_custom_options".into(), string("{\"seaLevel\":63}"));
        }
    });
    assert!(is_old_customized_world(&dir));
    let _ = fs::remove_dir_all(dir);
}

/// `MinecraftServer.configurePackRepository`: a world opens with the packs its level.dat
/// `DataPacks` enables, in that order, then the new ones `Disabled` does not name; the built-in
/// pack is off when `Disabled` names it and something else is on. A changed selection replaces
/// the file's when the level is written again.
#[test]
fn level_dat_data_packs_select_the_worlds_packs() {
    let dir = gen_world("level-dat-packs");
    for name in ["a", "b", "c", "d"] {
        let pack = dir.join("datapacks").join(name);
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
    }
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let mut level = Level {
        data_packs: Some((
            ids(&["vanilla", "file/c", "file/a", "file/gone"]),
            ids(&["file/b"]),
        )),
        ..Level::default()
    };
    level.write(&dir).unwrap();
    let packs = crate::datapack::discover(&dir);
    let saved = data_pack_selection(&dir);
    let enabled = crate::datapack::enabled_ids(saved.as_ref(), &packs, &[]);
    assert_eq!(enabled, ["file/c", "file/a", "file/d"]);
    assert!(crate::datapack::vanilla_selected(
        saved.as_ref(),
        &enabled,
        &packs
    ));
    level.data_packs = Some((
        ids(&["file/d"]),
        ids(&["file/a", "file/b", "file/c", "vanilla"]),
    ));
    level.write(&dir).unwrap();
    let saved = data_pack_selection(&dir);
    assert_eq!(saved, level.data_packs);
    let enabled = crate::datapack::enabled_ids(saved.as_ref(), &packs, &[]);
    assert_eq!(enabled, ["file/d"]);
    assert!(!crate::datapack::vanilla_selected(
        saved.as_ref(),
        &enabled,
        &packs
    ));
    // An older Horizon's `datapacks.json`, while it is there, stands for level.dat's
    // `DataPacks` (the migration the PR body describes).
    fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/a"],"disabled":["file/d"]}"#,
    )
    .unwrap();
    assert_eq!(
        data_pack_selection(&dir),
        Some((ids(&["file/a"]), ids(&["file/d"])))
    );
    let _ = fs::remove_dir_all(dir);
}

/// `WorldOpenFlows.loadWorldStem`: the enabled data packs' level stems are the base of
/// `WorldDimensions.bake`, replacing the saved one of their id.
#[test]
fn world_stem_compatibility_reads_data_pack_dimensions() {
    let dir = gen_world("stem-datapack");
    write_world_gen_settings(&dir, 7, WorldGen::default()).unwrap();
    assert!(!world_gen_unstable(&dir));
    let write = |pack: &str, file: &str, text: &str| {
        let path = dir.join("datapacks").join(pack).join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("p", "pack.mcmeta", r#"{"pack":{"description":"fixture"}}"#);
    // A pack's dimension of another id is not vanilla-like.
    write(
        "p",
        "data/mypack/dimension/moon.json",
        r#"{"type":"minecraft:the_end","generator":{"type":"minecraft:noise","settings":"minecraft:end","biome_source":{"type":"minecraft:the_end"}}}"#,
    );
    assert!(world_gen_unstable(&dir));
    // Disabled, it counts for nothing.
    fs::write(dir.join("datapacks.json"), r#"{"disabled":["file/p"]}"#).unwrap();
    assert!(!world_gen_unstable(&dir));
    fs::remove_file(dir.join("datapacks.json")).unwrap();
    fs::remove_file(dir.join("datapacks/p/data/mypack/dimension/moon.json")).unwrap();
    assert!(!world_gen_unstable(&dir));
    // A pack's Nether with another biome source replaces the saved vanilla one.
    write(
        "p",
        "data/minecraft/dimension/the_nether.json",
        r#"{"type":"minecraft:the_nether","generator":{"type":"minecraft:noise","settings":"minecraft:nether","biome_source":{"type":"minecraft:fixed","biome":"minecraft:plains"}}}"#,
    );
    assert!(world_gen_unstable(&dir));
    // And a vanilla-like one stays stable.
    write(
        "p",
        "data/minecraft/dimension/the_nether.json",
        r#"{"type":"minecraft:the_nether","generator":{"type":"minecraft:noise","settings":"minecraft:nether","biome_source":{"type":"minecraft:multi_noise","preset":"minecraft:nether"}}}"#,
    );
    assert!(!world_gen_unstable(&dir));
    let _ = fs::remove_dir_all(dir);
}

/// A world that still needs its file fixes keeps its generator settings in level.dat; they
/// are read as the fixes would leave them, so the question is asked on the first open.
#[test]
fn world_gen_settings_of_a_world_needing_file_fixes_are_read_in_memory() {
    let dir = gen_world("stem-prefix");
    write_world_gen_settings(&dir, 7, WorldGen::default()).unwrap();
    let settings = world_gen_settings(&dir).unwrap();
    let customized = {
        let mut tag = settings.clone();
        if let Tag::Compound(map) = &mut tag {
            map.insert("legacy_custom_options".into(), string("{\"seaLevel\":63}"));
        }
        tag
    };
    // 26.3 layout moved back to the old one: settings in level.dat, no saved data file.
    fs::remove_file(saved_data_path(&dir, "world_gen_settings")).unwrap();
    write_dat(
        &dir.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("DataVersion", Tag::Int(4700)),
                ("WorldGenSettings", customized),
            ]),
        )]),
    )
    .unwrap();
    assert!(needs_file_fixes(&dir));
    let read = world_gen_settings(&dir).expect("settings");
    assert!(read.get("dimensions").is_some());
    assert!(!world_gen_unstable(&dir));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn low_disk_space_is_under_64_mib_usable() {
    assert_eq!(LOW_DISK_SPACE, 64 * 1024 * 1024);
    let dir = std::env::temp_dir();
    assert!(estimate_disk_space(&dir) > 0);
    assert_eq!(
        low_disk_space(&dir),
        estimate_disk_space(&dir) < LOW_DISK_SPACE
    );
    // A path that does not exist cannot be asked: vanilla reads that as plenty.
    #[cfg(unix)]
    assert_eq!(
        estimate_disk_space(&dir.join("horizon-no-such-folder/x")),
        u64::MAX
    );
}

#[test]
fn mod_attachments_save_in_horizons_namespace_only_when_some() {
    use horizon_mod_runtime::attachments::Attachments;
    let root = std::env::temp_dir().join(format!("horizon-attach-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let save = SaveDir::new(root.clone(), LevelShape::OVERWORLD);
    let file = root.join("data/horizon/attachments.dat");
    save.save_attachments(&Attachments::default()).unwrap();
    assert!(
        !root.join("data").exists(),
        "a level without mod data writes nothing"
    );
    let data = Compound::from_iter([("example:count".into(), Tag::Int(3))]);
    save.save_attachments(&Attachments::from_nbt(data.clone()))
        .unwrap();
    assert!(file.is_file());
    assert_eq!(save.load_attachments().to_nbt(), data);
    fs::write(&file, b"not nbt").unwrap();
    assert!(save.load_attachments().to_nbt().is_empty());
    assert_eq!(
        fs::read(root.join("data/horizon/attachments.dat.corrupt")).unwrap(),
        b"not nbt"
    );
    assert!(!file.exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mod_attachments_keep_both_corrupt_files_and_reopen_the_replacement() {
    use horizon_mod_runtime::attachments::Attachments;
    let root = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(root.path().to_owned(), LevelShape::OVERWORLD);
    let save = open();
    let file = save.attachments_path();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    for bytes in [b"bad one", b"bad two"] {
        fs::write(&file, bytes).unwrap();
        assert!(save.load_attachments().to_nbt().is_empty());
    }
    let data = Compound::from_iter([("example:count".into(), Tag::Int(7))]);
    save.save_attachments(&Attachments::from_nbt(data.clone()))
        .unwrap();
    assert_eq!(open().load_attachments().to_nbt(), data);
    assert_eq!(
        fs::read(file.with_extension("dat.corrupt")).unwrap(),
        b"bad one"
    );
    assert_eq!(
        fs::read(file.with_extension("dat.corrupt.1")).unwrap(),
        b"bad two"
    );
}

#[cfg(unix)]
#[test]
fn mod_attachments_non_directory_is_not_an_unused_recovery_name() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-directory");
    fs::write(&blocker, b"blocked").unwrap();
    assert!(unused_corrupt_name(&blocker.join("attachments.dat")).is_err());
}

#[test]
fn mod_attachments_failed_quarantine_blocks_replacement_until_reopened() {
    use horizon_mod_runtime::attachments::Attachments;
    let root = tempfile::tempdir().unwrap();
    let save = SaveDir::new(root.path().to_owned(), LevelShape::OVERWORLD);
    let file = save.attachments_path();
    fs::create_dir_all(&file).unwrap();
    assert!(save.load_attachments().to_nbt().is_empty());
    // Even if the path becomes replaceable before the next save, its contents weren't loaded.
    fs::remove_dir(&file).unwrap();
    fs::write(&file, b"unreadable").unwrap();
    assert!(save.save_attachments(&Attachments::default()).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"unreadable");
    let reopened = SaveDir::new(root.path().to_owned(), LevelShape::OVERWORLD);
    let attachments = reopened.load_attachments();
    reopened.save_attachments(&attachments).unwrap();
    assert!(!file.exists());
    assert_eq!(
        fs::read(file.with_extension("dat.corrupt")).unwrap(),
        b"unreadable"
    );
}

/// A level id never names a folder outside the world's `dimensions` folder, and no two ids
/// share a folder.
#[test]
fn a_level_folder_stays_inside_the_world() {
    let world = Path::new("/w");
    assert_eq!(
        dimension_dir(world, "minecraft:the_nether"),
        Path::new("/w/dimensions/minecraft/the_nether")
    );
    assert_eq!(
        dimension_dir(world, "test:a/b"),
        Path::new("/w/dimensions/test/a/b")
    );
    let mut seen = std::collections::HashSet::new();
    for id in [
        "test:../minecraft/overworld",
        "test:a/../../b",
        "test:/abs",
        "..:x",
        "test:a//b",
        "test:Pocket",
    ] {
        let dir = dimension_dir(world, id);
        assert!(
            dir.starts_with("/w/dimensions/%invalid")
                && dir
                    .components()
                    .all(|c| !matches!(c, std::path::Component::ParentDir)),
            "{id}: {}",
            dir.display()
        );
        assert!(seen.insert(dir), "{id} shares a folder");
    }
}

#[test]
fn forced_chunks_survive_dimension_restarts_and_removals() {
    let root = std::env::temp_dir().join(format!("horizon-forced-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dimensions = [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ];
    for (i, dim) in dimensions.iter().enumerate() {
        let save = SaveDir::new(dimension_dir(&root, dim), LevelShape::OVERWORLD);
        assert!(save.load_forced_chunks().is_empty());
        let forced = HashSet::from([(i as i32, -17), (-23, i as i32), (-1, -1)]);
        save.save_chunk_tickets(&forced, &[]).unwrap();
    }
    for (i, dim) in dimensions.iter().enumerate() {
        let path = dimension_dir(&root, dim);
        let save = SaveDir::new(path.clone(), LevelShape::OVERWORLD);
        let mut forced = save.load_forced_chunks();
        assert_eq!(
            forced,
            HashSet::from([(i as i32, -17), (-23, i as i32), (-1, -1)])
        );
        let mut data = read_saved_data(&path, "chunk_tickets").unwrap();
        let other = Tag::compound([
            ("type", Tag::String("example:loader".into())),
            ("level", Tag::Int(30)),
            ("chunk_pos", Tag::IntArray(vec![7, -8])),
            ("ticks_left", Tag::Long(42)),
        ]);
        if let Some(Tag::List(tickets)) = data.get_mut("tickets") {
            assert!(
                tickets
                    .iter()
                    .all(|t| t.get("level") == Some(&Tag::Int(31)))
            );
            tickets.push(other.clone());
        }
        write_saved_data(&path, "chunk_tickets", data);
        forced.remove(&(-1, -1));
        save.save_chunk_tickets(&forced, &[]).unwrap();
        drop(save);
        let reopened = SaveDir::new(path.clone(), LevelShape::OVERWORLD);
        assert_eq!(reopened.load_forced_chunks(), forced);
        reopened.save_chunk_tickets(&HashSet::new(), &[]).unwrap();
        assert!(
            SaveDir::new(path.clone(), LevelShape::OVERWORLD)
                .load_forced_chunks()
                .is_empty()
        );
        assert_eq!(
            read_saved_data(&path, "chunk_tickets")
                .unwrap()
                .get("tickets"),
            Some(&Tag::List(vec![other]))
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// The Debug preset (`worldgen/world_preset/debug_all_block_states.json`): its id names it,
/// the saved overworld generator is `minecraft:debug` and reads back as it, and the create
/// screen's button never cycles to it.
#[test]
fn the_debug_preset_is_saved_and_read_back() {
    assert_eq!(
        WorldPreset::of_id("minecraft:debug_all_block_states"),
        Some(WorldPreset::Debug)
    );
    assert!(!WorldPreset::ALL.contains(&WorldPreset::Debug));
    let dir = gen_world("debug-preset");
    write_world_gen_settings(
        &dir,
        7,
        WorldGen {
            preset: WorldPreset::Debug,
            structures: true,
            bonus_chest: false,
        },
    )
    .unwrap();
    let settings = world_gen_settings(&dir).unwrap();
    let generator = settings
        .get("dimensions")
        .and_then(|d| d.get("minecraft:overworld"))
        .and_then(|o| o.get("generator"))
        .unwrap();
    assert_eq!(
        text(generator.get("type")).as_deref(),
        Some("minecraft:debug")
    );
    assert_eq!(WorldGen::read(&dir).unwrap().preset, WorldPreset::Debug);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn world_preset_next_and_prev_cycle_bidirectionally() {
    let first = WorldPreset::Normal;
    assert_eq!(first.next(), WorldPreset::Flat);
    assert_eq!(first.prev(), WorldPreset::SingleBiomeSurface);
    assert_eq!(WorldPreset::SingleBiomeSurface.next(), WorldPreset::Normal);
    for preset in WorldPreset::ALL {
        assert_eq!(preset.next().prev(), preset);
        assert_eq!(preset.prev().next(), preset);
    }
}
/// A region record of the dimension folder `save` at chunk (0, 0), written
/// as an older version left it.
fn write_old_record(save: &SaveDir, folder: &str, tag: Tag) {
    let record = Record::Tag(Arc::new(NamedTag {
        name: "".into(),
        tag,
    }));
    let cache = match Folder::of(folder) {
        Folder::Region => &save.regions,
        Folder::Entities => &save.entity_regions,
        Folder::Poi => &save.poi_regions,
    };
    super::write_region_records(&save.root, cache, folder, None, &[((0, 0), &record)]).unwrap();
}

/// A batch of the synchronous save holding a record the NBT writer refuses: the chunks that
/// were written get their points of interest saved too, the one that was not does not, and the
/// original encoding error is returned.
#[test]
fn a_failed_record_leaves_the_written_chunks_with_their_poi() {
    let dir = std::env::temp_dir().join(format!("horizon-poi-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    let chunk_tag = |(x, z): (i32, i32), extra: Option<Tag>| {
        let mut fields = vec![
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            ("yPos", Tag::Int(0)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List(Vec::new())),
        ];
        fields.extend(extra.map(|deep| ("block_entities", Tag::List(vec![deep]))));
        NamedTag {
            name: "".into(),
            tag: Tag::compound(fields),
        }
    };
    let mut deep = Tag::compound([("bottom", Tag::Int(1))]);
    for _ in 0..Limits::saved().max_depth {
        deep = Tag::compound([("nested", deep)]);
    }
    let (good, bad, other) = ((3, 5), (4, 5), (5, 5));
    let records = [(good, None), (bad, Some(deep)), (other, None)]
        .into_iter()
        .map(|(key, extra)| (key, Record::Tag(Arc::new(chunk_tag(key, extra)))))
        .collect();
    let poi = Record::Tag(Arc::new(NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("Sections", Tag::Compound(Default::default())),
        ]),
    }));
    let error = save
        .queue_with_poi(Folder::Region, records, vec![poi; 3], true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("4,5"), "{error}");
    // Only the failed chunk and its skipped POI remain pending.
    let pending: HashSet<_> = save.pending.lock().unwrap().keys().copied().collect();
    assert_eq!(
        pending,
        HashSet::from([(Folder::Region, bad.0, bad.1), (Folder::Poi, bad.0, bad.1)])
    );
    // A fresh folder reads the disk only: the failed chunk's snapshot stays
    // readable in `save`.
    let on_disk = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
    for (key, written) in [(good, true), (bad, false), (other, true)] {
        assert_eq!(
            on_disk.read_record("region", key.0, key.1).is_some(),
            written
        );
        assert_eq!(on_disk.read_record("poi", key.0, key.1).is_some(), written);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_skipped_poi_snapshot_stays_pending_until_the_pair_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let save = open();
    let record = |value| {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([("version", value)]),
        }))
    };
    let write = |terrain, poi| {
        save.queue_with_poi(
            Folder::Region,
            vec![((3, 5), record(terrain))],
            vec![record(Tag::Int(poi))],
            true,
        )
    };
    let read = |source: &SaveDir, folder| {
        source
            .try_read_record_raw(folder, 3, 5)
            .unwrap()
            .unwrap()
            .tag
            .get("version")
            .unwrap()
            .clone()
    };
    write(Tag::Int(1), 1).unwrap();
    assert!(write(Tag::List(vec![Tag::End]), 2).is_err());
    let disk = open();
    assert_eq!(read(&disk, "region"), Tag::Int(1));
    assert_eq!(read(&disk, "poi"), Tag::Int(1));
    assert_eq!(read(&save, "poi"), Tag::Int(2));
    write(Tag::Int(2), 2).unwrap();
    save.flush_durable().unwrap();
    let disk = open();
    assert_eq!(read(&disk, "region"), Tag::Int(2));
    assert_eq!(read(&disk, "poi"), Tag::Int(2));
}

#[test]
fn older_records_of_a_current_world_upgrade_as_they_are_read() {
    let world = std::env::temp_dir().join(format!("horizon-lazy-dv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let save = SaveDir::new(
        super::dimension_dir(&world, "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    // A 1.20.1 chunk (DataVersion 3465): 1.20.3 renamed its grass to short_grass.
    let section = Tag::compound([
        ("Y", Tag::Byte(-4)),
        (
            "block_states",
            Tag::compound([(
                "palette",
                Tag::List(vec![Tag::compound([("Name", string("minecraft:grass"))])]),
            )]),
        ),
        (
            "biomes",
            Tag::compound([("palette", Tag::List(vec![string("minecraft:plains")]))]),
        ),
    ]);
    write_old_record(
        &save,
        "region",
        Tag::compound([
            ("DataVersion", Tag::Int(3465)),
            ("xPos", Tag::Int(0)),
            ("zPos", Tag::Int(0)),
            ("yPos", Tag::Int(-4)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List(vec![section])),
        ]),
    );
    let chunk = save.raw_chunk(0, 0).expect("the chunk reads");
    assert_eq!(
        number(chunk.tag.get("DataVersion")),
        Some(i64::from(WORLD_DATA_VERSION))
    );
    let Some(Tag::List(sections)) = chunk.tag.get("sections") else {
        panic!("no sections: {:?}", chunk.tag);
    };
    let Some(Tag::List(palette)) = sections[0]
        .get("block_states")
        .and_then(|b| b.get("palette"))
    else {
        panic!("no palette");
    };
    assert_eq!(
        text(palette[0].get("id")).as_deref(),
        Some("minecraft:short_grass")
    );
    // Decoded, it keeps its blocks: read raw, the 26.x decoder finds no `id` in a
    // 1.20 palette (`Name`) and the whole column is air.
    if let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") {
        let root = PathBuf::from(root);
        let assets = crate::assets::Assets::load(&root).expect("assets");
        let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.to_path_buf(),
        ))
        .expect("biomes");
        let grass = assets
            .registry
            .default_state("minecraft:short_grass")
            .unwrap();
        let loaded = save
            .load(0, 0, &assets.registry, &biomes)
            .expect("the chunk loads");
        assert_eq!(loaded.get(3, -60, 7), grass.0);
    }
    // A 1.20.1 item entity: 1.20.5 made its stack `count` (an int) from `Count`.
    write_old_record(
        &save,
        "entities",
        Tag::compound([
            ("DataVersion", Tag::Int(3465)),
            ("Position", Tag::IntArray(vec![0, 0])),
            (
                "Entities",
                Tag::List(vec![Tag::compound([
                    ("id", string("minecraft:item")),
                    (
                        "Item",
                        Tag::compound([("id", string("minecraft:stone")), ("Count", Tag::Byte(3))]),
                    ),
                ])]),
            ),
        ]),
    );
    let entities = save.load_entities(0, 0);
    let item = entities[0].get("Item").expect("the item stack");
    assert_eq!(item.get("count"), Some(&Tag::Int(3)));
    assert!(item.get("Count").is_none());
    let _ = std::fs::remove_dir_all(&world);
}

#[test]
fn old_chunks_are_found_in_the_saved_records_and_old_poi_upgrade() {
    let world = std::env::temp_dir().join(format!("horizon-lazy-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let nether = SaveDir::new(
        super::dimension_dir(&world, "minecraft:the_nether"),
        LevelShape::NETHER,
    );
    // A 1.20.1 Nether chunk: upgraded it has no `blending_data` (only Overworld
    // chunks blend) and the current DataVersion, so only the saved record says
    // it is older than 5122, as `IOWorker.isOldChunk` reads it.
    write_old_record(
        &nether,
        "region",
        Tag::compound([
            ("DataVersion", Tag::Int(3465)),
            ("xPos", Tag::Int(0)),
            ("zPos", Tag::Int(0)),
            ("yPos", Tag::Int(0)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List(Vec::new())),
        ]),
    );
    let upgraded = nether.raw_chunk(0, 0).expect("the chunk reads");
    assert!(upgraded.tag.get("blending_data").is_none());
    assert_ne!(nether.old_chunk_bits(0, 0)[0] & 1, 0);
    // One chunk's record tells the same, without the region's other chunks; a chunk this
    // version saved, and one not saved, are not old.
    let current = Record::Tag(Arc::new(NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("xPos", Tag::Int(1)),
            ("zPos", Tag::Int(0)),
            ("yPos", Tag::Int(0)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List(Vec::new())),
        ]),
    }));
    super::write_region_records(
        &nether.root,
        &nether.regions,
        "region",
        None,
        &[((1, 0), &current)],
    )
    .unwrap();
    assert!(nether.is_old_chunk(0, 0));
    assert!(!nether.is_old_chunk(1, 0));
    assert!(!nether.is_old_chunk(2, 0));
    assert_eq!(nether.old_chunk_bits(0, 0)[0] & 0b110, 0);
    // `IOWorker.isOldChunk`'s cutoff is 5122: a 26.3 chunk (5023) is old under any level.dat.
    for (version, old) in [(5023, true), (5121, true), (5122, false)] {
        write_old_record(
            &nether,
            "region",
            Tag::compound([("DataVersion", Tag::Int(version))]),
        );
        // Opened anew: the level remembers which chunks it found old.
        let reopened = SaveDir::new(nether.root.clone(), LevelShape::NETHER);
        assert_eq!(reopened.is_old_chunk(0, 0), old, "{version}");
    }
    // A POI record of before 1.14.4 (no DataVersion, read as 1945): its
    // sections at the root, which 1946 moved under `Sections`.
    let overworld = SaveDir::new(
        super::dimension_dir(&world, "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    write_old_record(
        &overworld,
        "poi",
        Tag::compound([(
            "0",
            Tag::compound([("Valid", Tag::Byte(1)), ("Records", Tag::List(Vec::new()))]),
        )]),
    );
    let poi = overworld.read_record("poi", 0, 0).expect("the POI reads");
    assert!(poi.tag.get("Sections").and_then(|s| s.get("0")).is_some());
    assert_eq!(
        number(poi.tag.get("DataVersion")),
        Some(i64::from(WORLD_DATA_VERSION))
    );
    let _ = std::fs::remove_dir_all(&world);
}

#[test]
fn a_chunk_from_before_1_18_is_brought_to_the_current_layout() {
    let world = std::env::temp_dir().join(format!("horizon-lazy-117-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let save = SaveDir::new(
        super::dimension_dir(&world, "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    // A 1.17.1 chunk (DataVersion 2730), its fields under `Level`: section 0 all stone.
    let section = Tag::compound([
        ("Y", Tag::Byte(0)),
        (
            "Palette",
            Tag::List(vec![
                Tag::compound([("Name", string("minecraft:air"))]),
                Tag::compound([("Name", string("minecraft:stone"))]),
            ]),
        ),
        (
            "BlockStates",
            Tag::LongArray(vec![0x1111_1111_1111_1111; 256]),
        ),
    ]);
    write_old_record(
        &save,
        "region",
        Tag::compound([
            ("DataVersion", Tag::Int(2730)),
            (
                "Level",
                Tag::compound([
                    ("xPos", Tag::Int(0)),
                    ("zPos", Tag::Int(0)),
                    ("Status", string("full")),
                    ("Biomes", Tag::IntArray(vec![1; 1024])),
                    ("Sections", Tag::List(vec![section])),
                ]),
            ),
        ]),
    );
    let chunk = save.raw_chunk(0, 0).expect("the chunk reads");
    assert!(
        chunk.tag.get("Level").is_none(),
        "still wrapped: {:?}",
        chunk.tag
    );
    assert_eq!(number(chunk.tag.get("xPos")), Some(0));
    // 1.18's height fix: an Overworld chunk older than the new heights blends with them.
    assert!(chunk.tag.get("blending_data").is_some());
    let _ = std::fs::remove_dir_all(&world);
}

/// A chunk last saved by 1.16.5 (DataVersion 2586) keeps its entities in its own
/// `Level.Entities`: the upgrade moves them to `entities` and the load adds them
/// (`SerializableChunkData.postLoadChunk`, `ServerLevel.addLegacyChunkEntities`), so its
/// minecart is in the world (#14424).
#[test]
#[ignore = "daily"]
fn a_chunk_from_before_1_17_loads_the_entities_it_keeps() {
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let world = std::env::temp_dir().join(format!("horizon-lazy-116-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let save = SaveDir::new(
        super::dimension_dir(&world, "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    let section = Tag::compound([
        ("Y", Tag::Byte(0)),
        (
            "Palette",
            Tag::List(vec![
                Tag::compound([("Name", string("minecraft:air"))]),
                Tag::compound([("Name", string("minecraft:stone"))]),
            ]),
        ),
        (
            "BlockStates",
            Tag::LongArray(vec![0x1111_1111_1111_1111; 256]),
        ),
    ]);
    let minecart = Tag::compound([
        ("id", string("minecraft:minecart")),
        (
            "Pos",
            Tag::List([3.5f64, 16.0, 7.5].map(|v| Tag::Double(v.to_bits())).into()),
        ),
        ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
    ]);
    write_old_record(
        &save,
        "region",
        Tag::compound([
            ("DataVersion", Tag::Int(2586)),
            (
                "Level",
                Tag::compound([
                    ("xPos", Tag::Int(0)),
                    ("zPos", Tag::Int(0)),
                    ("Status", string("full")),
                    ("Biomes", Tag::IntArray(vec![1; 1024])),
                    ("Sections", Tag::List(vec![section])),
                    ("Entities", Tag::List(vec![minecart])),
                ]),
            ),
        ]),
    );
    let id = |e: &Tag| text(e.get("id"));
    let chunk = save
        .load(0, 0, &assets.registry, &biomes)
        .expect("the chunk loads");
    let ids: Vec<_> = chunk.entities.iter().map(id).collect();
    assert_eq!(ids, [Some("minecraft:minecart".to_owned())]);
    // There is no `entities/` record for it: these are all it has.
    assert!(save.load_entities(0, 0).is_empty());
    // A damaged separate record must not displace the inline minecart at admission.
    write_old_record(
        &save,
        "entities",
        Tag::compound([("DataVersion", Tag::Int(WORLD_DATA_VERSION))]),
    );
    let save = Arc::new(save);
    let mut chunk = chunk;
    save.read_chunk_entities(&mut chunk);
    assert!(chunk.entity_read == crate::chunk::EntityRead::Damaged);
    super::backend_tests::streaming(save.clone()).save_finished(chunk);
    save.flush().unwrap();
    let reopened = SaveDir::new(save.root.clone(), LevelShape::OVERWORLD);
    assert_eq!(
        reopened
            .try_load_entities(0, 0)
            .unwrap()
            .iter()
            .map(id)
            .collect::<Vec<_>>(),
        ids
    );
    let _ = std::fs::remove_dir_all(&world);
}

/// A chunk as Bobby leaves it on disk, its palettes in both shapes: a
/// list of names, and compounds where a name without properties is
/// wrapped as `{"": name}` (a mixed list), read back summarized by far
/// terrain and kept in its own folder.
#[test]
fn far_terrain_reads_and_keeps_bobby_chunks() {
    use crate::server_terrain::{Bobby, DecodeChunk, ServerTerrain};
    let Some(root) = std::env::var_os("HORIZON_TEST_RESOURCES") else {
        return;
    };
    let root = PathBuf::from(root);
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.to_path_buf(),
        ))
        .expect("biomes"),
    );
    let facts = crate::blocks::BlockFacts::load(&root, &assets.registry).expect("facts");
    let dir = std::env::temp_dir().join(format!("horizon-bobby-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let (own, bobby) = (dir.join("own"), dir.join("bobby"));
    fs::create_dir_all(&bobby).unwrap();
    let name = |s: &str| Tag::String(s.into());
    let biome = Tag::compound([("palette", Tag::List(vec![name("minecraft:plains")]))]);
    let section = |y: i8, states: Tag| {
        Tag::compound([
            ("Y", Tag::Byte(y)),
            ("block_states", states),
            ("biomes", biome.clone()),
            ("SkyLight", Tag::ByteArray(vec![0xff; 2048])),
        ])
    };
    // y 48..64 stone; y 64 an upright oak log, air above.
    let stone = Tag::compound([("palette", Tag::List(vec![name("minecraft:stone")]))]);
    let log = Tag::compound([
        ("id", name("minecraft:oak_log")),
        ("properties", Tag::compound([("axis", name("y"))])),
    ]);
    let mut data = vec![0i64; 256];
    data[..16].fill(0x1111_1111_1111_1111);
    let logs = Tag::compound([
        ("palette", Tag::List(vec![name("minecraft:air"), log])),
        ("data", Tag::LongArray(data)),
    ]);
    let chunk = |version: i32| NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("isLightOn", Tag::Byte(1)),
            ("Status", name("full")),
            ("zPos", Tag::Int(5)),
            ("block_entities", Tag::List(Vec::new())),
            ("yPos", Tag::Int(-4)),
            ("DataVersion", Tag::Int(version)),
            ("xPos", Tag::Int(-2)),
            (
                "sections",
                Tag::List(vec![section(3, stone.clone()), section(4, logs.clone())]),
            ),
            ("age", Tag::Long(1_793_576_311_368)),
        ]),
    };
    let region = bobby.join("r.-1.0.mca");
    let mut file = RegionFile::open_writable(&region, true).unwrap();
    let record = ChunkRecord::from_nbt(
        &chunk(WORLD_DATA_VERSION),
        Compression::Zlib,
        0,
        Limits::default(),
    );
    file.write(ChunkPos::new(-2, 5), &record.unwrap()).unwrap();
    let record = ChunkRecord::from_nbt(
        &chunk(WORLD_DATA_VERSION - 1),
        Compression::Zlib,
        0,
        Limits::default(),
    );
    file.write(ChunkPos::new(-1, 5), &record.unwrap()).unwrap();
    drop(file);
    let before = fs::read(&region).unwrap();
    let registry = &assets.registry;
    let decode: DecodeChunk = {
        let registry = registry.clone();
        Box::new(move |root| decode_lit(root, &registry, &biomes, ColumnLayout::VANILLA, true))
    };
    let terrain = ServerTerrain::with_bobby(own.clone(), Some(Bobby::new(bobby, decode, &facts)));
    let mut upright = registry
        .state(registry.default_state("minecraft:oak_log").unwrap())
        .unwrap()
        .clone();
    upright.properties.insert("axis".into(), "y".into());
    let upright = registry.id(&upright).unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    let columns = terrain.chunk(-2, 5).expect("Bobby's chunk");
    for column in columns.iter() {
        let surface = column.surface.expect("a surface");
        assert_eq!((surface.height, surface.state), (65, upright));
        assert!(
            column
                .spans
                .as_slice()
                .iter()
                .any(|span| span.state == stone)
        );
    }
    // Another game version's chunk is none.
    assert_eq!(terrain.chunk(-1, 5), None);
    drop(terrain);
    assert_eq!(
        fs::read(&region).unwrap(),
        before,
        "Bobby's folder is only read"
    );
    assert_eq!(ServerTerrain::new(own).chunk(-2, 5), Some(columns));
    let _ = fs::remove_dir_all(&dir);
}
/// A cache Bobby really wrote (`HORIZON_TEST_BOBBY`, its `.bobby`: the
/// fork's bobby-observe run, three local servers): found as the client
/// would find it, and every chunk of its Overworld folders decodes.
#[test]
fn far_terrain_reads_a_real_bobby_cache() {
    use crate::server_terrain::{Bobby, DecodeChunk, ServerTerrain, bobby_level_dir};
    let (Some(resources), Some(cache)) = (
        std::env::var_os("HORIZON_TEST_RESOURCES"),
        std::env::var_os("HORIZON_TEST_BOBBY"),
    ) else {
        return;
    };
    let resources = PathBuf::from(resources);
    let cache = PathBuf::from(cache);
    let assets = crate::assets::Assets::load(&resources).expect("assets");
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            resources.to_path_buf(),
        ))
        .expect("biomes"),
    );
    let facts = crate::blocks::BlockFacts::load(&resources, &assets.registry).expect("facts");
    let levels = [
        ("127.0.0.1", -9030034075591913594),
        ("127.0.0.1", 4696776658964135993),
        ("localhost:25566", -7181178862026813658),
    ];
    for (address, seed) in levels {
        let dir = bobby_level_dir(&cache, address, seed, "minecraft:overworld")
            .unwrap_or_else(|| panic!("{address} {seed}: no folder"));
        let mut chunks = Vec::new();
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "mca") {
                let file = RegionFile::open(entry.path()).unwrap();
                chunks.extend(file.chunks().map(|(pos, _)| pos));
            }
        }
        assert!(
            chunks.len() > 100,
            "{address} {seed}: {} chunks",
            chunks.len()
        );
        let own =
            std::env::temp_dir().join(format!("horizon-real-bobby-{seed}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&own);
        let biomes = biomes.clone();
        let registry = assets.registry.clone();
        let decode: DecodeChunk =
            Box::new(move |root| decode_lit(root, &registry, &biomes, ColumnLayout::VANILLA, true));
        let terrain = ServerTerrain::with_bobby(own.clone(), Some(Bobby::new(dir, decode, &facts)));
        let read = chunks
            .iter()
            .filter(|pos| {
                terrain
                    .chunk(pos.x, pos.z)
                    .is_some_and(|columns| columns.iter().all(|c| c.surface.is_some()))
            })
            .count();
        assert_eq!(
            read,
            chunks.len(),
            "{address} {seed}: chunks read with a surface"
        );
        let _ = fs::remove_dir_all(&own);
    }
}

/// A world whose one pack `broken` carries `dimension_json` as its
/// `minecraft:broken` stem, under the given saved pack selection.
fn optimize_fixture(
    enabled: &[&str],
    disabled: &[&str],
    dimension_json: &str,
) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    let ids = |v: &[&str]| {
        Tag::List(
            v.iter()
                .map(|s| Tag::String((*s).into()))
                .collect::<Vec<_>>(),
        )
    };
    super::write_dat(
        &world.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("W".into())),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("WorldGenSettings", Tag::compound([("seed", Tag::Long(1))])),
                (
                    "DataPacks",
                    Tag::compound([("Enabled", ids(enabled)), ("Disabled", ids(disabled))]),
                ),
            ]),
        )]),
    )
    .unwrap();
    let pack = world.join("datapacks/broken");
    std::fs::create_dir_all(pack.join("data/minecraft/dimension")).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        format!(
            r#"{{"pack":{{"pack_format":{},"description":"broken"}}}}"#,
            horizon_core::version::DATA_PACK_FORMAT.0
        ),
    )
    .unwrap();
    std::fs::write(
        pack.join("data/minecraft/dimension/broken.json"),
        dimension_json,
    )
    .unwrap();
    (dir, world)
}

#[test]
fn optimize_load_rejects_a_broken_enabled_dimension_stem() {
    let (_dir, world) = optimize_fixture(&["file/broken"], &[], "{ not json");
    let resources = tempfile::tempdir().unwrap();
    let why = super::optimize_datapack_load(&world, resources.path()).unwrap_err();
    assert!(why.contains("file/broken"), "{why}");
    assert!(why.contains("broken.json"), "{why}");
}

#[test]
fn optimize_load_ignores_a_broken_disabled_dimension_stem() {
    let (_dir, world) = optimize_fixture(&[], &["file/broken"], "{ not json");
    let resources = tempfile::tempdir().unwrap();
    assert!(super::optimize_datapack_load(&world, resources.path()).is_ok());
}

#[test]
fn optimize_load_accepts_a_sound_enabled_dimension_stem() {
    let (_dir, world) = optimize_fixture(
        &["file/broken"],
        &[],
        r#"{"generator":{"type":"minecraft:debug"}}"#,
    );
    let resources = tempfile::tempdir().unwrap();
    assert!(super::optimize_datapack_load(&world, resources.path()).is_ok());
}

/// A world whose packs `aaa` (a sound `minecraft:shared` stem) and `bbb` (the
/// same stem, broken) are selected in the given order.
fn optimize_two_pack_fixture(enabled: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    super::write_dat(
        &world.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("W".into())),
                ("version", Tag::Int(19133)),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("WorldGenSettings", Tag::compound([("seed", Tag::Long(1))])),
                (
                    "DataPacks",
                    Tag::compound([
                        (
                            "Enabled",
                            Tag::List(
                                enabled
                                    .iter()
                                    .map(|s| Tag::String((*s).into()))
                                    .collect::<Vec<_>>(),
                            ),
                        ),
                        ("Disabled", Tag::List(Vec::new())),
                    ]),
                ),
            ]),
        )]),
    )
    .unwrap();
    for (name, stem) in [
        ("aaa", r#"{"generator":{"type":"minecraft:debug"}}"#),
        ("bbb", "{ not json"),
    ] {
        let pack = world.join(format!("datapacks/{name}"));
        std::fs::create_dir_all(pack.join("data/minecraft/dimension")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            format!(
                r#"{{"pack":{{"pack_format":{},"description":"{name}"}}}}"#,
                horizon_core::version::DATA_PACK_FORMAT.0
            ),
        )
        .unwrap();
        std::fs::write(pack.join("data/minecraft/dimension/shared.json"), stem).unwrap();
    }
    (dir, world)
}

#[test]
fn optimize_load_takes_the_later_selected_packs_stem_as_topmost() {
    let resources = tempfile::tempdir().unwrap();
    // `bbb` selected below `aaa`: `aaa`'s sound stem is topmost, the broken one below it never loads.
    let (_dir, world) = optimize_two_pack_fixture(&["file/bbb", "file/aaa"]);
    assert!(super::optimize_datapack_load(&world, resources.path()).is_ok());
    // `aaa` selected below `bbb`: `bbb`'s broken stem is topmost and refuses.
    let (_dir, world) = optimize_two_pack_fixture(&["file/aaa", "file/bbb"]);
    assert!(super::optimize_datapack_load(&world, resources.path()).is_err());
}

/// A world whose pack `aaa` carries a broken `minecraft:shared` stem and
/// whose pack `bbb` has no stem but a `filter.block` that hides every file
/// of the packs below it, selected in the given order.
fn optimize_filter_fixture(enabled: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path().join("world");
    super::write_dat(
        &world.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("LevelName", Tag::String("W".into())),
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("WorldGenSettings", Tag::compound([("seed", Tag::Long(1))])),
                (
                    "DataPacks",
                    Tag::compound([
                        (
                            "Enabled",
                            Tag::List(
                                enabled
                                    .iter()
                                    .map(|s| Tag::String((*s).into()))
                                    .collect::<Vec<_>>(),
                            ),
                        ),
                        ("Disabled", Tag::List(Vec::new())),
                    ]),
                ),
            ]),
        )]),
    )
    .unwrap();
    let aaa = world.join("datapacks/aaa");
    std::fs::create_dir_all(aaa.join("data/minecraft/dimension")).unwrap();
    std::fs::write(
        aaa.join("pack.mcmeta"),
        format!(
            r#"{{"pack":{{"pack_format":{},"description":"aaa"}}}}"#,
            horizon_core::version::DATA_PACK_FORMAT.0
        ),
    )
    .unwrap();
    std::fs::write(
        aaa.join("data/minecraft/dimension/shared.json"),
        "{ not json",
    )
    .unwrap();
    let bbb = world.join("datapacks/bbb");
    std::fs::create_dir_all(&bbb).unwrap();
    std::fs::write(
        bbb.join("pack.mcmeta"),
        format!(
            r#"{{"pack":{{"pack_format":{},"description":"bbb"}},"filter":{{"block":[{{}}]}}}}"#,
            horizon_core::version::DATA_PACK_FORMAT.0
        ),
    )
    .unwrap();
    (dir, world)
}

#[test]
fn optimize_load_ignores_a_broken_stem_hidden_by_a_higher_packs_filter() {
    let resources = tempfile::tempdir().unwrap();
    // `bbb` above `aaa`: its filter hides `aaa`'s broken stem, and it has none of its own.
    let (_dir, world) = optimize_filter_fixture(&["file/aaa", "file/bbb"]);
    assert!(super::optimize_datapack_load(&world, resources.path()).is_ok());
    // `aaa` above `bbb`: the filter hides only packs below it, so the broken stem loads and refuses.
    let (_dir, world) = optimize_filter_fixture(&["file/bbb", "file/aaa"]);
    assert!(super::optimize_datapack_load(&world, resources.path()).is_err());
}

/// A 1.20.2 player file (DataVersion 3578): 5 diamonds and a diamond sword with 5 damage, as
/// `Count` and `tag.Damage`, the format before item components.
const PLAYER_1_20_2: &str = "{DataVersion: 3578, Pos: [0.5d, 64.0d, 0.5d], Inventory: [\
     {Slot: 0b, id: \"minecraft:diamond\", Count: 5b}, \
     {Slot: 1b, id: \"minecraft:diamond_sword\", Count: 1b, tag: {Damage: 5}}]}";

/// #20903 `PlayerDataStorage.load`: the owner's player file, older than a current level.dat,
/// is upgraded as the world opens, so its stacks keep their counts and damage.
#[test]
fn the_owners_older_player_file_is_upgraded_as_it_is_read() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let uuid = [0, 0, 0, 5];
    super::write_dat(
        &dir.join("level.dat"),
        Tag::compound([(
            "Data",
            Tag::compound([
                ("DataVersion", Tag::Int(super::WORLD_DATA_VERSION)),
                ("version", Tag::Int(19133)),
                ("singleplayer_uuid", Tag::IntArray(uuid.to_vec())),
            ]),
        )]),
    )
    .unwrap();
    let player = horizon_core::nbt::parse_snbt(PLAYER_1_20_2).unwrap().0;
    let file = dir
        .join("players/data")
        .join(format!("{}.dat", super::uuid_text(uuid)));
    super::write_dat(&file, player).unwrap();
    let level = super::Level::read_summary(&dir).unwrap();
    assert!(level.singleplayer_file);
    assert_eq!(
        level.inventory,
        vec![
            (0, "minecraft:diamond".to_owned(), 5, 0),
            (1, "minecraft:diamond_sword".to_owned(), 1, 5),
        ]
    );
}

/// #20903 `SavedDataStorage.readTagFromDisk`: a map saved by 1.20.2 (DataVersion 3578) in a world
/// whose level.dat is current is upgraded as it is read: its banner's `Pos` compound is 26.3's
/// `pos` int array, `Color` is `color`. A file of Horizon's own is read as it is, a file already
/// at the current DataVersion is left as it is even for a known type, and command storage in a
/// namespace named `data` still resolves to its type.
#[test]
fn an_older_saved_data_file_is_upgraded_as_it_is_read() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let map = dir.join("data/minecraft/maps/0.dat");
    let old = horizon_core::nbt::parse_snbt(
        "{DataVersion: 3578, data: {banners: [{Pos: {X: 1, Y: 64, Z: -3}, Color: \"red\"}]}}",
    )
    .unwrap()
    .0;
    super::write_dat(&map, old.clone()).unwrap();
    let read = super::read_saved_dat(&map).unwrap();
    let banners = read.get("data").and_then(|d| d.get("banners"));
    let Some(Tag::List(banners)) = banners else {
        panic!("no banners: {read:?}");
    };
    assert_eq!(banners[0].get("pos"), Some(&Tag::IntArray(vec![1, 64, -3])));
    assert_eq!(banners[0].get("Pos"), None);
    assert!(banners[0].get("color").is_some());
    let own = dir.join("data/horizon/attachments.dat");
    super::write_dat(&own, old.clone()).unwrap();
    assert_eq!(super::read_saved_dat(&own), Some(old.clone()));
    // Already current: the version gate leaves a known type's file as it is,
    // old field names and all.
    let mut current = old.clone();
    super::put(
        &mut current,
        "DataVersion",
        Tag::Int(super::WORLD_DATA_VERSION),
    );
    let current_file = dir.join("data/minecraft/maps/1.dat");
    super::write_dat(&current_file, current.clone()).unwrap();
    assert_eq!(super::read_saved_dat(&current_file), Some(current));
    // A namespace named `data`: the type resolves below the first `data`
    // folder, so the file is stamped current on the upgrade path.
    let storage = dir.join("data/data/command_storage.dat");
    super::write_dat(&storage, old.clone()).unwrap();
    assert_eq!(
        super::read_saved_dat(&storage).and_then(|t| t.get("DataVersion").cloned()),
        Some(Tag::Int(super::WORLD_DATA_VERSION))
    );
}

/// An upgrade whose fix fails leaves the tag as it was read (and logs it):
/// the fallback `read_player_dat`/`read_saved_dat` read the file as saved.
#[test]
fn a_failed_upgrade_leaves_the_tag_as_read() {
    let mut tag = Tag::compound([("DataVersion", Tag::Int(1))]);
    let before = tag.clone();
    super::upgrade_tag(&mut tag, -1, "player file", |_| panic!("fix failed"));
    assert_eq!(tag, before);
}

#[test]
fn an_empty_entity_save_erases_only_records_a_read_or_save_put_there() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    // Nothing was ever written for (0, 0): the empty batch changes nothing, and no region
    // file is made for it.
    save.save_entities(vec![((0, 0), vec![])]).unwrap();
    save.flush().unwrap();
    assert!(!save.region_path("entities", 0, 0).exists());
    // A record saved for (1, 0), read back by another folder, is erased by a later empty
    // save of the folder that read it.
    let entity = Tag::compound([("version", Tag::Int(1))]);
    save.save_entities(vec![((1, 0), vec![entity.clone()])])
        .unwrap();
    save.flush().unwrap();
    let reopened = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
    assert_eq!(reopened.load_entities(1, 0), vec![entity]);
    reopened.save_entities(vec![((1, 0), vec![])]).unwrap();
    reopened.flush().unwrap();
    assert!(
        SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD)
            .load_entities(1, 0)
            .is_empty()
    );
}

#[test]
fn queued_world_metadata_writes_land_in_order_and_flush() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("level.dat");
    let tag = |n| Tag::compound([("n", Tag::Int(n))]);
    let dat = |n| LevelDat {
        path: path.clone(),
        tag: tag(n),
        atomic: false,
        remove_after_write: None,
        set_on_failure: None,
    };
    let mut writes = DatWrites::default();
    writes.write(dat(1)).unwrap();
    writes.write(dat(2)).unwrap();
    writes.flush().unwrap();
    assert_eq!(super::read_dat(&path), Some(tag(2)));
}

#[test]
fn a_durable_metadata_file_replaces_the_old_one_and_tells_when_it_could_not() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arrivals.dat");
    let failed = Arc::new(AtomicBool::new(false));
    let tag = |n| Tag::compound([("n", Tag::Int(n))]);
    let dat = |n| LevelDat::durable(path.clone(), tag(n)).set_on_failure(Arc::clone(&failed));
    let mut writes = DatWrites::default();
    for n in 1..=2 {
        writes.write(dat(n)).unwrap();
        writes.flush().unwrap();
        assert_eq!(super::read_dat(&path), Some(tag(n)));
    }
    let blocker = dir.path().join("arrivals.dat_new");
    std::fs::create_dir(&blocker).unwrap();
    writes.write(dat(3)).unwrap();
    // Only replacing this file recovers its failure, not another file's success.
    let other = LevelDat::durable(dir.path().join("level.dat"), tag(0));
    writes.write(other).unwrap();
    assert!(
        writes
            .flush()
            .unwrap_err()
            .to_string()
            .contains("arrivals.dat")
    );
    assert!(failed.load(Ordering::Acquire));
    assert_eq!(super::read_dat(&path), Some(tag(2)));
    std::fs::remove_dir(blocker).unwrap();
    writes.write(dat(4)).unwrap();
    writes.flush().unwrap();
    assert_eq!(super::read_dat(&path), Some(tag(4)));
}

#[test]
fn interrupted_metadata_requires_replacement_of_each_unreported_path() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let level = dir.path().join("level.dat");
    let arrivals = dir.path().join("arrivals.dat");
    let failed = Arc::new(AtomicBool::new(false));
    let dat = |path: &Path| LevelDat::durable(path.to_owned(), Tag::compound([("n", Tag::Int(1))]));
    let (send, receive) = mpsc::channel::<LevelDat>();
    let (results, done) = mpsc::channel();
    // Exit without returning the queued results, like a stopped worker.
    let thread = std::thread::spawn(move || {
        let _level = receive.recv().unwrap();
        let _arrivals = receive.recv().unwrap();
        // A retry after flush wakes must find the worker's input closed too.
        drop(receive);
        drop(results);
    });
    let mut writes = DatWrites {
        writer: Some(DatWriter { send, done, thread }),
        pending: Default::default(),
        errors: Default::default(),
    };
    writes.write(dat(&level)).unwrap();
    writes
        .write(dat(&arrivals).set_on_failure(failed.clone()))
        .unwrap();
    assert!(writes.flush().is_err());
    assert!(failed.load(Ordering::Acquire));
    writes.write(dat(&level)).unwrap();
    assert!(
        writes
            .flush()
            .unwrap_err()
            .to_string()
            .contains("arrivals.dat")
    );
    assert!(read_dat(&level).is_some());
    writes.write(dat(&arrivals)).unwrap();
    writes.flush().unwrap();
    assert!(read_dat(&level).is_some() && read_dat(&arrivals).is_some());
}

#[test]
fn failed_world_metadata_write_stays_failed_until_a_later_write_succeeds() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("level.dat");
    let blocker = dir.path().join("level.dat_new");
    std::fs::create_dir(&blocker).unwrap();
    let tag = |n| Tag::compound([("n", Tag::Int(n))]);
    let dat = |n| LevelDat {
        path: path.clone(),
        tag: tag(n),
        atomic: false,
        remove_after_write: None,
        set_on_failure: None,
    };
    let mut writes = DatWrites::default();
    writes.write(dat(1)).unwrap();
    assert!(writes.flush().is_err());
    // Polling again must keep reporting the failure rather than succeeding as idle.
    assert!(writes.writes_finished().is_err());
    assert!(writes.writes_finished().is_err());
    assert!(writes.flush().is_err());

    std::fs::remove_dir(&blocker).unwrap();
    writes.write(dat(2)).unwrap();
    writes.flush().unwrap();
    assert!(writes.writes_finished().unwrap());
    assert_eq!(super::read_dat(&path), Some(tag(2)));
}

#[test]
fn level_dat_remove_after_write_keeps_legacy_file_on_failure_and_drops_on_success() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("level.dat");
    let legacy = dir.path().join("datapacks.json");
    std::fs::write(&legacy, b"{\"enabled\":[\"vanilla\"]}").unwrap();
    let blocker = dir.path().join("level.dat_new");
    std::fs::create_dir(&blocker).unwrap();
    let dat = |n| {
        LevelDat {
            path: path.clone(),
            tag: Tag::compound([("n", Tag::Int(n))]),
            atomic: false,
            remove_after_write: None,
            set_on_failure: None,
        }
        .remove_after_write(legacy.clone())
    };

    let mut writes = DatWrites::default();
    writes.write(dat(1)).unwrap();
    assert!(writes.flush().is_err());
    assert!(
        legacy.exists(),
        "legacy pack selection must stay on disk when the queued level.dat write fails"
    );

    std::fs::remove_dir(&blocker).unwrap();
    writes.write(dat(2)).unwrap();
    writes.flush().unwrap();
    assert!(
        !legacy.exists(),
        "legacy pack selection must be removed once the queued level.dat write succeeds"
    );
    assert_eq!(
        super::read_dat(&path),
        Some(Tag::compound([("n", Tag::Int(2))]))
    );
}

#[test]
fn failed_entity_erase_stays_eligible_for_retry_until_persisted() {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FailFirstDeleteBackend {
        fail_delete: AtomicBool,
        delete_attempts: AtomicUsize,
        stored: Mutex<HashMap<(i32, i32), NamedTag>>,
    }
    impl Backend for FailFirstDeleteBackend {
        fn load_chunk(
            &self,
            _x: i32,
            _z: i32,
            _context: &BackendContext<'_>,
        ) -> Result<Option<BackendChunk>> {
            Ok(None)
        }
        fn read_tag(&self, folder: &str, x: i32, z: i32) -> Result<Option<NamedTag>> {
            if folder != "entities" {
                return Ok(None);
            }
            Ok(self.stored.lock().unwrap().get(&(x, z)).cloned())
        }
        fn write_batch(
            &self,
            folder: &str,
            records: &[((i32, i32), BackendRecord<'_>)],
            _reject: &mut dyn FnMut((i32, i32), &std::io::Error),
        ) -> Result<()> {
            if folder != "entities" {
                return Ok(());
            }
            let has_delete = records
                .iter()
                .any(|(_, r)| matches!(r, BackendRecord::Delete));
            if has_delete {
                self.delete_attempts.fetch_add(1, Ordering::SeqCst);
                if self.fail_delete.swap(false, Ordering::SeqCst) {
                    return Err("injected entity delete failure".into());
                }
            }
            let mut stored = self.stored.lock().unwrap();
            for (key, record) in records {
                match record {
                    BackendRecord::Tag(tag) => {
                        stored.insert(*key, (*tag).clone());
                    }
                    BackendRecord::Delete => {
                        stored.remove(key);
                    }
                    BackendRecord::Chunk(..) => {}
                }
            }
            Ok(())
        }
        fn region_chunks(&self, _rx: i32, _rz: i32) -> Result<Vec<(i32, i32)>> {
            Ok(Vec::new())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(FailFirstDeleteBackend {
        fail_delete: AtomicBool::new(true),
        delete_attempts: AtomicUsize::new(0),
        stored: Mutex::new(HashMap::new()),
    });
    let save = SaveDir::with_backend(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
        backend.clone(),
    );
    let entity = Tag::compound([("id", Tag::String("minecraft:pig".into()))]);
    save.save_entities(vec![((1, 0), vec![entity.clone()])])
        .unwrap();
    assert!(backend.stored.lock().unwrap().contains_key(&(1, 0)));

    // First empty save fails to erase on disk: the record stays in the backend and the chunk
    // must remain eligible for a subsequent erase retry.
    assert!(save.save_entities(vec![((1, 0), vec![])]).is_err());
    assert_eq!(backend.delete_attempts.load(Ordering::SeqCst), 1);
    assert!(backend.stored.lock().unwrap().contains_key(&(1, 0)));

    // Second empty save retries the erase (flush still reports the latched earlier error,
    // which is SaveDir's invariant) and removes the stored record from disk.
    let _ = save.save_entities(vec![((1, 0), vec![])]);
    assert_eq!(backend.delete_attempts.load(Ordering::SeqCst), 2);
    assert!(!backend.stored.lock().unwrap().contains_key(&(1, 0)));

    // Once the delete persisted, a third empty save skips the chunk without issuing another delete.
    let _ = save.save_entities(vec![((1, 0), vec![])]);
    assert_eq!(backend.delete_attempts.load(Ordering::SeqCst), 2);
}

/// A failed read protects just that column. The next load can use a repaired record.
#[test]
fn try_load_entities_distinguishes_missing_from_read_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);

    // Absent chunk in a separate region file returns Ok(empty).
    assert!(save.try_load_entities(32, 0).unwrap().is_empty());

    // Write an entity region file for chunk (0, 0) before reading r.0.0.mca: valid
    // location header pointing to sector 2 with a compression type this version does not know.
    let entities_dir = tmp.path().join("entities");
    std::fs::create_dir_all(&entities_dir).unwrap();
    let region_path = entities_dir.join("r.0.0.mca");
    let mut unknown = vec![0u8; 3 * 4096];
    // Chunk (0, 0) at offset 2 sectors, length 1 sector.
    unknown[0..4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
    // Sector 2: length 16 bytes, compression type 127.
    let s2 = 2 * 4096;
    unknown[s2..s2 + 4].copy_from_slice(&16u32.to_be_bytes());
    unknown[s2 + 4] = 127;
    unknown[s2 + 5..s2 + 20].fill(0xFF);
    std::fs::write(&region_path, &unknown).unwrap();

    assert!(
        save.try_load_entities(0, 0).is_err(),
        "an entity record of unknown compression must return Err, not Ok(empty)"
    );
    // Writing an empty list must not clobber the protected record.
    let save = Arc::new(save);
    let mut chunk = Chunk::empty(0, 0);
    save.read_chunk_entities(&mut chunk);
    super::backend_tests::streaming(save.clone()).save_finished(chunk);
    save.flush().unwrap();
    assert_eq!(std::fs::read(&region_path).unwrap(), unknown);

    // Once the file is removed and its cached handle evicted, a fresh read succeeds
    // and its own snapshot can be written.
    std::fs::remove_file(&region_path).unwrap();
    save.entity_regions.lock().unwrap().regions.clear();
    assert!(save.try_load_entities(0, 0).unwrap().is_empty());
    let cow = Tag::compound([
        ("id", Tag::String("minecraft:cow".into())),
        ("UUID", Tag::IntArray(vec![7, 7, 7, 7])),
    ]);
    save.save_entities(vec![((0, 0), vec![cow.clone()])])
        .unwrap();
    assert_eq!(save.try_load_entities(0, 0).unwrap(), vec![cow]);
}

/// A record from before effect modifiers were saved needs the +4 of
/// Absorption I. On a current record, the attributes alone supply the bonus.
#[test]
fn max_absorption_only_repairs_the_missing_modifier_in_legacy_records() {
    use crate::{
        entity_nbt,
        mobs::{armor, sensor_scan_tests},
    };
    use horizon_world::attributes::entity::Catalog;

    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let name = "minecraft:max_absorption";
    let catalog = Arc::new(Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [
            {"id":name, "default":bits(0.0), "min":bits(0.0), "max":bits(2048.0), "syncable":true}
        ],
        "entities":{"minecraft:cow":{(name):bits(0.0)}}
    })).unwrap());
    let mut cow = sensor_scan_tests::kind();
    let attributes = Arc::make_mut(&mut Arc::make_mut(&mut cow).attributes);
    attributes.insert(name.to_owned(), 0.0);
    attributes.insert("minecraft:movement_speed".to_owned(), 0.2);
    let types = [(cow.id.clone(), cow)].into_iter().collect();
    let read = |record: Tag| {
        let mut tag = record_entities(&record).unwrap().remove(0);
        let mut mob = entity_nbt::mob_from_nbt(&tag, &types, 1, None).unwrap();
        armor::load(&mut mob, &catalog, &mut tag);
        mob
    };
    for (version, explicit, expected) in [
        (None, false, 6.0),
        (Some(1), false, 6.0),
        (Some(2), false, 2.0),
        (Some(3), false, 2.0),
        (None, true, 9.0),
        (Some(1), true, 9.0),
        (Some(2), true, 9.0),
        (Some(3), true, 9.0),
    ] {
        let extra = if explicit {
            r#",modifiers:[{id:"minecraft:effect.absorption",amount:7d,operation:"add_value"}]"#
        } else {
            ""
        };
        let snbt = format!(
            r#"{{id:"minecraft:cow",Pos:[1d,80d,1d],
            active_effects:[{{id:"minecraft:absorption",duration:600}},{{id:"minecraft:speed",duration:600}}],
            attributes:[{{id:"minecraft:max_absorption",base:2d{extra}}}]}}"#
        );
        let tag = horizon_core::nbt::parse_snbt(&snbt).unwrap().0;
        let mut record = entity_record((0, 0), vec![tag]).tag;
        let Tag::Compound(root) = &mut record else {
            unreachable!()
        };
        if let Some(version) = version {
            root.insert(EFFECT_MODIFIERS_SAVED.into(), Tag::Byte(version));
        } else {
            root.remove(&EFFECT_MODIFIERS_SAVED.into()).unwrap();
        }
        let mob = read(record);
        assert_eq!(mob.movement_speed() > 0.2, version.is_none());
        assert_eq!(armor::max_absorption(&mob), expected);
        let saved = entity_nbt::mob_to_nbt(&mob, [0; 4], None, None, |_| None);
        let mut reopened = read(entity_record((0, 0), vec![saved]).tag);
        assert_eq!(armor::max_absorption(&reopened), expected);
        reopened.retain_effects(|_| false);
        assert_eq!(armor::max_absorption(&reopened), 2.0);
    }
}

/// Only a record that an earlier build wrote marks its mobs' effects for the load to repair.
#[test]
fn effects_are_marked_in_an_entity_record_an_earlier_build_wrote() {
    let tmp = tempfile::tempdir().unwrap();
    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let pig = || {
        Tag::compound([
            ("id", string("minecraft:pig")),
            ("active_effects", Tag::List(Vec::new())),
        ])
    };
    let ridden = Tag::compound([
        ("id", string("mymod:boat")),
        ("Passengers", Tag::List(vec![pig()])),
        ("HorizonMobPassengers", Tag::List(vec![pig()])),
    ]);
    save.save_entities(vec![((0, 0), vec![ridden.clone()])])
        .unwrap();
    assert_eq!(save.load_entities(0, 0), vec![ridden.clone()]);

    let mut old = save.read_record("entities", 0, 0).unwrap();
    let Tag::Compound(root) = &mut old.tag else {
        panic!("no record");
    };
    root.remove(&EFFECT_MODIFIERS_SAVED.into()).unwrap();
    save.write_records_fenced(
        "entities",
        vec![((1, 0), Some(old))],
        writes::Wait::All,
        None,
    )
    .unwrap();
    let mut marked = pig();
    let Tag::Compound(map) = &mut marked else {
        unreachable!();
    };
    map.insert(
        crate::entity_nbt::EFFECTS_WITHOUT_MODIFIERS.into(),
        Tag::Byte(1),
    );
    let expected = Tag::compound([
        ("id", string("mymod:boat")),
        ("Passengers", Tag::List(vec![marked.clone()])),
        ("HorizonMobPassengers", Tag::List(vec![marked])),
    ]);
    assert_eq!(save.load_entities(1, 0), vec![expected]);
}

#[test]
fn a_save_folder_is_settled_again_once_a_failed_write_has_been_made_good() {
    let tmp = tempfile::tempdir().unwrap();
    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let cow = || vec![Tag::compound([("id", Tag::String("minecraft:cow".into()))])];
    // A folder where the region file belongs.
    let in_the_way = tmp.path().join("entities/r.0.0.mca");
    std::fs::create_dir_all(&in_the_way).unwrap();
    save.save_entities_later(vec![((0, 0), cow())]).unwrap();
    save.flush().unwrap_err();
    assert!(!save.settled());
    std::fs::remove_dir(&in_the_way).unwrap();
    save.save_entities_later(vec![((1, 0), cow())]).unwrap();
    let _ = save.flush();
    assert!(!save.settled(), "the first chunk is still not written");
    save.save_entities_later(vec![((0, 0), cow())]).unwrap();
    let _ = save.flush();
    assert!(save.settled());
    let opened = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    assert_eq!(opened.try_load_entities(0, 0).unwrap(), cow());
}

#[test]
fn a_save_folder_is_not_settled_while_a_replacement_is_registered_but_not_submitted() {
    let tmp = tempfile::tempdir().unwrap();
    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let register = |n| {
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                (
                    "Entities",
                    Tag::List(vec![Tag::compound([("n", Tag::Int(n))])]),
                ),
            ]),
        };
        let record = Record::Tag(Arc::new(root));
        save.register_fenced_with_poi_and_callbacks(
            Folder::Entities,
            vec![((0, 0), record, None)],
            Vec::new(),
            None,
        )
        .unwrap()
    };
    let (first, second) = (register(1), register(2));
    save.submit(first).unwrap();
    save.flush().unwrap();
    assert!(!save.settled(), "neither is on the disk");
    save.submit(second).unwrap();
    save.flush().unwrap();
    assert!(save.settled());
    let opened = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let saved = opened.try_load_entities(0, 0).unwrap();
    assert_eq!(saved, [Tag::compound([("n", Tag::Int(2))])]);
}

#[test]
fn advancement_autosave_needs_a_durable_write_in_this_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("progress.json");
    let json = serde_json::json!({"done": true});
    let save = AdvancementSave::default();
    save.write(&path, &json, None, true).unwrap();
    let stamp = std::time::UNIX_EPOCH + Duration::from_secs(946684800);
    let mark = || {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap()
    };
    let modified = || fs::metadata(&path).unwrap().modified().unwrap();
    mark();
    save.write(&path, &json, None, false).unwrap();
    assert_eq!(modified(), stamp);
    let next = AdvancementSave::default();
    next.write(&path, &json, None, false).unwrap();
    assert_ne!(modified(), stamp);
}

#[cfg(unix)]
#[test]
fn advancement_autosave_retries_a_failed_folder_sync_after_rename() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("progress.json");
    let json = serde_json::json!({"done": true});
    let save = AdvancementSave::default();
    save.write(&path, &json, None, false).unwrap();
    let before = fs::read(&path).unwrap();
    // Rename is allowed but opening the folder to sync it is denied (except to root).
    let mode = |bits| fs::set_permissions(dir.path(), fs::Permissions::from_mode(bits)).unwrap();
    mode(0o300);
    let can_sync = fs::File::open(dir.path()).is_ok();
    let result = save.write(&path, &json, None, true);
    mode(0o700);
    assert_eq!(result.is_ok(), can_sync);
    assert_eq!(fs::read(&path).unwrap(), before);
    let stamp = std::time::UNIX_EPOCH + Duration::from_secs(946684800);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    save.write(&path, &json, None, false).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap() == stamp,
        can_sync
    );
}

#[test]
fn write_dat_fenced_aborts_before_rename_and_cleans_staged_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("ender_dragon_fight.dat");
    let newer = Tag::compound([("dragon_killed", Tag::Byte(1))]);
    let stale = Tag::compound([("dragon_killed", Tag::Byte(0))]);
    write_dat(&path, newer.clone()).unwrap();

    // First check passes (staging runs), second check right before rename rejects.
    let calls = std::cell::Cell::new(0usize);
    let committed = write_dat_fenced(&path, stale, false, || {
        let n = calls.get();
        calls.set(n + 1);
        n == 0
    })
    .unwrap();
    assert!(!committed);
    assert_eq!(calls.get(), 2);
    assert_eq!(read_saved_dat(&path), Some(newer));
    assert_eq!(
        std::fs::read_dir(tmp.path()).unwrap().count(),
        1,
        "rejected fenced commit must remove its staged temporary file"
    );
}

/// A region hangs with its player's file staged, is let go, and wakes up while the one that took over writes the same
/// file: neither touches the other's staged file, and the file stays the newer one's.
#[test]
fn a_fenced_write_that_wakes_late_leaves_the_file_to_the_writer_that_took_over() {
    let tmp = tempfile::tempdir().unwrap();
    let names = |suffix: &str| {
        let mut names: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains(suffix))
            .collect();
        names.sort();
        names
    };
    std::fs::write(tmp.path().join("player.dat_new-1-7"), b"cut off").unwrap();
    let (let_go, live) = (AtomicBool::new(false), AtomicBool::new(false));
    let write = |ext: &str, n: i8, abandoned: Option<&AtomicBool>| {
        let path = tmp.path().join(format!("player.{ext}"));
        if ext == "dat" {
            let ours = || !abandoned.is_some_and(|a| a.load(Ordering::Acquire));
            write_dat_fenced(&path, Tag::compound([("n", Tag::Byte(n))]), false, ours).unwrap()
        } else {
            write_durable_fenced(&path, &[n as u8], abandoned).unwrap()
        }
    };
    for ext in ["dat", "json"] {
        let_go.store(false, Ordering::Release);
        assert!(write(ext, 0, Some(&live)));
        // All of them wait to put their staged file in place.
        let turn = turn_at(&tmp.path().join(format!("player.{ext}")));
        let stalled = turn.lock().unwrap();
        std::thread::scope(|scope| {
            let late = scope.spawn(|| write(ext, 1, Some(&let_go)));
            let newer = scope.spawn(|| write(ext, 2, Some(&live)));
            let start = std::time::Instant::now();
            while names("_new-").len() < 2 {
                assert!(start.elapsed().as_secs() < 30, "staged: {:?}", names(""));
                std::thread::yield_now();
            }
            let_go.store(true, Ordering::Release);
            drop(stalled);
            assert!(!late.join().unwrap(), "the late write went through");
            assert!(newer.join().unwrap());
        });
    }
    assert_eq!(
        read_saved_dat(&tmp.path().join("player.dat")),
        Some(Tag::compound([("n", Tag::Byte(2))]))
    );
    assert_eq!(std::fs::read(tmp.path().join("player.json")).unwrap(), [2]);
    assert_eq!(names("_new"), [""; 0], "left behind");
}

/// The first write into a folder since the program started removes what an earlier start left staged
/// there for a saved file of any kind, and nothing else.
#[test]
fn a_fenced_write_removes_what_an_earlier_start_left_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let live = std::sync::atomic::AtomicBool::new(false);
    let own = own_staging(&tmp.path().join("elsewhere/house.nbt")).unwrap();
    let own = own.file_name().unwrap().to_str().unwrap();
    let stale = [
        "house.nbt_new-1-7",
        "other.nbt_new-1-0",
        "player.dat_new-1-7",
        "player.json_new-1-7",
    ];
    let kept = [
        own,
        "house.nbt_new",
        "house.nbt_new-1",
        "house.nbt_new-1-x",
        "player.dat_old_new-1-7",
        "house.nbt_new-x-1",
        "house.png_new-1-7",
        "other.nbt",
    ];
    for name in stale.iter().chain(&kept) {
        std::fs::write(tmp.path().join(name), b"left").unwrap();
    }
    let path = tmp.path().join("house.nbt");
    assert!(write_durable_fenced(&path, b"new", Some(&live)).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    for name in stale {
        assert!(!tmp.path().join(name).exists(), "{name} is still there");
    }
    for name in kept {
        assert_eq!(std::fs::read(tmp.path().join(name)).unwrap(), b"left");
    }
}

/// The commit of one player's file is stuck on the disk: the files of other players are written meanwhile, by a region
/// and by the server's own game.
#[test]
fn a_commit_that_is_stuck_holds_up_no_other_file() {
    use std::sync::mpsc;
    let tmp = tempfile::tempdir().unwrap();
    let file = |name: &str| tmp.path().join(name);
    let tag = || Tag::compound([("n", Tag::Byte(1))]);
    let live = AtomicBool::new(false);
    let (stuck, is_stuck) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (written, all_written) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let looks = std::cell::Cell::new(0);
            // The last look is the commit's.
            let hang = || {
                looks.set(looks.get() + 1);
                if looks.get() == 2 {
                    stuck.send(()).unwrap();
                    let _ = released.recv();
                }
                true
            };
            write_dat_fenced(&file("stuck.dat"), tag(), false, hang).unwrap()
        });
        is_stuck.recv().unwrap();
        scope.spawn(|| {
            assert!(write_dat_fenced(&file("region.dat"), tag(), false, || true).unwrap());
            assert!(write_durable_fenced(&file("region.json"), b"1", Some(&live)).unwrap());
            write_dat(&file("server.dat"), tag()).unwrap();
            write_durable(&file("server.json"), b"1").unwrap();
            written.send(()).unwrap();
        });
        let others = all_written.recv_timeout(Duration::from_secs(20));
        release.send(()).unwrap();
        others.expect("the other files waited for the one that is stuck");
    });
    assert!(file("stuck.dat").exists());
}

#[test]
fn saved_chunk_positions_reads_anvil_region_headers_across_positive_and_negative_regions() {
    use horizon_core::nbt::Limits;
    use horizon_world::{
        compression::Compression,
        region::{ChunkRecord, RegionFile},
    };
    use std::collections::BTreeSet;

    let tmp = tempfile::tempdir().unwrap();
    let region_dir = tmp.path().join("region");
    std::fs::create_dir_all(&region_dir).unwrap();

    let expected = [
        ChunkPos::new(0, 0),
        ChunkPos::new(31, 31),
        ChunkPos::new(-1, -1),
        ChunkPos::new(-32, -17),
        ChunkPos::new(33, -64),
    ];
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([("marker", Tag::Int(1))]),
    };
    let record = ChunkRecord::from_nbt(&tag, Compression::Zlib, 0, Limits::saved()).unwrap();
    for &pos in &expected {
        let rx = pos.x.div_euclid(32);
        let rz = pos.z.div_euclid(32);
        let mut file =
            RegionFile::open_writable(region_dir.join(format!("r.{rx}.{rz}.mca")), true).unwrap();
        file.write(pos, &record).unwrap();
        file.sync().unwrap();
    }

    let save = SaveDir::new(tmp.path().to_path_buf(), LevelShape::OVERWORLD);
    let got: BTreeSet<(i32, i32)> = save
        .saved_chunk_positions()
        .unwrap()
        .into_iter()
        .map(|p| (p.x, p.z))
        .collect();
    let want: BTreeSet<(i32, i32)> = expected.into_iter().map(|p| (p.x, p.z)).collect();
    assert_eq!(got, want);
}

/// A chunk its region does not hold reads as absent while the writer has the
/// region file; one it holds still waits for it, and a region file a panic
/// left locked is an error for both.
#[test]
fn an_absent_chunk_does_not_wait_for_the_region_file() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let cache = Arc::new(RegionCache::default());
    let tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([("marker", Tag::Int(7))]),
    };
    let record = Record::Tag(Arc::new(tag.clone()));
    write_region_records(&root, &cache, "region", None, &[((1, 2), &record)]).unwrap();
    let read = |x: i32, z: i32| {
        let (root, cache) = (root.clone(), Arc::clone(&cache));
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read = read_region_record(&root, &cache, None, "region", x, z);
            let _ = send.send(read.map_err(|e| e.to_string()));
        });
        receive
    };
    let region = cached_region(&cache, (0, 0), &region_path(&root, "region", 0, 0), false)
        .unwrap()
        .unwrap();

    let writing = region.lock().unwrap();
    let absent = read(2, 1).recv_timeout(Duration::from_secs(5));
    assert_eq!(absent.expect("waited for the region file"), Ok(None));
    let present = read(1, 2);
    assert!(present.recv_timeout(Duration::from_millis(50)).is_err());
    drop(writing);
    let present = present.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(present, Ok(Some(tag.clone())));

    // One a batch deleted and then gave up on is never seen as absent.
    let mut writing = region.lock().unwrap();
    assert!(writing.clear(ChunkPos::new(1, 2), 1).unwrap());
    let kept = read(1, 2);
    assert!(kept.recv_timeout(Duration::from_millis(50)).is_err());
    writing.discard();
    drop(writing);
    let kept = kept.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(kept, Ok(Some(tag)));

    // Written and deleted chunks are seen by the next read.
    write_region_records(&root, &cache, "region", None, &[((2, 1), &record)]).unwrap();
    assert!(read(2, 1).recv().unwrap().unwrap().is_some());
    write_region_records(&root, &cache, "region", None, &[((2, 1), &Record::Delete)]).unwrap();
    assert_eq!(read(2, 1).recv().unwrap(), Ok(None));

    let poisoned = Arc::clone(&region);
    let _ = std::thread::spawn(move || {
        let _held = poisoned.lock().unwrap();
        panic!("a writer that panicked");
    })
    .join();
    assert!(read(2, 1).recv().unwrap().is_err());
    assert!(read(1, 2).recv().unwrap().is_err());
}

/// While one region's file is being opened, a cached region and one known to
/// be missing are answered; one not asked for yet waits, and threads that ask
/// for the same file get the same handle.
#[test]
fn cached_regions_are_answered_while_another_file_opens() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let cache = Arc::new(RegionCache::default());
    let ask = |rx: i32, create: bool| {
        let (path, cache) = (region_path(&root, "region", rx, 0), Arc::clone(&cache));
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let region = cached_region(&cache, (rx, 0), &path, create);
            let _ = send.send(region.map_err(|e| e.to_string()).unwrap());
        });
        receive
    };
    let wait = Duration::from_secs(5);
    let open = ask(0, true).recv_timeout(wait).unwrap().unwrap();
    assert!(ask(1, false).recv_timeout(wait).unwrap().is_none());

    let opening = Arc::clone(&cache.lock().unwrap().opening);
    let held = opening.lock().unwrap();
    let cached = ask(0, false).recv_timeout(wait).unwrap().unwrap();
    assert!(Arc::ptr_eq(&open, &cached));
    assert!(ask(1, false).recv_timeout(wait).unwrap().is_none());
    let created: Vec<_> = (0..4).map(|_| ask(1, true)).collect();
    for region in &created {
        assert!(region.recv_timeout(Duration::from_millis(20)).is_err());
    }
    drop(held);
    let created: Vec<_> = (created.iter())
        .map(|region| region.recv_timeout(wait).unwrap().unwrap())
        .collect();
    assert!(created.iter().all(|r| Arc::ptr_eq(r, &created[0])));
    let found = ask(1, false).recv_timeout(wait).unwrap().unwrap();
    assert!(Arc::ptr_eq(&found, &created[0]));
}

#[test]
fn dropping_an_accepted_terrain_batch_reports_a_stopped_writer() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::new(dir.path().into(), LevelShape::OVERWORLD));
    let (send, receive) = std::sync::mpsc::channel();
    *save.writer.lock().unwrap() = Some(writes::Writer {
        send,
        thread: std::thread::spawn(|| {}),
    });
    save.queue(Folder::Region, vec![((3, 5), Record::Delete)], false)
        .unwrap();
    assert!(!save.writes_finished().unwrap());
    assert_eq!(save.active_chunk_writes(), 1);
    let (waiting, started) = mpsc::channel();
    save.outstanding.before_flush_wait.set(waiting).unwrap();
    let (done, result) = mpsc::channel();
    let reader = save.clone();
    let waiter = std::thread::spawn(move || {
        done.send(reader.flush().map_err(|e| e.to_string()))
            .unwrap();
    });
    let limit = Duration::from_secs(5);
    // The signal is sent with the count locked. Dropping the receipt
    // cannot take that lock until the waiter enters the condition wait.
    started.recv_timeout(limit).unwrap();
    drop(receive);
    assert_eq!(
        result.recv_timeout(limit).unwrap().unwrap_err(),
        "the region writer stopped"
    );
    waiter.join().unwrap();
    assert_eq!(save.active_chunk_writes(), 0);
    assert!(save.writes_finished().is_err());
}

/// A world saved before its spawn was found (the player quit during the search) looks for it
/// again; it does not open at the placeholder written for the missing position.
#[test]
fn a_world_left_before_its_spawn_was_found_has_none() {
    let world = tempfile::tempdir().unwrap();
    let mut level = Level::default();
    level.write(world.path()).unwrap();
    let back = Level::read(world.path()).unwrap();
    assert_eq!((back.world_spawn, back.spawn), (None, None));

    let mut found = back;
    found.spawn = Some([-6.0, 78.0, -3.0]);
    found.write(world.path()).unwrap();
    let back = Level::read(world.path()).unwrap();
    assert_eq!(back.world_spawn, Some([-6, 78, -3]));
}

/// `saved_starts` is `structures.starts` of the whole record: of a current one read past its other
/// entries, of an older one upgraded first, and of one still waiting for the disk.
#[test]
fn saved_starts_are_the_whole_records() {
    use super::*;
    let world = tempfile::tempdir().unwrap();
    // Only a dimension's folder has its older records upgraded.
    let save = SaveDir::new(
        dimension_dir(world.path(), "minecraft:overworld"),
        LevelShape::OVERWORLD,
    );
    let record = |version: Option<i32>, structures: Option<Tag>| {
        let mut root = Compound::new();
        if let Some(version) = version {
            root.insert("DataVersion".into(), Tag::Int(version));
        }
        if let Some(structures) = structures {
            root.insert("structures".into(), structures);
        }
        root.insert("status".into(), Tag::String("minecraft:full".into()));
        root.insert("sections".into(), Tag::List(Vec::new()));
        NamedTag {
            name: "".into(),
            tag: Tag::Compound(root),
        }
    };
    let start = Tag::compound([
        ("id", Tag::String("minecraft:mineshaft".into())),
        ("references", Tag::Int(2)),
        ("Children", Tag::List(Vec::new())),
    ]);
    let structures = Tag::compound([
        ("References", Tag::Compound(Compound::new())),
        ("starts", Tag::compound([("minecraft:mineshaft", start)])),
    ]);
    let empty = Tag::compound([("starts", Tag::Compound(Compound::new()))]);
    // 1.18.2 (2975) gave the starts their configured names: `fortress` was the key before.
    let fortress = Tag::compound([("id", Tag::String("fortress".into()))]);
    let old = Tag::compound([("starts", Tag::compound([("fortress", fortress)]))]);
    let whole = |x: i32| match save.raw_chunk(x, 0)?.tag.get("structures")?.get("starts")? {
        Tag::Compound(starts) => Some(starts.clone()),
        _ => None,
    };
    let current = WORLD_DATA_VERSION;
    let records = [
        record(Some(current), Some(structures.clone())),
        record(Some(current), Some(empty)),
        record(Some(current), None),
        record(Some(current), Some(Tag::Int(1))),
        record(Some(current - 1), Some(structures.clone())),
        record(None, Some(structures.clone())),
        record(Some(2900), Some(old)),
    ];
    let count = records.len() as i32;
    let records = (0..).map(|x| (x, 0)).zip(records.map(Some)).collect();
    save.write_records("region", records, true).unwrap();
    for x in 0..=count {
        assert_eq!(save.saved_starts(x, 0), whole(x), "record {x}");
    }
    assert_eq!(save.saved_starts(0, 0).map(|starts| starts.len()), Some(1));
    assert_eq!(save.saved_starts(1, 0).map(|starts| starts.len()), Some(0));
    assert_eq!(save.saved_starts(4, 0).map(|starts| starts.len()), Some(1));
    let upgraded = save.saved_starts(6, 0).unwrap();
    assert_eq!(
        upgraded
            .keys()
            .map(|k| k.to_string_lossy())
            .collect::<Vec<_>>(),
        ["minecraft:fortress"]
    );
    assert_eq!(save.saved_starts(count, 0), None);

    // A newer record not yet in the region file is the one read.
    let pending = Record::Tag(Arc::new(record(Some(current), Some(structures))));
    save.pending
        .lock()
        .unwrap()
        .insert((Folder::Region, 1, 0), (1, pending));
    assert_eq!(save.saved_starts(1, 0).map(|starts| starts.len()), Some(1));
}

#[test]
fn an_upgrade_that_does_not_list_features_keeps_the_saved_ones() {
    use super::*;
    let directory = tempfile::tempdir().unwrap();
    let biomes = directory.path().join("data/minecraft/worldgen/biome");
    fs::create_dir_all(&biomes).unwrap();
    fs::write(biomes.join("plains.json"), "{}").unwrap();
    let biomes = Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(directory.path().to_owned()),
    )
    .unwrap();
    let (registry, _) = BlockRegistry::from_facts_json_bytes(
        br#"{"states":[["minecraft:air",true,false,"",{"id":"minecraft:air"}]],"defaults":{"minecraft:air":0}}"#,
    )
    .unwrap();
    for (target, rerun, decorated) in [
        (
            "full",
            r#""minecraft:biomes","minecraft:initialize_light""#,
            true,
        ),
        ("full", r#""minecraft:biomes","minecraft:features""#, false),
        ("terrain", r#""minecraft:biomes""#, false),
    ] {
        let tag = horizon_core::nbt::parse_snbt(&format!(
            r#"{{xPos:0,zPos:0,sections:[],status:"minecraft:noise_biomes",retrogen:{{target_status:"minecraft:{target}",statuses_to_rerun:[{rerun}]}}}}"#,
        ))
        .unwrap()
        .0;
        let root = NamedTag {
            name: "".into(),
            tag,
        };
        let proto = decode_proto(&root, &registry, &biomes, None, LevelShape::OVERWORLD)
            .expect("resumable");
        assert_eq!(proto.decorated, decorated, "{target}: {rerun}");
    }
}

#[test]
fn old_chunk_search_keeps_gameplay_regions_open() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD);
    write_old_record(
        &save,
        "region",
        Tag::compound([("DataVersion", Tag::Int(3465))]),
    );
    let local = Arc::downgrade(
        save.regions.lock().unwrap().regions[&(0, 0)]
            .0
            .as_ref()
            .unwrap(),
    );
    for x in 1..=super::MAX_OPEN_REGIONS as i32 {
        assert!(!save.is_old_chunk(x * 37, 0));
    }
    assert!(
        local.upgrade().is_some(),
        "the search evicted the loaded region"
    );
}

#[test]
fn old_chunk_search_warms_saved_records_and_tracks_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let at = ChunkPos::new(0, 0);
    let camp = ["minecraft:abandoned_camp_pale_garden".to_owned()];
    let record = |name: &str| {
        Tag::compound([
            ("DataVersion", Tag::Int(5023)),
            (
                "structures",
                Tag::compound([(
                    "starts",
                    Tag::compound([(name, Tag::compound([("id", string(name))]))]),
                )]),
            ),
        ])
    };
    {
        let save = SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD);
        write_old_record(&save, "region", record("minecraft:mineshaft"));
    }
    let save = SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD);
    save.warm_map_chunk(at);
    assert!(!save.may_have_saved_start(0, 0, &camp));
    assert!(save.regions.lock().unwrap().is_empty());

    // A replacement is visible before it reaches disk. A second speculative
    // read must not reinstate the old negative answer during that window.
    let replacement = Record::Tag(Arc::new(NamedTag {
        name: "".into(),
        tag: record(&camp[0]),
    }));
    let batch = save
        .register(Folder::Region, vec![((0, 0), replacement)], Vec::new())
        .unwrap();
    save.warm_map_chunk(at);
    assert!(save.may_have_saved_start(0, 0, &camp));
    save.submit(batch).unwrap();
    save.flush().unwrap();
    assert!(save.may_have_saved_start(0, 0, &camp));
}

#[test]
fn old_chunk_search_follows_pending_and_flushed_rewrites() {
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD);
    let at = (-33, 63);
    assert!(!save.is_old_chunk(at.0, at.1));
    let record = |version| {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(version)),
                ("xPos", Tag::Int(at.0)),
                ("zPos", Tag::Int(at.1)),
                ("Status", string("minecraft:full")),
            ]),
        }))
    };
    for (replacement, old) in [
        (record(3465), true),
        (record(WORLD_DATA_VERSION), false),
        (record(3465), true),
        (Record::Delete, false),
    ] {
        let batch = save
            .register(Folder::Region, vec![(at, replacement)], Vec::new())
            .unwrap();
        assert_eq!(save.is_old_chunk(at.0, at.1), old);
        save.submit(batch).unwrap();
        save.flush().unwrap();
        assert_eq!(save.is_old_chunk(at.0, at.1), old);
    }
}

#[test]
#[ignore = "daily"]
fn old_chunk_search_refreshes_a_scanned_region_after_an_upgrade() {
    use crate::{assets::Assets, biome::Biomes, old_world::SavedOldWorld};
    use horizon_world::worldgen::{blending::OldWorld, generator::GeneratorData};

    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let assets = Assets::load(&root).unwrap();
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .unwrap();
    let data = GeneratorData::load(&root.join("worldgen"), &assets.registry).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD));
    write_old_record(
        &save,
        "region",
        Tag::compound([("DataVersion", Tag::Int(3465))]),
    );
    let world = SavedOldWorld::new(save.clone(), Arc::new(assets), Arc::new(biomes), data);
    assert!(world.is_old_chunk_around(ChunkPos::new(0, 0), 0));
    assert!(world.is_old_chunk(0, 0));
    for (replacement, old) in [
        (
            Record::Tag(Arc::new(NamedTag {
                name: "".into(),
                tag: Tag::compound([("DataVersion", Tag::Int(WORLD_DATA_VERSION))]),
            })),
            false,
        ),
        (
            Record::Tag(Arc::new(NamedTag {
                name: "".into(),
                tag: Tag::compound([
                    ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                    ("blending_data", Tag::Compound(Default::default())),
                ]),
            })),
            true,
        ),
        (Record::Delete, false),
    ] {
        let batch = save
            .register(Folder::Region, vec![((0, 0), replacement)], Vec::new())
            .unwrap();
        assert_eq!(world.is_old_chunk(0, 0), old);
        save.submit(batch).unwrap();
        save.flush().unwrap();
        assert_eq!(world.is_old_chunk(0, 0), old);
    }
}

#[test]
#[ignore = "daily"]
fn old_chunk_search_reads_only_requested_starts_and_honours_references() {
    use crate::{
        assets::Assets,
        biome::Biomes,
        old_world::SavedOldWorld,
        vanillagen::{TerrainResources, VanillaTerrain},
    };
    use horizon_world::native_load_context::DataLoadOrigin;
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let assets = Arc::new(Assets::load(&root).unwrap());
    let biomes = Arc::new(
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .unwrap(),
    );
    let item_data =
        crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
    let resources = TerrainResources {
        data: None,
        dir: &root.join("worldgen"),
        registry: &assets.registry,
        biomes: &biomes,
        item_data: &item_data,
    };
    let terrain = VanillaTerrain::new(resources, 1234).unwrap();
    // RandomSpreadStructurePlacement with village salt 10387312, cell
    // (0,0), seed 1234: the first two nextInt(26) draws are 3 and 5.
    let at = (3, 5);
    let record = |name: &str, references| {
        Record::Tag(Arc::new(NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
                ("status", string("minecraft:full")),
                ("xPos", Tag::Int(at.0)),
                ("zPos", Tag::Int(at.1)),
                ("blending_data", Tag::Compound(Default::default())),
                (
                    "structures",
                    Tag::compound([(
                        "starts",
                        Tag::compound([(
                            name,
                            Tag::compound([
                                ("id", string(name)),
                                ("references", Tag::Int(references)),
                            ]),
                        )]),
                    )]),
                ),
            ]),
        }))
    };
    let dir = tempfile::tempdir().unwrap();
    write_region_records(
        dir.path(),
        &Default::default(),
        "region",
        None,
        &[(at, &record("minecraft:mineshaft", 0))],
    )
    .unwrap();
    let save = Arc::new(SaveDir::new(dir.path().to_owned(), LevelShape::OVERWORLD));
    terrain.set_old_world(Arc::new(SavedOldWorld::new(
        save.clone(),
        assets.clone(),
        biomes.clone(),
        terrain.generator_data().clone(),
    )));
    let disk = save.clone();
    terrain.set_saved_references(Arc::new(move |name, x, z| {
        disk.start_references(x, z, name)
    }));
    let names = [
        "minecraft:village_desert".into(),
        "minecraft:village_plains".into(),
    ];
    let locate = |skip| terrain.locate_for_map(&names, [0, 64, 0], 0, skip);
    assert_eq!(locate(false), None);
    assert!(
        save.regions.lock().unwrap().is_empty(),
        "a nonmatching start loaded the full record"
    );
    let batch = save
        .register(
            Folder::Region,
            vec![(at, record("minecraft:village_plains", 1))],
            Vec::new(),
        )
        .unwrap();
    save.submit(batch).unwrap();
    save.flush().unwrap();
    assert_eq!(locate(true), None);
    assert_eq!(
        locate(false),
        Some(("minecraft:village_plains".into(), [48, 0, 80]))
    );
}
