// Included in persist::tests to keep existing test paths stable.
#[test]
#[ignore = "daily"]
fn deferred_position_records_do_not_resurrect_a_rejected_duplicate_uuid() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let source = (32, 48);
        game.world.chunks.clear();
        game.world
            .chunks
            .insert(source, Arc::new(Chunk::empty(source.0, source.1)));
        let uuid = [2469, 0, 0, 2];
        let live = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            (
                "Pos",
                Tag::List(
                    [512.0f64, 200.0, 768.0]
                        .into_iter()
                        .map(|value| Tag::Double(value.to_bits()))
                        .collect(),
                ),
            ),
        ]);
        let id = game.load_mob(live, None).unwrap();
        let duplicate = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            ("Pos", Tag::String("invalid".into())),
        ]);
        game.world.queue_entity_nbt(source, vec![duplicate]);
        game.spawn_loaded_entities();
        // Remove the original after disk admission has rejected the duplicate.
        game.mobs.retain(|mob| mob.id != id);
        game.forget_entity(id);
        let unloaded = game.entity_chunks(&HashSet::from([source]), true);
        assert!(
            unloaded.iter().all(|(_, tags)| tags.is_empty()),
            "a rejected UUID must not be saved for a later retry"
        );
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for (key, tags) in unloaded {
            game.world.queue_entity_nbt(key, tags);
        }
        game.spawn_loaded_entities();
        assert!(game.target_with_uuid(uuid).is_none());
    });
}

#[test]
#[ignore = "daily"]
fn malformed_position_from_a_distant_chunk_survives_save_and_unload() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let source = (32, 48);
        game.world.chunks.clear();
        game.world
            .chunks
            .insert(source, Arc::new(Chunk::empty(source.0, source.1)));
        let raw = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("Pos", Tag::String("invalid".into())),
            ("UUID", Tag::IntArray(vec![2469, 0, 0, 1])),
            ("marker", Tag::Int(37)),
        ]);
        game.world.queue_entity_nbt(source, vec![raw.clone()]);
        game.spawn_loaded_entities();
        let keys = HashSet::from([source]);
        let saved = game.entity_chunks(&keys, false);
        assert_eq!(saved, vec![(source, vec![raw.clone()])]);
        assert!(
            saved.iter().all(|(key, _)| *key != (0, 0)),
            "never overwrite an unread origin chunk"
        );
        let unloaded = game.entity_chunks(&keys, true);
        assert_eq!(unloaded, vec![(source, vec![raw])]);
    });
}

#[test]
#[ignore = "daily"]
fn neutral_mob_load_notifies_target_even_without_saved_anger() {
    use std::sync::{Arc, Mutex};

    struct Observe(Arc<Mutex<Vec<(u32, bool)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observe {
        fn living_change_target(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::LivingChangeTargetEvent<'_>,
        ) -> mod_api::Flow {
            assert!(event.mob.living().health(host).is_some());
            self.0
                .lock()
                .unwrap()
                .push((event.mob.entity().id(), event.original_target.is_none()));
            mod_api::Flow::Continue
        }
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "observe",
        Box::new(Observe(observed.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let decoded = entity_nbt::mob_from_nbt(
                &entity("minecraft:wolf"),
                game.res.mob_types(),
                300,
                None,
            )
            .unwrap();
            assert_eq!(decoded.position, Vec3::ZERO);
            let wolf = game.load_mob(entity("minecraft:wolf"), None).unwrap();
            let golem = game.load_mob(entity("minecraft:iron_golem"), None).unwrap();
            let pig = game.load_mob(entity("minecraft:pig"), None).unwrap();
            for id in [wolf, golem, pig] {
                assert_eq!(
                    game.mobs.iter().find(|mob| mob.id == id).unwrap().position,
                    Vec3::ZERO
                );
            }
            assert_eq!(*observed.lock().unwrap(), [(wolf, true), (golem, true)]);
            // The same codec default applies when Pos cannot decode.
            for pos in [
                Tag::String("invalid".into()),
                Tag::List(vec![Tag::Double(1.0f64.to_bits())]),
            ] {
                let raw =
                    Tag::compound([("id", Tag::String("minecraft:pig".into())), ("Pos", pos)]);
                let id = game.load_mob(raw, None).unwrap();
                assert_eq!(
                    game.mobs.iter().find(|mob| mob.id == id).unwrap().position,
                    Vec3::ZERO
                );
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn replayed_disk_entities_do_not_create_extra_items_at_save() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let key = (0, 0);
        let record = |kind: &str, n: i32| {
            Tag::compound([
                ("id", Tag::String(kind.into())),
                ("UUID", Tag::IntArray(vec![345, 3, 1, n])),
                ("block_pos", Tag::IntArray(vec![5, 65, 5])),
                ("Facing", Tag::Byte(3)),
                (
                    "Pos",
                    Tag::List(
                        [5.5f64, 65.5, 5.03125]
                            .into_iter()
                            .map(|x| Tag::Double(x.to_bits()))
                            .collect(),
                    ),
                ),
                (
                    "Item",
                    Tag::compound([
                        ("id", Tag::String("minecraft:diamond".into())),
                        ("count", Tag::Int(1)),
                    ]),
                ),
            ])
        };
        let batch = vec![
            record("minecraft:item_frame", 1),
            record("minecraft:item", 2),
            record("minecraft:armor_stand", 3),
            record("minecraft:item", 4),
        ];
        for _ in 0..2 {
            game.world.queue_entity_nbt(key, batch.clone());
            game.spawn_loaded_entities();
            game.unique_entity_uuids();
            assert_eq!(
                (
                    game.item_frames.len(),
                    game.dropped.len(),
                    game.armor_stands.len()
                ),
                (1, 2, 1)
            );
        }
    });
}

/// A repeated vehicle takes nobody with it: a rider only that copy has joins and is saved, once, and a rider that
/// is itself a copy does not.
#[test]
#[ignore = "daily"]
fn a_replayed_vehicle_keeps_the_rider_only_its_copy_has() {
    for vehicle in [
        "minecraft:pig",
        "minecraft:oak_boat",
        "minecraft:armor_stand",
    ] {
        super::super::native_entity_refs::tests::with_game(|game| {
            let key = (0, 0);
            let uuid = |n: i32| [345, 3, 2, n];
            let record = |kind: &str, n: i32, riders: Vec<Tag>| {
                let pos = [5.5f64, 65.5, 5.5].map(|x| Tag::Double(x.to_bits()));
                Tag::compound([
                    ("id", Tag::String(kind.into())),
                    ("UUID", Tag::IntArray(uuid(n).to_vec())),
                    ("Pos", Tag::List(pos.into())),
                    ("Health", Tag::Float(10f32.to_bits())),
                    ("Passengers", Tag::List(riders)),
                ])
            };
            let old = record("minecraft:chicken", 2, vec![]);
            let only = record("minecraft:zombie", 3, vec![]);
            game.world
                .queue_entity_nbt(key, vec![record(vehicle, 1, vec![old.clone()])]);
            game.spawn_loaded_entities();
            game.world
                .queue_entity_nbt(key, vec![record(vehicle, 1, vec![old, only])]);
            game.spawn_loaded_entities();
            game.unique_entity_uuids();

            let live = |game: &Game<'_>, n: i32| game.target_with_uuid(uuid(n)).is_some();
            assert!((1..=3).all(|n| live(game, n)), "{vehicle}: all three live");
            let mobs = 2 + usize::from(vehicle == "minecraft:pig");
            assert_eq!(game.mobs.iter().count(), mobs, "{vehicle}: mobs");

            fn collect(tag: &Tag, out: &mut Vec<[i32; 4]>) {
                out.extend(entity_nbt::uuid(tag));
                if let Some(Tag::List(riders)) = tag.get("Passengers") {
                    riders.iter().for_each(|r| collect(r, out));
                }
            }
            let mut saved = Vec::new();
            for (_, tags) in game.entity_chunks(&[key].into_iter().collect(), false) {
                tags.iter().for_each(|t| collect(t, &mut saved));
            }
            saved.sort();
            assert_eq!(saved, [uuid(1), uuid(2), uuid(3)], "{vehicle}: saved");
        });
    }
}

/// `Entity.saveWithoutId` writes the vehicle's x and z while `vehicle` is set, so a killed
/// rider keeps them; a rider that got off saves where it is, whatever its old slot says.
#[test]
#[ignore = "daily"]
fn only_a_rider_still_on_its_mount_saves_the_mounts_position() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.boats.push(crate::game::boats::Boat::new(
            50,
            "oak".into(),
            Vec3::new(12.5, 64.0, 14.5),
            0.0,
        ));
        let mut rider = horizon_client::mobs::Mob::new(60, pig, Vec3::new(8.5, 65.0, 10.5), 0.0);
        rider.extra.mount = Some(50);
        rider.health = 0.0;
        game.mobs.push(rider);
        game.link_loaded_passenger(60, 50);
        let saved = |game: &mut Game<'_>| {
            let mut tag = Tag::compound([(
                "Pos",
                Tag::List(
                    [8.5f64, 65.0, 10.5]
                        .map(|v| Tag::Double(v.to_bits()))
                        .into(),
                ),
            )]);
            game.put_saved_passenger_position(&mut tag, crate::game::commands::Target::Mob(60));
            tag.get("Pos").cloned().unwrap()
        };
        let pos = |v: [f64; 3]| Tag::List(v.map(|v| Tag::Double(v.to_bits())).into());
        assert_eq!(
            saved(game),
            pos([12.5, 65.0, 14.5]),
            "killed, still mounted"
        );
        game.mobs[0].extra.mount = None;
        assert_eq!(saved(game), pos([8.5, 65.0, 10.5]), "off, slot left behind");
    });
}
