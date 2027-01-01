use super::*;
use crate::lan::menu::tests::guest;
use crate::save::read_dat;
use std::sync::Arc;

/// An autosave of many players whose files land but one: each landed player gets its seal with
/// its own census, in order, and the one whose file isn't on the disk gets none.
#[test]
fn a_player_whose_file_fails_in_a_batch_gets_no_seal() {
    let dir = tempfile::tempdir().unwrap();
    let players: Vec<Guest> = (0..5u128)
        .map(|n| {
            let mut g = guest();
            g.uuid = 100 + n;
            g.name = format!("P{n}");
            g
        })
        .collect();
    // Player 102's new file can't be made: a folder stands where it goes.
    let blocked = path(dir.path(), 102).with_extension("dat_new");
    std::fs::create_dir_all(blocked.join("x")).unwrap();
    let mut autosaves = Autosaves::default();
    let mut sealed = Vec::new();
    autosaves.save_disk_sealed(
        players.iter().map(|g| (g, g.uuid * 10)).collect(),
        dir.path(),
        |g, census| sealed.push((g.uuid, census)),
    );
    assert_eq!(
        sealed,
        vec![(100, 1000), (101, 1010), (103, 1030), (104, 1040)]
    );
    for n in [100, 101, 103, 104] {
        assert!(path(dir.path(), n).exists(), "{n} is on the disk");
    }
    assert!(!path(dir.path(), 102).exists());
    assert!(
        autosaves.error.as_deref().is_some_and(|e| e.contains("P2")),
        "{:?}",
        autosaves.error
    );
}

/// A player whose latest write failed, in a batch or at logout, leaves the files unsaved until
/// one of theirs lands: the anti-dupe ledger isn't marked clean meanwhile.
#[test]
fn a_failed_player_write_stays_unsaved_until_one_of_theirs_lands() {
    let dir = tempfile::tempdir().unwrap();
    let players: Vec<Guest> = (0..3u128)
        .map(|n| {
            let mut g = guest();
            g.uuid = 200 + n;
            g.name = format!("Q{n}");
            g
        })
        .collect();
    let blocked = path(dir.path(), 201).with_extension("dat_new");
    std::fs::create_dir_all(blocked.join("x")).unwrap();
    let mut autosaves = Autosaves::default();
    assert!(!autosaves.unsaved_players());
    autosaves.save_disk_sealed(
        players.iter().map(|g| (g, ())).collect(),
        dir.path(),
        |_, ()| {},
    );
    assert!(autosaves.unsaved_players(), "a batch left 201 unsaved");
    // Another player's logout landing doesn't change it.
    assert!(autosaves.save_after_disk(&players[0], dir.path(), true).1);
    assert!(autosaves.unsaved_players());
    std::fs::remove_dir_all(&blocked).unwrap();
    autosaves.save_disk_sealed(vec![(&players[1], ())], dir.path(), |_, ()| {});
    assert!(!autosaves.unsaved_players(), "201's next file landed");
    // A logout whose write fails leaves that player unsaved, as at the stop.
    std::fs::create_dir_all(path(dir.path(), 202).with_extension("dat_new").join("x")).unwrap();
    assert!(!autosaves.save_after_disk(&players[2], dir.path(), true).1);
    assert!(autosaves.unsaved_players(), "a failed logout write");
    // Scoped to the players a save covers, 202's failure does not judge a save of
    // the others; a writer stop likewise is its batch's error, not a scoped latch,
    // while the unscoped ledger keeps both.
    assert!(autosaves.unsaved_among([202]));
    assert!(!autosaves.unsaved_among([200, 201]));
    autosaves.lost = true;
    assert!(!autosaves.unsaved_among([200, 201]));
    assert!(
        autosaves.unsaved_players(),
        "the ledger keeps the writer stop"
    );
}

fn guest_with_old_tracker() -> (Guest, crate::sculk::WardenSpawnTracker) {
    let mut g = guest();
    g.saved = Some(Tag::compound(vec![
        (
            "warden_spawn_tracker",
            Tag::compound(vec![
                ("warning_level", Tag::Int(2)),
                ("cooldown_ticks", Tag::Int(77)),
                ("ticks_since_last_warning", Tag::Int(5)),
            ]),
        ),
        ("unrelated_key", Tag::Int(9)),
    ]));
    let tracker = crate::sculk::WardenSpawnTracker {
        ticks_since_last_warning: 0,
        warning_level: 3,
        cooldown_ticks: 200,
    };
    (g, tracker)
}

/// #9965: the owner's warden warning level and cooldown reach the file on
/// a save, instead of the ones the file was loaded with.
#[test]
fn a_stored_warden_tracker_replaces_the_loaded_one() {
    let (mut g, tracker) = guest_with_old_tracker();
    with_warden(&mut g, Some(tracker.to_nbt()));
    let (_, back) = round_trip(&g);
    let saved = back.saved.as_ref().unwrap();
    let read =
        crate::sculk::WardenSpawnTracker::from_nbt(saved.get("warden_spawn_tracker").unwrap());
    assert_eq!((read.warning_level, read.cooldown_ticks), (3, 200));
    assert_eq!(read.ticks_since_last_warning, 0);
    assert!(matches!(saved.get("unrelated_key"), Some(Tag::Int(9))));
}

/// A guest's own tracker (`Guest::warden`): `store` writes it over the loaded
/// one and `apply` reads it back as theirs, instead of the file's older one.
#[test]
fn a_guests_own_warden_tracker_round_trips() {
    let (mut g, tracker) = guest_with_old_tracker();
    g.warden = tracker;
    let (_, back) = round_trip(&g);
    assert_eq!(back.warden, tracker);
    let saved = back.saved.as_ref().unwrap();
    let read =
        crate::sculk::WardenSpawnTracker::from_nbt(saved.get("warden_spawn_tracker").unwrap());
    assert_eq!(read, tracker);
    assert!(matches!(saved.get("unrelated_key"), Some(Tag::Int(9))));
}

#[test]
fn a_new_player_faces_the_world_spawn_angle() {
    let mut g = guest();
    face_world_spawn(&mut g, false, [90.0, -15.0]);
    assert_eq!((g.yaw, g.pitch, g.head_yaw), (90.0, -15.0, 90.0));
}

#[test]
fn a_saved_rotation_beats_the_world_spawn_angle() {
    let mut g = guest();
    let level = Level {
        rotation: [-135.0, 30.0],
        ..Level::default()
    };
    apply(&mut g, &level, &Default::default());
    face_world_spawn(&mut g, true, [90.0, -15.0]);
    assert_eq!((g.yaw, g.pitch, g.head_yaw), (-135.0, 30.0, -135.0));
}

#[test]
fn body_and_saddle_survive_a_save_in_vanillas_equipment_compound() {
    let dir = world("body-saddle");
    let mut g = holding(7, "minecraft:diamond", 1);
    let mut saddle = ItemStack::new("minecraft:saddle", 1);
    saddle.damage = 3;
    g.equipment.set(
        horizon_items::equipment::BODY,
        Some(ItemStack::new("minecraft:leather_horse_armor", 1)),
    );
    g.equipment
        .set(horizon_items::equipment::SADDLE, Some(saddle));
    g.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
    save(&g, &dir);
    let tag = read_dat(&path(&dir, 7)).unwrap();
    let equipment = tag.get("equipment").unwrap();
    for key in ["body", "saddle", "head"] {
        assert!(equipment.get(key).is_some(), "{key} is in equipment");
    }
    assert!(tag.get("Inventory").is_some());
    let mut loaded = guest();
    loaded.uuid = 7;
    assert!(load(&mut loaded, &dir, &Default::default()));
    assert_eq!(loaded.equipment, g.equipment);
    assert_eq!(loaded.armor, g.armor);
    // A vanilla file with only a saddle keeps it and has no body.
    let mut level = Level::default();
    level.read_player(&Tag::compound([(
        "equipment",
        Tag::compound([(
            "saddle",
            crate::save::item_to_nbt(&ItemStack::new("minecraft:saddle", 1)),
        )]),
    )]));
    let mut vanilla = guest();
    apply(&mut vanilla, &level, &Default::default());
    assert_eq!(vanilla.equipment[horizon_items::equipment::BODY], None);
    assert_eq!(
        vanilla.equipment[horizon_items::equipment::SADDLE]
            .as_ref()
            .map(|s| &*s.item),
        Some("minecraft:saddle")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn login_replaces_the_whole_stack_in_a_repeated_player_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut player = guest();
    let tag = horizon_core::nbt::parse_snbt(
        r#"{DataVersion:5141,Inventory:[
            {Slot:0b,id:"minecraft:stick",components:{"minecraft:custom_name":"First"}},
            {Slot:0b,id:"minecraft:stone",count:2},
            {Slot:-106b,id:"minecraft:stick",components:{"minecraft:custom_name":"Old offhand"}},
            {Slot:1b,id:"minecraft:stick",components:{"minecraft:custom_name":"Kept"}}
        ],equipment:{offhand:{id:"minecraft:torch",count:3}}}"#,
    )
    .unwrap()
    .0;
    write_dat(&path(dir.path(), player.uuid), tag).unwrap();
    assert!(load(&mut player, dir.path(), &Default::default()));
    assert_eq!(
        player.inventory[0],
        Some(ItemStack::new("minecraft:stone", 2))
    );
    assert_eq!(player.offhand, Some(ItemStack::new("minecraft:torch", 3)));
    assert_eq!(
        player.inventory[1]
            .as_ref()
            .unwrap()
            .custom_name()
            .as_deref(),
        Some("Kept")
    );
}

fn holding(uuid: u128, item: &str, count: u32) -> Guest {
    let mut g = guest();
    g.uuid = uuid;
    g.position = [10.5, 70.0, -3.5];
    g.inventory[0] = Some(ItemStack::new(item, count));
    g
}

fn world(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-owner-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn autosaves_keep_snapshots_and_order_before_logout() {
    let dir = world("async-batch");
    let mut saves = Autosaves::default();
    for uuid in 1..=150 {
        let mut g = holding(uuid, "minecraft:diamond", 5);
        saves.enqueue(&g, &dir);
        // Subsequent live changes cannot alter the queued snapshot.
        g.inventory[0] = None;
    }
    let completed = saves.completed(true);
    assert!(saves.writes_finished().unwrap());
    assert!(completed.iter().map(|p| p.uuid).eq(1..=150));
    for uuid in 1..=150 {
        let mut loaded = guest();
        loaded.uuid = uuid;
        assert!(load(&mut loaded, &dir, &Default::default()));
        assert_eq!(first_item(&loaded), Some(("minecraft:diamond", 5)));
    }
    saves.enqueue(&holding(1, "minecraft:gold_ingot", 7), &dir);
    saves.enqueue(&holding(1, "minecraft:emerald", 9), &dir);
    assert_eq!(saves.completed(true).len(), 2);
    assert!(saves.writes_finished().unwrap());
    let mut loaded = guest();
    loaded.uuid = 1;
    assert!(load(&mut loaded, &dir, &Default::default()));
    assert_eq!(first_item(&loaded), Some(("minecraft:emerald", 9)));
    // The barrier protects the synchronous, newer logout snapshot.
    for uuid in 1..=150 {
        saves.enqueue(&holding(uuid, "minecraft:diamond", 5), &dir);
    }
    assert!(
        saves
            .save_after(&holding(1, "minecraft:iron_ingot", 11), &dir)
            .1
    );
    drop(saves);
    assert!(load(&mut loaded, &dir, &Default::default()));
    assert_eq!(first_item(&loaded), Some(("minecraft:iron_ingot", 11)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn autosave_failures_recover_and_drop_drains_writes() {
    let dir = world("async-error");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("players"), b"not a directory").unwrap();
    let mut saves = Autosaves::default();
    saves.enqueue(&holding(1, "minecraft:diamond", 5), &dir);
    assert!(saves.completed(true).is_empty());
    assert!(saves.writes_finished().is_err());
    assert!(saves.completed(false).is_empty());
    assert!(saves.writes_finished().unwrap());
    drop(saves);
    std::fs::remove_file(dir.join("players")).unwrap();
    let mut saves = Autosaves::default();
    saves.enqueue(&holding(1, "minecraft:diamond", 5), &dir);
    for uuid in 2..=150 {
        saves.enqueue(&holding(uuid, "minecraft:diamond", 5), &dir);
    }
    drop(saves);
    for uuid in 1..=150 {
        let mut g = guest();
        g.uuid = uuid;
        assert!(load(&mut g, &dir, &Default::default()));
        assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    }
    let mut loaded = guest();
    loaded.uuid = 1;
    assert!(load(&mut loaded, &dir, &Default::default()));
    assert_eq!(first_item(&loaded), Some(("minecraft:diamond", 5)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mixed_autosaves_keep_successes_and_match_logout_files() {
    let bad = world("mixed-bad");
    let good = world("mixed-good");
    let reference = world("mixed-reference");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("players"), b"not a directory").unwrap();
    let mut saves = Autosaves::default();
    let g = holding(2, "minecraft:emerald", 9);
    saves.enqueue(&holding(1, "minecraft:diamond", 5), &bad);
    saves.enqueue(&g, &good);
    saves.enqueue(&holding(3, "minecraft:diamond", 5), &bad);
    let saved = saves.completed(true);
    assert_eq!(saved.iter().map(|p| p.uuid).collect::<Vec<_>>(), vec![2]);
    assert!(saves.writes_finished().is_err());
    assert!(saves.writes_finished().unwrap());
    save(&g, &reference);
    assert_eq!(
        read_dat(&path(&good, 2)).unwrap(),
        read_dat(&path(&reference, 2)).unwrap()
    );
    std::fs::remove_file(bad.join("players")).unwrap();
    saves.enqueue(&g, &bad);
    assert_eq!(saves.completed(true).len(), 1);
    assert!(saves.writes_finished().unwrap());
    for dir in [bad, good, reference] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_disconnected_writer_is_restarted() {
    let dir = world("restart");
    let (send, receive) = std::sync::mpsc::channel();
    drop(receive);
    let (complete, done) = std::sync::mpsc::channel();
    drop(complete);
    let mut saves = Autosaves::default();
    saves.writer = Some(PlayerWriter {
        send,
        done,
        thread: std::thread::spawn(|| {}),
    });
    saves.pending = 1;
    saves.enqueue(&holding(1, "minecraft:diamond", 5), &dir);
    assert_eq!(saves.completed(true).len(), 1);
    assert!(saves.writes_finished().is_err());
    saves.enqueue(&holding(2, "minecraft:emerald", 9), &dir);
    assert!(saves.writer.is_some());
    assert_eq!(saves.completed(true).len(), 1);
    assert!(saves.writes_finished().unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

fn first_item(g: &Guest) -> Option<(&str, u32)> {
    g.inventory[0].as_ref().map(|s| (&*s.item, s.count))
}

/// Player admission builds the saved stacks against the joining world's item
/// prototypes (`ItemStack.CODEC`, `applyPatch`), on the owner's login and on a
/// dedicated guest's: a value equal to the prototype leaves the patch, another
/// value and a removal of the prototype's own component stay and save again, and
/// a chest's stack taken in against the same table stacks with the player's. A
/// world whose prototype differs keeps the value as the override it is there.
#[test]
fn saved_stacks_join_against_the_world_prototypes() {
    let snbt = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let table = |ore_limit: i32| -> crate::item_data::ItemPrototypes {
        let compound = |json: serde_json::Value| {
            horizon_core::json_nbt::json_to_compound(json.as_object().unwrap()).unwrap()
        };
        std::collections::HashMap::from([
            (
                "minecraft:diamond_pickaxe".to_owned(),
                compound(serde_json::json!({
                    "minecraft:damage": 0, "minecraft:max_damage": 1561,
                    "minecraft:max_stack_size": 1, "minecraft:repair_cost": 0
                })),
            ),
            (
                "minecraft:iron_ore".to_owned(),
                compound(serde_json::json!({ "minecraft:max_stack_size": ore_limit })),
            ),
        ])
    };
    let (vanilla, other) = (table(64), table(16));
    let ore = |slot: u8, components: &str| {
        format!(r#"{{Slot:{slot}b,id:"minecraft:iron_ore",count:3,components:{components}}}"#)
    };
    let mut level = Level::default();
    level.read_player(&snbt(&format!(
        concat!(
            r#"{{Inventory:[{{Slot:0b,id:"minecraft:diamond_pickaxe",count:1,components:"#,
            r#"{{"minecraft:damage":0,"minecraft:max_damage":1561,"minecraft:repair_cost":0}}}},"#,
            r#"{{Slot:1b,id:"minecraft:diamond_pickaxe",count:1,components:"#,
            r#"{{"minecraft:max_damage":100,"!minecraft:damage":{{}},"!minecraft:custom_name":{{}}}}}},"#,
            "{}],EnderItems:[{}]}}"
        ),
        ore(2, r#"{"minecraft:max_stack_size":64}"#),
        ore(0, r#"{"minecraft:max_stack_size":64}"#),
    )));
    level.singleplayer_file = true;
    let canon = |stack: Option<&ItemStack>| {
        stack
            .and_then(crate::item_data::encode_components)
            .map(|c| crate::item_data::canon_tag(&c))
    };
    let custom = Some(crate::item_data::canon_tag(&snbt(
        r#"{"minecraft:max_damage":100,"!minecraft:damage":{}}"#,
    )));
    let check = |g: &Guest| {
        assert_eq!(
            g.inventory[0].as_ref(),
            Some(&ItemStack::new("minecraft:diamond_pickaxe", 1))
        );
        assert_eq!(canon(g.inventory[1].as_ref()), custom);
        assert_eq!(
            g.inventory[2].as_ref(),
            Some(&ItemStack::new("minecraft:iron_ore", 3))
        );
        assert_eq!(canon(g.ender_items[0].as_ref()), None);
    };
    // The owner's login: the player level.dat holds.
    let dir = world("prototypes");
    let mut owner = guest();
    let _ = load_owner(&mut owner, &dir, Some(&level), &vanilla);
    check(&owner);
    // A dedicated server's guest: its own player file, written as an older build
    // saved it, every value in.
    let mut written = guest();
    apply(&mut written, &level, &Default::default());
    assert_eq!(
        canon(written.inventory[2].as_ref()),
        Some(crate::item_data::canon_tag(&snbt(
            r#"{"minecraft:max_stack_size":64}"#
        )))
    );
    assert!(save(&written, &dir));
    let mut joined = guest();
    assert!(load(&mut joined, &dir, &vanilla));
    check(&joined);
    // Saved again and loaded again: the override and the removal stay.
    let mut resaved = Level::default();
    store(&joined, &mut resaved, None);
    let mut again = guest();
    apply(&mut again, &resaved, &vanilla);
    check(&again);
    // A chest saved with the same value stacks with the player's ore; a real
    // override does not.
    let chest = |components: &str| {
        let tag = snbt(&format!(
            r#"{{id:"minecraft:chest",x:0,y:0,z:0,Items:[{}]}}"#,
            ore(0, components)
        ));
        let (_, mut entity) = crate::save::decode_block_entity(&tag).unwrap();
        entity.clean_stacks(&vanilla);
        let crate::containers::BlockEntity::Chest(items) = entity else {
            panic!("a chest")
        };
        items[0].clone().unwrap()
    };
    let ore_stack = joined.inventory[2].as_ref().unwrap();
    assert!(ore_stack.same_item_same_components(&chest(r#"{"minecraft:max_stack_size":64}"#)));
    assert!(!ore_stack.same_item_same_components(&chest(r#"{"minecraft:max_stack_size":16}"#)));
    // Another world, whose ore stacks to 16: 64 is an override there.
    let mut elsewhere = guest();
    apply(&mut elsewhere, &level, &other);
    assert_eq!(
        canon(elsewhere.inventory[2].as_ref()),
        Some(crate::item_data::canon_tag(&snbt(
            r#"{"minecraft:max_stack_size":64}"#
        )))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_owner_loads_the_file_level_dat_names_over_an_older_own_file() {
    // #5351: a newer build saved the owner to both files, then 0.2.93 saved
    // it again to the file level.dat names alone. The owner's own file is
    // older; vanilla's loadPlayerData reads the named one for the owner.
    let owner = horizon_protocol::crypto::offline_uuid("Player46606");
    let dir = world("named");
    save(&holding(owner, "minecraft:diamond", 5), &dir);
    let mut level = Level::default();
    store(&holding(owner, "minecraft:gold_ingot", 7), &mut level, None);
    level.write(&dir).unwrap();
    let named = ints_uuid(level.player_uuid.unwrap());
    assert_ne!(
        named, owner,
        "level.dat names offline `Player`, not the owner"
    );
    let saved = Level::read(&dir).unwrap();
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_owner_loads_its_own_file_when_the_named_one_is_missing() {
    let owner = horizon_protocol::crypto::offline_uuid("Player46606");
    let dir = world("own");
    let mut level = Level::default();
    level.write_without_player(&dir).unwrap();
    save(&holding(owner, "minecraft:diamond", 5), &dir);
    let saved = Level::read(&dir).unwrap();
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn player_attachments_survive_playerdata_and_respawn() {
    use horizon_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
    let keep = AttachmentType {
        namespace: "test",
        name: "keep",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("count".into(), Tag::Int(*n))].into()),
            decode: |c| match c.get(&"count".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: true,
        sync: false,
    };
    let dir = world("attachments");
    let mut original = guest();
    keep.set(
        &mut original.attachments,
        horizon_mod_runtime::attachments::Holder::Level,
        31,
    )
    .unwrap();
    save(&original, &dir);
    let mut loaded = guest();
    loaded.uuid = original.uuid;
    let index = std::sync::Arc::new(std::sync::Mutex::new(
        horizon_mod_runtime::attachments::index::AttachmentIndex::default(),
    ));
    let binding = loaded.attachments.bind_index(&index, loaded.uuid);
    assert!(load(&mut loaded, &dir, &Default::default()));
    let copy = loaded.attachments.copy_on_death().unwrap();
    loaded.attachments.replace_contents(copy);
    assert_eq!(
        keep.get(
            &mut loaded.attachments,
            horizon_mod_runtime::attachments::Holder::Level
        ),
        Ok(31)
    );
    let rows = index
        .lock()
        .unwrap()
        .snapshot(&("test".into(), "keep".into()));
    assert_eq!(rows[0].entry.read(&keep), Ok(&31));
    assert!(binding.unregister(), "load and respawn preserve authority");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_save_cut_off_between_its_renames_loads_the_dat_old() {
    // PlayerDataStorage.load: a file `write_dat` moved to `.dat_old` and
    // did not replace (the game stopped between the two renames) is read
    // instead, for the owner's named file and for anyone's own file.
    let owner = horizon_protocol::crypto::offline_uuid("Player46606");
    let dir = world("dat-old");
    let mut level = Level::default();
    for (item, count) in [("minecraft:diamond", 5), ("minecraft:gold_ingot", 7)] {
        store(&holding(owner, item, count), &mut level, None);
        level.write(&dir).unwrap();
        save(&holding(owner, item, count), &dir);
    }
    let named = path(&dir, ints_uuid(level.player_uuid.unwrap()));
    for file in [&named, &path(&dir, owner)] {
        std::fs::remove_file(file).unwrap();
        assert!(file.with_extension("dat_old").is_file());
    }
    let saved = Level::read(&dir).unwrap();
    assert!(saved.singleplayer_file, "the named file's .dat_old counts");
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let mut g = guest();
    g.uuid = owner;
    assert!(
        load(&mut g, &dir, &Default::default()),
        "a guest's own file falls back too"
    );
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let _ = std::fs::remove_dir_all(&dir);
}

fn backups(dir: &Path, uuid: u128) -> Vec<PathBuf> {
    let stem = format!("{}_corrupted_", uuid_string(uuid));
    let mut found: Vec<PathBuf> = std::fs::read_dir(path(dir, uuid).parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&stem))
        .collect();
    found.sort();
    found
}

/// `PlayerDataStorage.load`: a guest file that does not read is copied to
/// `<uuid>_corrupted_<time>.dat` at load, before the `.dat_old` fallback —
/// with or without one — so the save that follows cannot bury it.
#[test]
fn a_corrupted_guest_file_is_copied_aside_at_load() {
    // With a readable `.dat_old`: the guest loads it, and the broken `.dat`
    // survives beside it byte for byte.
    let dir = world("corrupted-guest");
    save(&holding(41, "minecraft:diamond", 5), &dir);
    let file = path(&dir, 41);
    std::fs::copy(&file, file.with_extension("dat_old")).unwrap();
    std::fs::write(&file, b"cut short").unwrap();
    let mut g = guest();
    g.uuid = 41;
    assert!(load(&mut g, &dir, &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let kept = backups(&dir, 41);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"cut short");
    // Saving over the broken file leaves the copy alone.
    assert!(save(&g, &dir));
    assert_eq!(backups(&dir, 41).len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
    // With no `.dat_old`: nobody loads, and the copy is still made.
    let dir = world("corrupted-guest-only");
    save(&holding(42, "minecraft:diamond", 5), &dir);
    let file = path(&dir, 42);
    std::fs::write(&file, b"cut short").unwrap();
    let mut g = guest();
    g.uuid = 42;
    assert!(!load(&mut g, &dir, &Default::default()));
    assert_eq!(backups(&dir, 42).len(), 1);
    // A guest with no file at all gets no copy: there is nothing to keep.
    let mut g = guest();
    g.uuid = 43;
    assert!(!load(&mut g, &dir, &Default::default()));
    assert!(backups(&dir, 43).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `PlayerDataStorage.load` for the owner (`Level::read_with_registry`, the
/// actual world opening): a `.dat` that does not read is copied aside at load,
/// with no save, before the `.dat_old` fallback; a valid `.dat` makes no copy,
/// and the owner's later save adds none.
#[test]
fn a_corrupted_owner_file_is_copied_aside_at_load() {
    let owner = 45;
    let dir = world("corrupted-owner");
    let mut level = Level::default();
    store(&holding(owner, "minecraft:diamond", 5), &mut level, None);
    level.player_uuid = Some(uuid_ints(owner));
    level.write(&dir).unwrap();
    let file = path(&dir, owner);
    std::fs::copy(&file, file.with_extension("dat_old")).unwrap();
    // A valid `.dat` loads and makes no copy.
    let registry = || Arc::new(crate::gamerules::RuleRegistry::vanilla());
    let valid = Level::read_with_registry(&dir, registry()).unwrap();
    assert!(valid.singleplayer_file);
    assert!(backups(&dir, owner).is_empty());
    // The broken `.dat` is copied aside by the load itself, before any save,
    // and the readable `.dat_old` still loads.
    std::fs::write(&file, b"cut short").unwrap();
    let saved = Level::read_with_registry(&dir, registry()).unwrap();
    assert!(
        saved.singleplayer_file,
        "the `.dat_old` fallback still loads"
    );
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let kept = backups(&dir, owner);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"cut short");
    // The owner's save writes over the broken file without a second copy:
    // the load already copied these bytes aside.
    assert!(save_owner(&g, &mut Level::default(), &dir));
    assert_eq!(backups(&dir, owner).len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The named file loads for the owner, but their own file — the one their
/// saves write — is a different, unreadable file: `load_owner` copies that
/// one aside at load too, with the named file's precedence unchanged.
#[test]
fn a_corrupted_own_file_is_copied_aside_when_the_named_file_loads() {
    let owner = horizon_protocol::crypto::offline_uuid("Player46606");
    let dir = world("corrupted-own-named");
    save(&holding(owner, "minecraft:diamond", 5), &dir);
    let mut level = Level::default();
    store(&holding(owner, "minecraft:gold_ingot", 7), &mut level, None);
    level.write(&dir).unwrap();
    assert_ne!(ints_uuid(level.player_uuid.unwrap()), owner);
    std::fs::write(path(&dir, owner), b"cut short").unwrap();
    let registry = Arc::new(crate::gamerules::RuleRegistry::vanilla());
    let saved = Level::read_with_registry(&dir, registry).unwrap();
    assert!(saved.singleplayer_file);
    assert!(
        backups(&dir, owner).is_empty(),
        "the world opening backs up the named file, not the owner's own"
    );
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
    let kept = backups(&dir, owner);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"cut short");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Probe reads write nothing: a corrupted named player file is copied aside
/// only by an actual player load — not by the world list (`read_summary`),
/// not by a settings/feature-flag probe (`Level::read`, which the flag probes
/// read through), and not by the stem-compatibility question
/// (`world_gen_unstable`, a feature-flag probe) a world opening asks first.
#[test]
fn a_world_summary_read_does_not_copy_a_corrupted_player_file_aside() {
    let owner = 47;
    let dir = world("corrupted-summary");
    let mut level = Level::default();
    store(&holding(owner, "minecraft:diamond", 5), &mut level, None);
    level.player_uuid = Some(uuid_ints(owner));
    level.write(&dir).unwrap();
    let file = path(&dir, owner);
    std::fs::copy(&file, file.with_extension("dat_old")).unwrap();
    std::fs::write(&file, b"cut short").unwrap();
    assert!(Level::read_summary(&dir).is_some());
    assert!(
        backups(&dir, owner).is_empty(),
        "listing the world copies nothing aside"
    );
    assert!(Level::read(&dir).is_some());
    assert!(
        backups(&dir, owner).is_empty(),
        "a probe read copies nothing aside"
    );
    let _ = crate::save::world_gen_unstable(&dir);
    assert!(
        backups(&dir, owner).is_empty(),
        "a feature-flag probe copies nothing aside"
    );
    let registry = Arc::new(crate::gamerules::RuleRegistry::vanilla());
    assert!(Level::read_with_registry(&dir, registry).is_some());
    assert_eq!(backups(&dir, owner).len(), 1, "an actual load copies it");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `write_player` on a destination no load backed up (a legacy world's
/// `Data.Player` file) copies an unreadable file aside before replacing it;
/// a load that already copied it is not duplicated by the save.
#[test]
fn write_player_copies_aside_a_destination_no_load_backed_up() {
    // No load since the corruption: the save-side copy is the only one.
    let owner = 48;
    let dir = world("corrupted-write-player");
    let mut level = Level::default();
    store(&holding(owner, "minecraft:diamond", 5), &mut level, None);
    level.player_uuid = Some(uuid_ints(owner));
    level.write(&dir).unwrap();
    std::fs::write(path(&dir, owner), b"cut short").unwrap();
    assert!(backups(&dir, owner).is_empty());
    let mut writer = Level {
        player_uuid: Some(uuid_ints(owner)),
        ..Level::default()
    };
    writer.write_player(&dir).unwrap();
    let kept = backups(&dir, owner);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"cut short");
    std::fs::remove_dir_all(&dir).unwrap();
    // Loaded first (copy made at load): the save adds no second copy.
    let owner = 49;
    let dir = world("corrupted-write-player-loaded");
    let mut level = Level::default();
    store(&holding(owner, "minecraft:diamond", 5), &mut level, None);
    level.player_uuid = Some(uuid_ints(owner));
    level.write(&dir).unwrap();
    let file = path(&dir, owner);
    std::fs::copy(&file, file.with_extension("dat_old")).unwrap();
    std::fs::write(&file, b"cut short").unwrap();
    let registry = Arc::new(crate::gamerules::RuleRegistry::vanilla());
    let mut saved = Level::read_with_registry(&dir, registry).unwrap();
    let kept = backups(&dir, owner);
    assert_eq!(kept.len(), 1);
    // Move the known copy off any timestamp the save can generate.
    let earlier = file.with_file_name(format!("{}_corrupted_prior.dat", uuid_string(owner)));
    std::fs::rename(&kept[0], &earlier).unwrap();
    saved.write_player(&dir).unwrap();
    assert_eq!(backups(&dir, owner), vec![earlier]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_io_error_refuses_login_before_fallback_and_allows_a_later_join() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let mut level = Level {
        player_uuid: Some(uuid_ints(45)),
        ..Level::default()
    };
    level.write(world).unwrap();
    assert!(save(&holding(45, "minecraft:diamond", 5), world));
    let file = path(world, 45);
    let held = file.with_extension("held");
    std::fs::rename(&file, &held).unwrap();
    std::fs::create_dir(&file).unwrap();
    let fallback = file.with_extension("dat_old");
    let before = std::fs::read(&fallback).unwrap();
    let mut g = guest();
    g.uuid = 45;
    let error = try_load_disk(&mut g, world, &Default::default(), None, false).unwrap_err();
    assert!(error.to_string().contains(&file.display().to_string()));
    assert!(Level::try_read_with_registry(world, Default::default(), true).is_err());
    assert!(
        Level::try_read_with_registry(world, Default::default(), false)
            .unwrap()
            .is_some()
    );
    assert!(backups(world, 45).is_empty());
    assert_eq!(std::fs::read(&fallback).unwrap(), before);
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&held, &file).unwrap();
    assert!(try_load_disk(&mut g, world, &Default::default(), None, false).unwrap());
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
}

#[test]
fn non_compound_player_data_is_preserved_before_loading_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path(), 45);
    assert!(save(&holding(45, "minecraft:diamond", 5), dir.path()));
    write_dat(&file, Tag::Int(17)).unwrap();
    let before = std::fs::read(&file).unwrap();
    let mut g = guest();
    g.uuid = 45;
    assert!(load(&mut g, dir.path(), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let copies = backups(dir.path(), 45);
    assert_eq!(copies.len(), 1);
    assert_eq!(std::fs::read(&copies[0]).unwrap(), before);
}

/// `PlayerDataStorage.backup` copies without `REPLACE_EXISTING`: a file
/// already standing at the `_corrupted_<time>` destination (the stamp has
/// one-second resolution) is left alone, not truncated by the backup.
#[test]
fn a_planted_corrupted_backup_destination_is_not_clobbered() {
    let dir = world("corrupted-guest-planted");
    save(&holding(44, "minecraft:diamond", 5), &dir);
    let file = path(&dir, 44);
    let fallback = file.with_extension("dat_old");
    std::fs::copy(&file, &fallback).unwrap();
    let before = std::fs::read(&fallback).unwrap();
    std::fs::write(&file, b"cut short").unwrap();
    let players = file.parent().unwrap();
    let destination = players.join(format!(
        "{}_corrupted_2026-01-01_00-00-00.dat",
        uuid_string(44)
    ));
    std::fs::write(&destination, b"planted").unwrap();
    let mut g = guest();
    g.uuid = 44;
    let error = try_load_disk(&mut g, &dir, &Default::default(), None, false).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(first_item(&g), None, "the fallback must not be applied");
    assert!(!g.placed);
    assert_eq!(std::fs::read(&file).unwrap(), b"cut short");
    assert_eq!(std::fs::read(&fallback).unwrap(), before);
    assert_eq!(std::fs::read(destination).unwrap(), b"planted");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The dedup scan compares through the load's bounded reader: a source past
/// that bound (and a planted candidate backup of the same oversized bytes)
/// is not read whole to compare it, so the source is still copied aside by
/// the streaming copy, next to the planted file.
#[test]
fn an_oversized_corrupted_file_is_copied_aside_without_a_dedup_read() {
    let dir = world("corrupted-guest-oversized");
    save(&holding(46, "minecraft:diamond", 5), &dir);
    let file = path(&dir, 46);
    let oversized = horizon_core::nbt::Limits::saved().max_stored_bytes() as u64 + 1;
    std::fs::File::create(&file)
        .unwrap()
        .set_len(oversized)
        .unwrap();
    let planted = file.parent().unwrap().join(format!(
        "{}_corrupted_2000-01-01_00-00-00.dat",
        uuid_string(46)
    ));
    std::fs::File::create(&planted)
        .unwrap()
        .set_len(oversized)
        .unwrap();
    let mut g = guest();
    g.uuid = 46;
    assert!(!load(&mut g, &dir, &Default::default()));
    let kept = backups(&dir, 46);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(
        kept.iter()
            .any(|p| p != &planted && p.metadata().unwrap().len() == oversized),
        "{kept:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The owner's save writes their file once: its `.dat_old` is the file from before the save,
/// not a copy the same save wrote a moment before.
#[test]
fn the_owners_save_writes_their_file_once() {
    let owner = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("once");
    save(&holding(owner, "minecraft:diamond", 5), &dir);
    let mut level = Level::default();
    assert!(save_owner(
        &holding(owner, "minecraft:gold_ingot", 7),
        &mut level,
        &dir
    ));
    let items = |file: &Path| {
        let mut level = Level::default();
        level.read_player(&read_dat(file).unwrap());
        let mut g = guest();
        apply(&mut g, &level, &Default::default());
        first_item(&g).map(|(item, n)| (item.to_owned(), n))
    };
    let file = path(&dir, owner);
    assert_eq!(items(&file), Some(("minecraft:gold_ingot".into(), 7)));
    let old = file.with_extension("dat_old");
    assert_eq!(items(&old), Some(("minecraft:diamond".into(), 5)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_owner_leaving_saves_the_file_it_loads() {
    // The last autosave wrote both files with a diamond; the owner leaves
    // with gold and the game stops before the world's own save. The file
    // the owner loads holds the gold, as its own file does.
    let owner = horizon_protocol::crypto::offline_uuid("Player46606");
    let dir = world("leave");
    let mut level = Level::default();
    store(&holding(owner, "minecraft:diamond", 5), &mut level, None);
    level.write(&dir).unwrap();
    save(&holding(owner, "minecraft:diamond", 5), &dir);
    save_owner(&holding(owner, "minecraft:gold_ingot", 7), &mut level, &dir);
    let saved = Level::read(&dir).unwrap();
    let mut g = guest();
    g.uuid = owner;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
    let mut g = guest();
    g.uuid = owner;
    assert!(load(&mut g, &dir, &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:gold_ingot", 7)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_under_the_account_moves_an_offline_owners_files() {
    // A world older builds made names its player by the offline UUID: level.dat's
    // `singleplayer_uuid` and `players/data/<offline>.dat`. The first open under
    // the account moves the file, its `UUID` and level.dat's name.
    let old = horizon_protocol::crypto::offline_uuid("Player46606");
    let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("migrate");
    let mut level = Level {
        player_uuid: Some(uuid_ints(old)),
        ..Level::default()
    };
    store(&holding(old, "minecraft:diamond", 5), &mut level, None);
    level.write(&dir).unwrap();

    let mut read = Level::read(&dir).unwrap();
    assert!(migrate_owner(&dir, &mut read, old, new));
    let moved = read_dat(&path(&dir, new)).expect("the account's player file");
    assert_eq!(
        uuid_from_tag(moved.get("UUID")),
        Some(uuid_ints(new)),
        "the file is named after its UUID"
    );
    assert!(!path(&dir, old).exists(), "the offline file is gone");
    assert!(
        path(&dir, old).with_extension("dat_offline").exists(),
        "the offline file is kept as a backup"
    );
    let named = read_dat(&dir.join("level.dat")).unwrap();
    assert_eq!(
        uuid_from_tag(named.get("Data").and_then(|d| d.get("singleplayer_uuid"))),
        Some(uuid_ints(new))
    );
    // The owner finds the data as its own; the world opening's copy has it too.
    let saved = Level::read(&dir).unwrap();
    assert!(saved.singleplayer_file);
    let mut g = guest();
    g.uuid = new;
    assert!(load_owner(&mut g, &dir, Some(&saved), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn migration_compares_the_recovered_inventory_timestamp() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let (old, new) = (48, 49);
    let mut level = Level {
        player_uuid: Some(uuid_ints(old)),
        ..Level::default()
    };
    store(&holding(old, "minecraft:diamond", 5), &mut level, None);
    level.write(world).unwrap();
    let offline = path(world, old);
    let fallback = offline.with_extension("dat_old");
    std::fs::rename(&offline, &fallback).unwrap();
    std::fs::write(&offline, b"cut short").unwrap();
    assert!(save(&holding(new, "minecraft:emerald", 9), world));
    for (file, seconds) in [(fallback, 100), (path(world, new), 200), (offline, 300)] {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }
    let mut read = Level::read_with_registry(world, Default::default()).unwrap();
    assert!(try_migrate_owner(world, &mut read, old, new).unwrap());
    let mut g = guest();
    g.uuid = new;
    assert!(load_owner(&mut g, world, Some(&read), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:emerald", 9)));
}

#[test]
fn a_migration_keeps_the_newer_of_the_two_player_files() {
    // The account already played this world (its own file is newer than the
    // offline one level.dat still names): the newer file is the player's data.
    let old = horizon_protocol::crypto::offline_uuid("Player46606");
    let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("migrate-newer");
    let mut level = Level {
        player_uuid: Some(uuid_ints(old)),
        ..Level::default()
    };
    store(&holding(old, "minecraft:diamond", 5), &mut level, None);
    level.write(&dir).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    save(&holding(new, "minecraft:emerald", 9), &dir);

    let mut read = Level::read(&dir).unwrap();
    assert!(migrate_owner(&dir, &mut read, old, new));
    let moved = read_dat(&path(&dir, new)).unwrap();
    assert_eq!(uuid_from_tag(moved.get("UUID")), Some(uuid_ints(new)));
    assert!(!path(&dir, old).exists());
    let mut g = guest();
    g.uuid = new;
    assert!(load_owner(&mut g, &dir, Some(&read), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:emerald", 9)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_world_without_an_owner_still_moves_the_offline_file() {
    // A server world or a Realms download has no `singleplayer_uuid`; its owner's
    // player file is still named by the offline UUID and is the owner's.
    let old = horizon_protocol::crypto::offline_uuid("Player46606");
    let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("migrate-ownerless");
    let mut level = Level {
        player_uuid: Some(uuid_ints(old)),
        ..Level::default()
    };
    store(&holding(old, "minecraft:diamond", 5), &mut level, None);
    level.write(&dir).unwrap();
    let mut root = read_dat(&dir.join("level.dat")).unwrap();
    if let Tag::Compound(root) = &mut root
        && let Some(Tag::Compound(data)) = root.get_mut(&"Data".into())
    {
        data.remove(&"singleplayer_uuid".into());
    }
    write_dat(&dir.join("level.dat"), root).unwrap();

    let mut read = Level::read(&dir).unwrap();
    assert_eq!(read.player_uuid, None);
    assert!(migrate_owner(&dir, &mut read, old, new));
    assert!(path(&dir, new).is_file());
    assert!(!path(&dir, old).exists());
    assert_eq!(read.player_uuid, Some(uuid_ints(new)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_migration_leaves_another_accounts_world_alone() {
    let other = horizon_protocol::crypto::offline_uuid("Player46606");
    let old = horizon_protocol::crypto::offline_uuid("Alex");
    let new = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("migrate-foreign");
    let mut level = Level {
        player_uuid: Some(uuid_ints(other)),
        ..Level::default()
    };
    store(&holding(other, "minecraft:diamond", 5), &mut level, None);
    level.write(&dir).unwrap();
    let before = read_dat(&dir.join("level.dat")).unwrap();

    let mut read = Level::read(&dir).unwrap();
    assert!(!migrate_owner(&dir, &mut read, old, new));
    assert_eq!(read_dat(&dir.join("level.dat")).unwrap(), before);
    assert!(!path(&dir, new).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn saved_body() -> SavedBody {
    SavedBody {
        fire_ticks: -20,
        air: 300,
        fall_distance: 0.0,
        velocity: [0.0; 3],
        food_exhaustion: 0.0,
        food_tick_timer: 0,
        hurt_time: 0,
        ticks_frozen: 0,
        tick_count: 0,
        invulnerable: false,
        invulnerable_time: 0,
        no_gravity: false,
        impulse: Default::default(),
        spawn_extra_particles_on_fall: false,
    }
}

#[test]
fn a_saved_burn_and_fall_come_back() {
    // A player saved burning in mid-fall (#1323, #1327): Entity.saveWithoutId's
    // Fire, Air and fall_distance, read back for the next body.
    let mut g = guest();
    g.loaded_body = Some(SavedBody {
        fire_ticks: 96,
        air: 250,
        fall_distance: 9.5,
        ..saved_body()
    });
    let (_, back) = round_trip(&g);
    assert_eq!(back.loaded_body, g.loaded_body);
}

/// The file's `HurtTime`, `DeathTime` and `SleepTimer` are the live ones, not those it was
/// loaded with, and the first two come back.
#[test]
fn live_hurt_death_and_sleep_times_are_saved() {
    let mut g = guest();
    g.saved = Some(Tag::compound([
        ("HurtTime", Tag::Short(9)),
        ("DeathTime", Tag::Short(9)),
        ("SleepTimer", Tag::Short(9)),
    ]));
    g.loaded_body = Some(SavedBody {
        hurt_time: 4,
        ..saved_body()
    });
    g.sleep_timer = 7;
    g.death_time = 15;
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("HurtTime"), Some(&Tag::Short(4)));
    assert_eq!(tag.get("DeathTime"), Some(&Tag::Short(15)));
    assert_eq!(tag.get("SleepTimer"), Some(&Tag::Short(7)));
    assert_eq!(back.death_time, 15);
    assert_eq!(back.loaded_body, g.loaded_body);

    // Between two bodies, the values the next one takes over.
    g.loaded_body = None;
    g.carried_hurt_time = 6;
    g.carried_hunger = Some((2.5, 30));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("HurtTime"), Some(&Tag::Short(6)));
    assert_eq!(tag.get("DeathTime"), Some(&Tag::Short(15)));
    let body = back.loaded_body.unwrap();
    assert_eq!((body.food_exhaustion, body.food_tick_timer), (2.5, 30));
}

/// arismoko/horizon#916, coderabbit: a guest's `Invulnerable` flag and its window ride
/// the file as the host's own do — saved with the body, read back for
/// the next one; a window closed since goes.
#[test]
fn a_saved_flag_and_window_come_back() {
    let mut g = guest();
    g.loaded_body = Some(SavedBody {
        invulnerable: true,
        invulnerable_time: 41,
        ..saved_body()
    });
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("Invulnerable"), Some(&Tag::Byte(1)));
    assert_eq!(tag.get("invulnerable_time"), Some(&Tag::Int(41)));
    assert_eq!(back.loaded_body, g.loaded_body);
    // Closed since the file was written: the window's key goes, the
    // flag stays.
    let mut g = back;
    g.loaded_body.as_mut().unwrap().invulnerable_time = 0;
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("invulnerable_time"), None);
    assert_eq!(tag.get("Invulnerable"), Some(&Tag::Byte(1)));
    assert_eq!(back.loaded_body, g.loaded_body);
}

/// `ServerPlayer`'s `spawn_extra_particles_on_fall` rides the guest's body
/// as the host's does: saved with it, read back for the next body.
#[test]
fn a_saved_fall_particles_flag_comes_back_for_the_next_body() {
    let mut g = guest();
    g.loaded_body = Some(SavedBody {
        fall_distance: 4.0,
        spawn_extra_particles_on_fall: true,
        ..saved_body()
    });
    let (tag, back) = round_trip(&g);
    assert_eq!(
        tag.get("spawn_extra_particles_on_fall"),
        Some(&Tag::Byte(1))
    );
    assert_eq!(back.loaded_body, g.loaded_body);
    let mut g = back;
    g.loaded_body
        .as_mut()
        .unwrap()
        .spawn_extra_particles_on_fall = false;
    let (tag, back) = round_trip(&g);
    assert_eq!(
        tag.get("spawn_extra_particles_on_fall"),
        Some(&Tag::Byte(0))
    );
    assert_eq!(back.loaded_body, g.loaded_body);
}

/// Store, write, read and apply a guest's file, as a server does between a
/// leave and the next join.
fn round_trip(g: &Guest) -> (Tag, Guest) {
    let mut level = Level::default();
    store(g, &mut level, None);
    let tag = level.player_tag();
    let mut read = Level::default();
    read.read_player(&tag);
    read.player_extra = Some(tag.clone());
    let mut back = guest();
    apply(&mut back, &read, &Default::default());
    (tag, back)
}

/// #11193: a player who saved while gliding comes back gliding, as
/// LivingEntity.addAdditionalSaveData's FallFlying and the flag
/// readAdditionalSaveData sets from it have it.
#[test]
fn a_saved_glide_comes_back() {
    let mut g = guest();
    g.fall_flying = true;
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("FallFlying"), Some(&Tag::Byte(1)));
    assert!(back.fall_flying);
    let (tag, back) = round_trip(&guest());
    assert_eq!(tag.get("FallFlying"), Some(&Tag::Byte(0)));
    assert!(!back.fall_flying);
}

/// `LivingEntity.addAdditionalSaveData` writes `sleeping_pos` while the
/// player sleeps and `readAdditionalSaveData` puts them back asleep in
/// the bed: a player saved in bed loads in bed, and an awake player's
/// save carries no stale bed.
#[test]
fn a_saved_sleep_comes_back() {
    let mut g = guest();
    g.bed = Some([3, 64, -7]);
    g.sleeping = true;
    let (tag, back) = round_trip(&g);
    assert_eq!(
        tag.get("sleeping_pos"),
        Some(&Tag::IntArray(vec![3, 64, -7]))
    );
    assert_eq!(back.bed, Some([3, 64, -7]));
    assert!(back.sleeping);
    // Awake: no key, however the file being written over held one.
    let mut awake = guest();
    awake.saved = Some(Tag::compound([(
        "sleeping_pos",
        Tag::IntArray(vec![3, 64, -7]),
    )]));
    let (tag, back) = round_trip(&awake);
    assert_eq!(tag.get("sleeping_pos"), None);
    assert_eq!(back.bed, None);
    assert!(!back.sleeping);
}

/// A `sleeping_pos` that is not a 3-int array leaves the player awake.
#[test]
fn a_malformed_sleeping_pos_loads_awake() {
    let mut level = Level::default();
    store(&guest(), &mut level, None);
    let mut tag = level.player_tag();
    put(&mut tag, "sleeping_pos", Tag::IntArray(vec![3, 64]));
    let mut read = Level::default();
    read.read_player(&tag);
    assert_eq!(read.sleeping_pos, None);
    let mut back = guest();
    apply(&mut back, &read, &Default::default());
    assert_eq!(back.bed, None);
    assert!(!back.sleeping);
}

/// `getBooleanOr` takes any numeric tag: an int `FallFlying` from
/// another writer still starts the glide.
#[test]
fn a_numeric_fall_flying_reads_as_a_glide() {
    let mut level = Level::default();
    store(&guest(), &mut level, None);
    let mut tag = level.player_tag();
    put(&mut tag, "FallFlying", Tag::Int(1));
    let mut read = Level::default();
    read.read_player(&tag);
    assert!(read.fall_flying);
}

#[test]
fn a_saved_motion_comes_back() {
    // Entity.saveWithoutId writes Motion, the delta movement, as it is;
    // Entity.load reads each component back, as 0 when it is over 10.
    let mut g = guest();
    g.loaded_body = Some(SavedBody {
        velocity: [0.25, -0.0784, 12.5],
        ..saved_body()
    });
    let (tag, back) = round_trip(&g);
    let mut read = Level::default();
    read.read_player(&tag);
    assert_eq!(read.motion, [0.25, -0.0784, 12.5]);
    assert_eq!(
        back.loaded_body.expect("a body").velocity,
        [0.25, -0.0784, 0.0]
    );
}

/// `Entity.load` reads a player's `Fire` with `getShortOr` too: an int
/// 40000 in the player file is -25536, not half an hour of burning.
#[test]
fn a_players_saved_fire_is_narrowed_to_a_short() {
    for (saved, expected) in [(Tag::Int(40000), -25536), (Tag::Short(60), 60)] {
        let level = Level {
            player_extra: Some(Tag::compound([("Fire", saved)])),
            ..Level::default()
        };
        let mut g = guest();
        apply(&mut g, &level, &Default::default());
        assert_eq!(g.loaded_body.expect("a body").fire_ticks, expected);
    }
}

#[test]
fn a_saved_exhaustion_and_food_timer_come_back() {
    // FoodData.addAdditionalSaveData writes foodExhaustionLevel (a float)
    // and foodTickTimer (an int) with the food level and saturation.
    let mut g = guest();
    g.loaded_body = Some(SavedBody {
        food_exhaustion: 2.75,
        food_tick_timer: 37,
        hurt_time: 0,
        ..saved_body()
    });
    let (tag, back) = round_trip(&g);
    assert_eq!(
        tag.get("foodExhaustionLevel"),
        Some(&Tag::Float(2.75f32.to_bits()))
    );
    assert_eq!(tag.get("foodTickTimer"), Some(&Tag::Int(37)));
    let body = back.loaded_body.expect("a body");
    assert_eq!((body.food_exhaustion, body.food_tick_timer), (2.75, 37));
}

#[test]
fn the_previous_game_mode_is_kept_and_saved() {
    // ServerPlayerGameMode.changeGameModeForPlayer: the mode left becomes
    // the previous one, and the mode in use changes nothing.
    // ServerPlayer.addAdditionalSaveData writes previousPlayerGameType (an
    // int) only when there is one.
    let mut g = guest();
    assert_eq!(g.previous_game_mode, None);
    let (tag, _) = round_trip(&g);
    assert_eq!(tag.get("previousPlayerGameType"), None);
    g.change_game_mode(1);
    assert_eq!((g.game_mode, g.previous_game_mode), (1, Some(0)));
    g.change_game_mode(1);
    assert_eq!((g.game_mode, g.previous_game_mode), (1, Some(0)));
    g.change_game_mode(3);
    assert_eq!((g.game_mode, g.previous_game_mode), (3, Some(1)));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("previousPlayerGameType"), Some(&Tag::Int(1)));
    assert_eq!((back.game_mode, back.previous_game_mode), (3, Some(1)));
}

#[test]
fn a_saved_freeze_comes_back_and_a_thaw_clears_it() {
    // Entity.saveWithoutId writes TicksFrozen (an int) only when it is
    // above 0; Entity.load reads it with 0 for a missing key.
    let frozen = |ticks| SavedBody {
        ticks_frozen: ticks,
        ..saved_body()
    };
    let mut g = guest();
    g.loaded_body = Some(frozen(120));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("TicksFrozen"), Some(&Tag::Int(120)));
    assert_eq!(back.loaded_body.expect("a body").ticks_frozen, 120);
    // Thawed since: the file the guest came from still says 120, and the
    // key goes.
    let mut g = back;
    g.loaded_body = Some(frozen(0));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("TicksFrozen"), None);
    assert_eq!(back.loaded_body.expect("a body").ticks_frozen, 0);
}

#[test]
fn a_saved_no_gravity_comes_back_and_a_thaw_clears_it() {
    // Entity.saveWithoutId writes NoGravity only while it is set; the
    // key goes once it clears, as Entity.load reads it back.
    let flying = |no_gravity| SavedBody {
        no_gravity,
        ..saved_body()
    };
    let mut g = guest();
    g.loaded_body = Some(flying(true));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("NoGravity"), Some(&Tag::Byte(1)));
    assert!(back.loaded_body.expect("a body").no_gravity);
    // Gravity restored since: the key goes.
    let mut g = back;
    g.loaded_body = Some(flying(false));
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("NoGravity"), None);
    assert!(!back.loaded_body.expect("a body").no_gravity);
}

#[test]
fn post_effects_are_saved_with_the_player() {
    // ServerPlayer.addAdditionalSaveData's `post_effects`, in order; none
    // is an empty list, and a cleared list does not come back from an
    // older file's copy.
    let mut g = guest();
    g.post_effects = vec!["minecraft:invert".into(), "pack:glow".into()];
    let mut level = Level::default();
    store(&g, &mut level, None);
    let tag = level.player_tag();
    let mut read = Level::default();
    read.read_player(&tag);
    read.player_extra = Some(tag);
    let mut back = guest();
    apply(&mut back, &read, &Default::default());
    assert_eq!(back.post_effects, g.post_effects);
    // The cleared list is written over the loaded file.
    g.post_effects.clear();
    store(&g, &mut read, None);
    let tag = read.player_tag();
    assert!(matches!(
        tag.get("post_effects"),
        Some(horizon_core::nbt::Tag::List(l)) if l.is_empty()
    ));
}

/// The resources the prepared game data holds, for a body to breathe with.
fn resources() -> Option<(crate::assets::Assets, crate::motion::MotionResources)> {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("movement-properties.nbt").exists() {
        return None;
    }
    let assets = crate::assets::Assets::load(&root).ok()?;
    let resources = crate::motion::MotionResources::load(&root, &assets).ok()?;
    Some((assets, resources))
}

/// A body at scale 0.1 with a permanent +0.4 on its step height, such as
/// a command or a datapack gives.
fn small_body(resources: &crate::motion::MotionResources) -> crate::motion::PlayerMotion {
    use horizon_world::attributes::{Modifier, Operation};
    let mut m = crate::motion::PlayerMotion::new(resources, horizon_core::geometry::Vec3::ZERO)
        .expect("a body");
    let key = m.attributes.key("minecraft:scale").unwrap();
    let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
    m.attributes
        .edit(&handle, |a, o| a.set_base_value(0.1, o))
        .unwrap();
    let key = m.attributes.key("minecraft:step_height").unwrap();
    let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
    let step = Modifier::new("test:step", 0.4, Operation::AddValue).unwrap();
    m.attributes
        .edit(&handle, |a, o| a.add_permanent(step, o))
        .unwrap();
    m
}

#[test]
fn a_new_body_takes_the_scale_of_the_old_one() {
    // #3684: ServerPlayer.restoreFrom copies the base values to the body
    // that follows a death (assignBaseValues) and, for the same player in
    // another level, the permanent modifiers too (assignPermanentModifiers).
    // The body Horizon made on a respawn or a level change started from
    // the defaults: a player at /attribute scale 0.1 was 1.0 again.
    let Some((_assets, resources)) = resources() else {
        eprintln!("skipped: prepared resources unavailable");
        return;
    };
    let next = |g: &Guest| {
        let mut m =
            crate::motion::PlayerMotion::new(&resources, horizon_core::geometry::Vec3::ZERO)
                .expect("a body");
        m.apply_saved_attributes(g.carried_attributes.as_ref())
            .unwrap();
        m
    };
    for (restore_all, step) in [(false, 0.6), (true, 1.0)] {
        let mut g = guest();
        g.motion = Some(Box::new(small_body(&resources)));
        g.new_body(restore_all);
        assert!(g.motion.is_none());
        let mut m = next(&g);
        assert_eq!(m.attribute("minecraft:scale").unwrap(), 0.1);
        assert!((m.attribute("minecraft:step_height").unwrap() - step).abs() < 1e-9);
        // The tick that follows rebuilds the box at that scale.
        m.refresh_attributes().unwrap();
        assert_eq!(m.dimensions.width, 0.6 * 0.1);
        assert_eq!(m.dimensions.height, 1.8 * 0.1);
    }
    // No body before: nothing to hand over.
    let mut g = guest();
    g.new_body(true);
    assert!(g.carried_attributes.is_none());
}

#[test]
fn a_player_between_two_bodies_saves_the_attributes_the_next_one_takes() {
    // #3684: logging out after a respawn, before the new body has ticked,
    // must not write the file's older list over the scale.
    let Some((_assets, resources)) = resources() else {
        eprintln!("skipped: prepared resources unavailable");
        return;
    };
    let mut g = guest();
    g.motion = Some(Box::new(small_body(&resources)));
    g.new_body(false);
    let mut level = Level::default();
    store(&g, &mut level, None);
    let tag = level.player_tag();
    let mut read = Level::default();
    read.read_player(&tag);
    read.player_extra = Some(tag);
    let mut back = crate::motion::PlayerMotion::new(&resources, horizon_core::geometry::Vec3::ZERO)
        .expect("a body");
    back.apply_saved_attributes(read.player_extra.as_ref().and_then(|t| t.get("attributes")))
        .unwrap();
    assert_eq!(back.attribute("minecraft:scale").unwrap(), 0.1);
}

#[test]
fn a_saved_air_comes_back() {
    // A player saved underwater (#1321): the file keeps the remaining air
    // (Entity.saveWithoutId's Air), and the body that comes back breathes
    // on it instead of starting with a full supply.
    let Some((_assets, resources)) = resources() else {
        eprintln!("skipped the air round trip: prepared resources unavailable");
        return;
    };
    let mut g = guest();
    let mut motion =
        crate::motion::PlayerMotion::new(&resources, horizon_core::geometry::Vec3::ZERO)
            .expect("a body");
    motion.air = 99;
    g.motion = Some(Box::new(motion));
    let (_, back) = round_trip(&g);
    assert_eq!(back.loaded_body.expect("a body").air, 99);
}

#[test]
fn a_saved_root_vehicle_comes_back() {
    // A player saved riding a horse (#1474): the file holds the vehicle
    // (ServerPlayer.saveParentVehicle's RootVehicle {Attach, Entity}),
    // and the next login spawns it and rides it again.
    let vehicle = [1, 2, 3, 4];
    let horse = Tag::compound([
        ("id", Tag::String("minecraft:horse".into())),
        ("UUID", Tag::IntArray(vehicle.to_vec())),
    ]);
    let root = Tag::compound([
        ("Attach", Tag::IntArray(vehicle.to_vec())),
        ("Entity", horse),
    ]);
    let g = guest();
    let mut level = Level::default();
    store(&g, &mut level, Some(root.clone()));
    let tag = level.player_tag();
    assert_eq!(tag.get("RootVehicle"), Some(&root));
    let mut read = Level::default();
    read.read_player(&tag);
    read.player_extra = Some(tag);
    let mut back = guest();
    apply(&mut back, &read, &Default::default());
    assert_eq!(back.saved_vehicle, Some(vehicle));
    // Saved again before the horse is back, the file keeps it whole.
    let mut again = Level::default();
    store(&back, &mut again, None);
    assert_eq!(again.player_tag().get("RootVehicle"), Some(&root));
}

#[test]
fn provenance_disabled_player_saves_scrub_unrestored_vehicle_cargo() {
    use horizon_core::provenance::{STACK_ID_NBT_KEY, StackId};

    let dir = tempfile::tempdir().unwrap();
    let mut player = guest();
    let vehicle = [1, 2, 3, 4];
    let mut cargo = ItemStack::new("minecraft:diamond_sword", 1);
    cargo.stack_id = StackId::new(12, 37);
    let item = maybe_disk_codec(true, || crate::save::item_to_nbt(&cargo));
    let boat = |cargo| {
        Tag::compound([
            ("id", Tag::String("minecraft:oak_chest_boat".into())),
            ("UUID", Tag::IntArray(vehicle.to_vec())),
            ("Items", Tag::List(vec![cargo])),
        ])
    };
    let root = |cargo| {
        Tag::compound([
            ("Attach", Tag::IntArray(vehicle.to_vec())),
            ("Entity", boat(cargo)),
        ])
    };
    player.saved_vehicle = Some(vehicle);
    player.saved = Some(Tag::compound([("RootVehicle", root(item.clone()))]));

    let expected = root(crate::save::item_to_nbt(&cargo));
    let file = path(dir.path(), player.uuid);
    for mode in 0..4 {
        assert!(save_disk(&player, dir.path(), true));
        assert!(item.get(STACK_ID_NBT_KEY).is_some());
        assert_eq!(
            read_dat(&file).unwrap().get("RootVehicle"),
            Some(&root(item.clone()))
        );

        let mut loaded = guest();
        assert!(load(&mut loaded, dir.path(), &Default::default()));
        assert_eq!(loaded.saved_vehicle, Some(vehicle));
        match mode {
            0 => assert!(save(&loaded, dir.path())),
            1 => save_now(&loaded, dir.path()).unwrap(),
            2 => {
                let mut autosaves = Autosaves::default();
                autosaves.enqueue(&loaded, dir.path());
                assert_eq!(autosaves.completed(true).len(), 1);
            }
            _ => {
                // Main's `save_owner` writes the file once; its `.dat_old` is the previous
                // (ledger-on) file, so only the written file is checked, below.
                assert!(save_owner(&loaded, &mut Level::default(), dir.path()));
            }
        }
        assert_eq!(read_dat(&file).unwrap().get("RootVehicle"), Some(&expected));
    }
}

fn abilities(g: &Guest) -> (i8, f32) {
    match g.abilities_packet() {
        horizon_protocol::packets::play::Clientbound::PlayerAbilities(p) => {
            (p.flags, p.flying_speed)
        }
        other => panic!("not the abilities: {other:?}"),
    }
}

/// The stored abilities go out in every abilities packet (a game mode
/// change's, a respawn's), are saved as vanilla's `abilities` and come back
/// when the player does; the mode's flags are set again as they are placed,
/// the speeds and creative flight are kept; a file without them is vanilla's.
#[test]
fn the_stored_abilities_are_sent_kept_and_saved() {
    let dir = world("fly-speed");
    let mut g = guest();
    assert_eq!(abilities(&g).1, 0.05);
    g.abilities.flying_speed = 2.5;
    g.abilities.walking_speed = 0.3;
    g.game_mode = 1;
    g.abilities.update_for_mode(1);
    g.abilities.flying = true;
    assert_eq!(abilities(&g), (1 | 2 | 4 | 8, 2.5));
    g.game_mode = 0;
    g.abilities.update_for_mode(0);
    assert_eq!(abilities(&g), (0, 2.5));
    g.abilities.may_build = false;
    g.abilities.instabuild = true;
    save(&g, &dir);
    let tag = read_dat(&path(&dir, g.uuid)).unwrap();
    let saved = |key: &str| tag.get("abilities").and_then(|a| a.get(key)).cloned();
    assert_eq!(saved("flySpeed"), Some(Tag::Float(2.5f32.to_bits())));
    assert_eq!(saved("walkSpeed"), Some(Tag::Float(0.3f32.to_bits())));
    assert_eq!(saved("mayBuild"), Some(Tag::Byte(0)));
    assert_eq!(saved("instabuild"), Some(Tag::Byte(1)));
    let mut back = guest();
    assert!(load(&mut back, &dir, &Default::default()));
    assert_eq!(
        (back.abilities.flying_speed, back.abilities.walking_speed),
        (2.5, 0.3)
    );
    // Placed in survival: the mode's flags win over the file's.
    assert!(back.abilities.may_build && !back.abilities.instabuild);
    // A vanilla file's own speed is read, and one without is 0.05.
    let mut level = Level::default();
    level.read_player(&Tag::compound([(
        "abilities",
        Tag::compound([("flySpeed", Tag::Float(0.1f32.to_bits()))]),
    )]));
    let mut other = guest();
    apply(&mut other, &level, &Default::default());
    assert_eq!(other.abilities.flying_speed, 0.1);
    level.read_player(&Tag::compound([(
        "abilities",
        Tag::Compound(Default::default()),
    )]));
    apply(&mut other, &level, &Default::default());
    assert_eq!(other.abilities.flying_speed, 0.05);
    assert_eq!(other.abilities.walking_speed, 0.1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_world_without_singleplayer_uuid_gives_the_owner_a_new_player_not_anothers() {
    // A world from a vanilla server: no `singleplayer_uuid`, and the players' files are other
    // people's. The owner has none: vanilla starts them new (PlayerList.loadPlayerData).
    let owner = horizon_protocol::crypto::offline_uuid("Owner");
    let friend = horizon_protocol::crypto::offline_uuid("Friend");
    let dir = world("server-world");
    save(&holding(friend, "minecraft:netherite_ingot", 9), &dir);
    let mut level = Level::default();
    level.write(&dir).unwrap();
    let _ = std::fs::remove_file(dir.join("level.dat_old"));
    let mut tag = read_dat(&dir.join("level.dat")).unwrap();
    if let Some(Tag::Compound(data)) = tag.get_mut("Data") {
        data.remove(&"singleplayer_uuid".into());
    }
    write_dat(&dir.join("level.dat"), tag).unwrap();
    let read = Level::read(&dir).unwrap();
    let mut g = holding(owner, "minecraft:dirt", 1);
    g.inventory[0] = None;
    let known = load_owner(&mut g, &dir, Some(&read), &Default::default());
    assert!(!known, "the owner has not been here before");
    assert_eq!(first_item(&g), None, "no inventory of the friend's");
    // The owner's save names the owner, and leaves the friend's file alone.
    let before = std::fs::read(path(&dir, friend)).unwrap();
    let mut level = read;
    save_owner(&g, &mut level, &dir);
    assert_eq!(level.player_uuid, Some(uuid_ints(owner)));
    assert_eq!(std::fs::read(path(&dir, friend)).unwrap(), before);
    assert!(exists(&dir, owner));
}

#[test]
fn a_downloaded_realms_world_finds_the_accounts_player_file() {
    // `FileDownload.untarGzipArchive` drops `singleplayer_uuid`; the Realm's player
    // file is named by the account's UUID (the Realm authenticated them). The owner
    // loads it instead of starting a new player.
    let account = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let dir = world("download");
    save(&holding(account, "minecraft:diamond", 5), &dir);
    let mut level = Level::default();
    level.write_without_player(&dir).unwrap();
    let mut tag = read_dat(&dir.join("level.dat")).unwrap();
    if let Some(Tag::Compound(data)) = tag.get_mut("Data") {
        data.remove(&"singleplayer_uuid".into());
    }
    write_dat(&dir.join("level.dat"), tag).unwrap();
    let read = Level::read(&dir).unwrap();
    assert_eq!(read.player_uuid, None);
    let mut g = guest();
    g.uuid = account;
    assert!(load_owner(&mut g, &dir, Some(&read), &Default::default()));
    assert_eq!(first_item(&g), Some(("minecraft:diamond", 5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #20903 `PlayerDataStorage.load`: a guest's file saved by 1.20.2, in a world whose level.dat is
/// current, is upgraded as it loads: its stacks keep their counts and damage instead of being
/// read with 26.3's `count` and `components` rules.
#[test]
fn an_older_player_file_is_upgraded_as_it_loads() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    // `Count` and `tag.Damage`, the format before item components.
    let old = horizon_core::nbt::parse_snbt(
        "{DataVersion: 3578, Pos: [0.5d, 64.0d, 0.5d], Inventory: [\
         {Slot: 0b, id: \"minecraft:diamond\", Count: 5b}, \
         {Slot: 1b, id: \"minecraft:diamond_sword\", Count: 1b, tag: {Damage: 5}}]}",
    )
    .unwrap()
    .0;
    let file = path(&dir, 9);
    write_dat(&file, old).unwrap();
    let check_inventory = || {
        let mut g = guest();
        g.uuid = 9;
        assert!(load(&mut g, &dir, &Default::default()));
        let slot = |i: usize| {
            let s = g.inventory[i].as_ref().expect("a stack");
            (s.item.to_string(), s.count, s.damage)
        };
        assert_eq!(slot(0), ("minecraft:diamond".to_owned(), 5, 0));
        assert_eq!(slot(1), ("minecraft:diamond_sword".to_owned(), 1, 5));
    };
    check_inventory();

    // A real upgrade skips the broken primary and leaves the older fallback
    // for the same read-time item conversion on the next join.
    let fallback = file.with_extension("dat_old");
    std::fs::rename(&file, &fallback).unwrap();
    let before = std::fs::read(&fallback).unwrap();
    let broken = &before[..before.len() / 2];
    std::fs::write(&file, broken).unwrap();
    write_dat(
        &dir.join("level.dat"),
        Tag::compound([("Data", Tag::compound([("DataVersion", Tag::Int(5136))]))]),
    )
    .unwrap();
    crate::save::upgrade_older_world(&dir).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), broken);
    assert_eq!(std::fs::read(&fallback).unwrap(), before);
    check_inventory();
    let kept = backups(&dir, 9);
    assert_eq!(kept.len(), 1);
    assert_eq!(std::fs::read(&kept[0]).unwrap(), broken);
}

/// #20903: migrating an offline owner's older player file upgrades it as it
/// moves, so the account's file and the loaded player keep their counts and
/// damage instead of the raw old format being written back.
#[test]
fn migrating_an_older_owner_file_upgrades_it_as_it_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let old_uuid = horizon_protocol::crypto::offline_uuid("Player46606");
    let new_uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    // `Count` and `tag.Damage`, the format before item components.
    let old_file = horizon_core::nbt::parse_snbt(
        "{DataVersion: 3578, Pos: [0.5d, 64.0d, 0.5d], Inventory: [\
         {Slot: 0b, id: \"minecraft:diamond\", Count: 5b}, \
         {Slot: 1b, id: \"minecraft:diamond_sword\", Count: 1b, tag: {Damage: 5}}]}",
    )
    .unwrap()
    .0;
    write_dat(&path(&dir, old_uuid), old_file).unwrap();
    let mut level = Level {
        player_uuid: Some(uuid_ints(old_uuid)),
        ..Level::default()
    };
    assert!(migrate_owner(&dir, &mut level, old_uuid, new_uuid));
    assert_eq!(
        level.inventory,
        vec![
            (0, "minecraft:diamond".to_owned(), 5, 0),
            (1, "minecraft:diamond_sword".to_owned(), 1, 5),
        ]
    );
    let moved = read_dat(&path(&dir, new_uuid)).expect("the account's player file");
    assert_eq!(
        moved.get("DataVersion"),
        Some(&Tag::Int(horizon_world::DATA_VERSION))
    );
    assert_eq!(uuid_from_tag(moved.get("UUID")), Some(uuid_ints(new_uuid)));
}

/// #20845: LivingEntity's impulse context rides the player's file. A wind-charge
/// launch saved mid-air comes back measuring its fall from the impact point, and once
/// the context has ended the file's old point is not written back.
#[test]
fn a_saved_impulse_context_comes_back_and_an_ended_one_leaves_no_impact_point() {
    use horizon_core::geometry::Vec3;
    use horizon_world::living_fall::ImpulseContext;
    let d = |v: f64| Tag::Double(v.to_bits());
    let impact = Tag::List(vec![d(3.5), d(80.0), d(-2.5)]);
    let vanilla = Tag::compound([
        ("current_impulse_context_reset_grace_time", Tag::Int(12)),
        ("current_explosion_impact_pos", impact.clone()),
    ]);
    let mut level = Level::default();
    level.read_player(&vanilla);
    level.player_extra = Some(vanilla);
    let mut g = guest();
    apply(&mut g, &level, &Default::default());
    let launched = ImpulseContext {
        reset_grace_time: 12,
        impact_position: Some(Vec3::new(3.5, 80.0, -2.5)),
    };
    assert_eq!(g.loaded_body.unwrap().impulse, launched);
    let (tag, back) = round_trip(&g);
    assert_eq!(back.loaded_body.unwrap().impulse, launched);
    assert_eq!(tag.get("current_explosion_impact_pos"), Some(&impact));
    // The context ended (a landing reset it): the key goes, as storeNullable leaves out null.
    g.loaded_body.as_mut().unwrap().impulse.reset();
    let (tag, back) = round_trip(&g);
    assert_eq!(tag.get("current_explosion_impact_pos"), None);
    assert_eq!(
        tag.get("current_impulse_context_reset_grace_time"),
        Some(&Tag::Int(0))
    );
    assert_eq!(back.loaded_body.unwrap().impulse, ImpulseContext::default());
}

#[test]
fn saved_player_items_are_decoded_against_the_worlds_registry() {
    let dir = tempfile::tempdir().unwrap();
    assert!(save(&holding(45, "minecraft:diamond", 5), dir.path()));
    let file = path(dir.path(), 45);
    let mut tag = crate::save::read_player_dat(&file).unwrap();
    let Tag::Compound(player) = &mut tag else {
        panic!("player data must be a compound");
    };
    let egg = r#"{Slot:0b,id:"minecraft:bat_spawn_egg",count:3,components:{"minecraft:entity_data":{id:"Bat"}}}"#;
    player.insert(
        "Inventory".into(),
        Tag::List(vec![horizon_core::nbt::parse_snbt(egg).unwrap().0]),
    );
    write_dat(&file, tag).unwrap();
    let mut g = guest();
    g.uuid = 45;
    let registry = Default::default();
    assert!(
        try_load_disk(
            &mut g,
            dir.path(),
            &Default::default(),
            Some(&registry),
            false
        )
        .unwrap()
    );
    assert_eq!(first_item(&g), Some(("minecraft:bat_spawn_egg", 3)));
    let saved = player_tag(&g);
    let Some(Tag::List(inventory)) = saved.get("Inventory") else {
        panic!("saved inventory");
    };
    assert_eq!(inventory[0].get("components"), None);
}
