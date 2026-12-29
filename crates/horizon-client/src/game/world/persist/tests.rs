// Test module extracted without changing its logical path.
use super::*;

include!("position_load_tests.rs");

#[test]
fn raw_entity_data_does_not_restore_mob_flags_on_non_mobs() {
    let raw = Tag::compound([
        ("NoAI", Tag::Byte(1)),
        ("PersistenceRequired", Tag::Byte(1)),
        ("Invulnerable", Tag::Byte(1)),
        ("data", Tag::compound([("NoAI", Tag::Byte(1))])),
    ]);
    for (kind, keep) in [
        ("minecraft:falling_block", false),
        ("minecraft:shulker_bullet", false),
        ("minecraft:ender_dragon", true),
        ("example:custom_entity", true),
    ] {
        let entity = Tag::compound([("id", Tag::String(kind.into()))]);
        let saved = with_raw(entity, Some(&raw));
        for key in ["NoAI", "PersistenceRequired"] {
            assert_eq!(
                saved.get(key),
                keep.then_some(&Tag::Byte(1)),
                "{kind} {key}"
            );
        }
        assert_eq!(saved.get("Invulnerable"), raw.get("Invulnerable"));
        assert_eq!(saved.get("data"), raw.get("data"));
    }
}

/// An orb counts its `Fire` down live, so its save keeps that over the loaded
/// value. Other kinds take the loaded one.
#[test]
fn an_orbs_live_fire_wins_over_the_loaded_one() {
    let raw = Tag::compound([("Fire", Tag::Short(300)), ("Air", Tag::Short(137))]);
    for (kind, fire) in [
        ("minecraft:experience_orb", 280),
        ("minecraft:falling_block", 300),
    ] {
        let entity = Tag::compound([
            ("id", Tag::String(kind.into())),
            ("Fire", Tag::Short(280)),
            ("Air", Tag::Short(300)),
        ]);
        let saved = with_raw(entity, Some(&raw));
        assert_eq!(saved.get("Fire"), Some(&Tag::Short(fire)), "{kind}");
        assert_eq!(saved.get("Air"), Some(&Tag::Short(137)), "{kind}");
    }
}

/// A chunk keeps its extras while it is loaded: the saved ticks the scheduler
/// took must not leave their storage behind.
#[test]
fn consumed_saved_ticks_free_their_storage() {
    use horizon_core::ticks::{SavedTick, TickPriority, TickTypeId};
    let tick = SavedTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(0, 64, 0),
        delay: 0,
        priority: TickPriority::Normal,
    };
    let extras = ChunkExtras {
        block_ticks: vec![tick; 8],
        fluid_ticks: vec![tick; 8],
        ..Default::default()
    };
    let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
    chunk.saved = Some(Arc::new(extras));
    drop_saved_ticks(&mut chunk);
    let saved = chunk.saved.unwrap();
    assert_eq!(
        (saved.block_ticks.capacity(), saved.fluid_ticks.capacity()),
        (0, 0)
    );
}

/// `Entity.entityTags` is a HashSet: a loaded mob's tags are kept once,
/// in the set's iteration order, which `/data get entity` and saves show
/// (#15158, mob_command_damage_vibration).
#[test]
fn loaded_tags_take_the_hash_set_order() {
    let s = |v: &str| Tag::String(v.into());
    let mut tag = Tag::compound([(
        "Tags",
        Tag::List(vec![s("h113_actor"), s("h113_stationary"), s("h113_actor")]),
    )]);
    Game::normalize_loaded_mob_tags(&mut tag);
    assert_eq!(
        tag.get("Tags"),
        Some(&Tag::List(vec![s("h113_stationary"), s("h113_actor")]))
    );
}

#[test]
#[ignore = "daily"]
fn neutral_load_restores_only_the_saved_live_target_with_or_without_listeners() {
    use std::sync::{Arc, Mutex};

    struct Observe(Arc<Mutex<Vec<(u32, Option<u32>)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observe {
        fn living_change_target(
            &self,
            _host: &dyn mod_api::Host,
            event: &mut mod_api::LivingChangeTargetEvent<'_>,
        ) -> mod_api::Flow {
            self.0.lock().unwrap().push((
                event.mob.entity().id(),
                event.original_target.map(|target| target.entity().id()),
            ));
            mod_api::Flow::Continue
        }
    }

    fn check(game: &mut Game<'_>, observed: Option<&Mutex<Vec<(u32, Option<u32>)>>>) {
        let uuid = [274, 0, 0, 1];
        let entity_at_origin = |kind: &str| {
            let mut mob = entity(kind);
            if let Tag::Compound(ref mut tag) = mob {
                tag.insert(
                    "Pos".into(),
                    Tag::List(vec![Tag::Double(0), Tag::Double(0), Tag::Double(0)]),
                );
            }
            mob
        };
        let mut zombie = entity_at_origin("minecraft:zombie");
        if let Tag::Compound(ref mut tag) = zombie {
            tag.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        let zombie = game.load_mob(zombie, None).unwrap();
        let saved_neutral = |kind: &str, target: [i32; 4]| {
            let mut mob = entity_at_origin(kind);
            if let Tag::Compound(ref mut tag) = mob {
                // Vanilla reads the target even when the anger timer expired.
                tag.insert("angry_at".into(), Tag::IntArray(target.to_vec()));
                tag.insert("anger_end_time".into(), Tag::Long(-1));
            }
            mob
        };
        let live = game
            .load_mob(saved_neutral("minecraft:iron_golem", uuid), None)
            .unwrap();
        let absent = game
            .load_mob(saved_neutral("minecraft:iron_golem", [274, 0, 0, 2]), None)
            .unwrap();
        let enderman = game
            .load_mob(saved_neutral("minecraft:enderman", uuid), None)
            .unwrap();
        assert_eq!(
            game.mobs
                .iter()
                .find(|mob| mob.id == live)
                .unwrap()
                .ai
                .target,
            Some(horizon_client::mobs::Who::Mob(zombie))
        );
        assert_eq!(
            game.mobs
                .iter()
                .find(|mob| mob.id == absent)
                .unwrap()
                .ai
                .target,
            None,
            "an offline UUID must never become a different player"
        );
        let enderman_state = game.mobs.iter().find(|mob| mob.id == enderman).unwrap();
        assert_eq!(
            enderman_state.ai.target,
            Some(horizon_client::mobs::Who::Mob(zombie))
        );
        assert!(
            enderman_state.extra.flag,
            "Enderman.setTarget must open its mouth"
        );
        if let Some(observed) = observed {
            assert_eq!(
                *observed.lock().unwrap(),
                [
                    (live, Some(zombie)),
                    (absent, None),
                    (enderman, Some(zombie))
                ]
            );
        }
    }

    super::super::native_entity_refs::tests::with_game(|game| check(game, None));
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "observe",
        Box::new(Observe(observed.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| check(game, Some(&observed)));
    });
}

#[test]
#[ignore = "daily"]
fn resident_other_and_fangs_load_tick_and_reset() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.others.clear();
        game.fangs.list.clear();
        let tag = |kind| {
            let mut tag = entity(kind);
            if let Tag::Compound(c) = &mut tag {
                c.insert(
                    "Pos".into(),
                    Tag::List(vec![
                        Tag::Double(0.0_f64.to_bits()),
                        Tag::Double(80.0_f64.to_bits()),
                        Tag::Double(0.0_f64.to_bits()),
                    ]),
                );
                c.insert("Warmup".into(), Tag::Int(40));
            }
            tag
        };
        let id = game
            .load_other(tag("minecraft:marker"), "minecraft:marker")
            .unwrap();
        assert_eq!(game.others[0].id, id);
        let snapshot = game.others.to_vec();
        game.others.update(0, |o| o.yaw = 90.0);
        assert_eq!(snapshot[0].yaw, 0.0);
        game.load_unlisted(
            (0, 0),
            "minecraft:evoker_fangs",
            None,
            tag("minecraft:evoker_fangs"),
        )
        .unwrap();
        let survivor = game.fangs.list[0].id;
        game.insert_fangs(survivor + 1, [0.0, 80.0, 0.0], 0.0, -30, 0);
        game.fangs.list.update(1, |f| {
            f.life = 0;
            f.started = true;
        });
        game.tick_fangs();
        assert_eq!(game.fangs.list.len(), 1);
        assert_eq!(game.fangs.list[0].id, survivor);
        assert_eq!(game.fangs.list[0].warmup, 39);
        game.others.clear();
        game.fangs.list.clear();
        assert!(game.others.is_empty() && game.fangs.list.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn comparator_and_hopper_live_state_survives_chunk_reload() {
    use super::super::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::{containers::BlockEntity, items::ItemStack, save};
    fn cooldown(game: &Game<'_>) -> i32 {
        match game
            .block_entity_nbt([3, 64, 3])
            .unwrap()
            .get("TransferCooldown")
        {
            Some(Tag::Int(value)) => *value,
            _ => -1,
        }
    }
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.headless = true;
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let comparator = BlockPos::new(1, 64, 1);
    let hopper = (3, 64, 3);
    let barrel = (3, 63, 3);
    let mut chunk = Chunk::empty(0, 0);
    for (p, name) in [
        ((1, 64, 1), "minecraft:comparator"),
        (hopper, "minecraft:hopper"),
        (barrel, "minecraft:barrel"),
        ((1, 64, 0), "minecraft:redstone_block"),
        ((1, 63, 1), "minecraft:stone"),
    ] {
        chunk.set(
            p.0,
            p.1,
            p.2,
            game.pack.assets.registry.default_state(name).unwrap().0,
        );
    }
    let raw = |id: &str, p: (i32, i32, i32), key: &str, value: i32| {
        Tag::compound([
            ("id", Tag::String(id.into())),
            ("x", Tag::Int(p.0)),
            ("y", Tag::Int(p.1)),
            ("z", Tag::Int(p.2)),
            (key, Tag::Int(value)),
            (
                "components",
                Tag::compound([(
                    "minecraft:custom_data",
                    Tag::compound([("mark", Tag::String("preserved".into()))]),
                )]),
            ),
        ])
    };
    let mut extras = ChunkExtras::default();
    extras
        .block_entities
        .push(raw("minecraft:comparator", (1, 64, 1), "OutputSignal", 3));
    extras.block_entity_sources.push((
        hopper,
        raw("minecraft:hopper", hopper, "TransferCooldown", 22),
    ));
    chunk.saved = Some(Arc::new(extras));
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.world.block_entities.insert(
        hopper,
        BlockEntity::Chest(vec![Some(ItemStack::new("minecraft:stone", 64)); 5]),
    );
    game.world
        .block_entities
        .insert(barrel, BlockEntity::Chest(vec![None; 27]));
    let mut trace = Vec::new();
    for (index, value) in [
        None,
        Some(Tag::Byte(-1)),
        Some(Tag::Short(23)),
        Some(Tag::Int(i32::MIN)),
        Some(Tag::Long(4_294_967_297)),
        Some(Tag::Float((-1.5f32).to_bits())),
        Some(Tag::Double(15.75f64.to_bits())),
        Some(Tag::String("wrong".into())),
    ]
    .into_iter()
    .enumerate()
    {
        let mut extra = ChunkExtras::default();
        let mut c = raw("minecraft:comparator", (1, 64, 1), "OutputSignal", 0);
        let mut h = raw("minecraft:hopper", hopper, "TransferCooldown", -1);
        for (tag, field) in [(&mut c, "OutputSignal"), (&mut h, "TransferCooldown")] {
            if let Tag::Compound(map) = tag {
                match &value {
                    Some(v) => {
                        map.insert(field.into(), v.clone());
                    }
                    None => {
                        map.remove(&field.into());
                    }
                }
            }
        }
        extra.block_entities.push(c);
        extra.block_entity_sources.push((hopper, h));
        let old = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap())
            .saved
            .replace(Arc::new(extra));
        game.register_chunk_ticks((0, 0));
        trace.push(format!(
            "integer {index} {} {}",
            game.block_ticks
                .comparator_outputs
                .get(&comparator)
                .copied()
                .unwrap_or(0),
            cooldown(&game)
        ));
        Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).saved = old;
    }
    game.sync_tick_chunks();
    assert_eq!(
        game.block_ticks
            .comparator_outputs
            .get(&comparator)
            .copied()
            .unwrap_or(0),
        3,
        "restored comparator output"
    );
    assert_eq!(cooldown(&game), 22);
    // A real circuit update and transfer change both values since load.
    game.with_level(|b, level, ticks| b.scheduled_block_tick(level, ticks, comparator));
    assert_eq!(game.block_ticks.comparator_outputs[&comparator], 15);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command_quietly("data merge block 3 64 3 {TransferCooldown:0}"));
    for _ in 0..5 {
        game.world.game_time += 1;
        game.tick_hopper(hopper);
    }
    assert_eq!(cooldown(&game), 4);
    game.world
        .block_entities
        .insert(barrel, BlockEntity::Chest(vec![None; 27]));
    let batch = game.with_entities(game.world.chunks.values());
    let encoded = save::encode(&batch[0], game.pack.assets.registry, world_biomes!(game));
    // Streaming removes the resident chunk before preparing its save.
    let resident = game.world.chunks.remove(&(0, 0)).unwrap();
    let unloaded = game.with_entities([&resident]);
    assert_eq!(
        save::encode(&unloaded[0], game.pack.assets.registry, world_biomes!(game)).tag,
        encoded.tag
    );
    game.world.chunks.insert((0, 0), resident);
    let Some(Tag::List(tags)) = encoded.tag.get("block_entities") else {
        panic!("missing entities")
    };
    for (id, key, expected) in [
        ("minecraft:comparator", "OutputSignal", 15),
        ("minecraft:hopper", "TransferCooldown", 4),
    ] {
        let tag = tags
            .iter()
            .find(|t| text(t.get("id")).as_deref() == Some(id))
            .unwrap();
        assert_eq!(tag.get(key), Some(&Tag::Int(expected)), "{id} live save");
        assert_eq!(
            text(
                tag.get("components")
                    .unwrap()
                    .get("minecraft:custom_data")
                    .unwrap()
                    .get("mark")
            )
            .as_deref(),
            Some("preserved")
        );
    }
    // Snapshotting must not rewrite either the source chunk or its raw NBT.
    assert_eq!(
        game.world.chunks[&(0, 0)]
            .saved
            .as_ref()
            .unwrap()
            .block_entity_sources[0]
            .1
            .get("TransferCooldown"),
        Some(&Tag::Int(22))
    );
    let restored = save::decode(&encoded, game.pack.assets.registry, world_biomes!(game)).unwrap();
    game.world.block_entities.clear();
    for (p, entity) in &restored.block_entities {
        game.world.block_entities.insert(*p, entity.clone());
    }
    game.world.chunks.insert((0, 0), Arc::new(restored));
    game.hoppers.clear();
    game.block_ticks = horizon_world::level::Ticks::new(0);
    game.tick_chunks.clear();
    // Frozen: data must already show the saved values before any tick.
    assert_eq!(
        game.block_entity_nbt([1, 64, 1])
            .unwrap()
            .get("OutputSignal"),
        Some(&Tag::Int(15))
    );
    assert_eq!(
        game.block_entity_nbt([3, 64, 3])
            .unwrap()
            .get("TransferCooldown"),
        Some(&Tag::Int(4))
    );
    game.sync_tick_chunks();
    println!("persistence state 15 {} 0", cooldown(&game));
    trace.push("state 15 4 0".to_owned());
    for tick in 1..=6 {
        game.world.game_time += 1;
        game.tick_hopper(hopper);
        let BlockEntity::Chest(items) = game.world.block_entities.get(&barrel).unwrap() else {
            panic!("barrel")
        };
        let count: u32 = items.iter().flatten().map(|s| s.count).sum();
        assert_eq!(count, u32::from(tick >= 4), "transfer tick {tick}");
        let line = format!("tick {tick} {} {count}", cooldown(&game));
        println!("persistence {line}");
        trace.push(line);
    }
    if let Some(path) = std::env::var_os("HORIZON_PERSISTENCE_ORACLE") {
        assert_eq!(
            trace.join("\n"),
            std::fs::read_to_string(path).unwrap().trim()
        );
    }
    game.world.chunks.clear();
    game.sync_tick_chunks();
    assert!(!game.hoppers.contains_key(&hopper));
    assert!(
        !game
            .block_ticks
            .comparator_outputs
            .contains_key(&comparator)
    );
}

const MOUNT: [i32; 4] = [1, 2, 3, 4];

#[test]
#[ignore = "daily"]
fn deferred_zombie_finalization_keeps_unknown_profession_through_save_and_cure() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let mut tag = entity("minecraft:zombie_villager");
        if let Tag::Compound(c) = &mut tag {
            c.insert("horizon:finalize".into(), Tag::Byte(1));
            c.insert(
                "Pos".into(),
                Tag::List(vec![
                    Tag::Double(0.0_f64.to_bits()),
                    Tag::Double(64.0_f64.to_bits()),
                    Tag::Double(0.0_f64.to_bits()),
                ]),
            );
            c.insert(
                "VillagerData".into(),
                Tag::compound([
                    ("type", Tag::String("minecraft:plains".into())),
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(1)),
                ]),
            );
        }
        let id = game.load_mob(tag, None).unwrap();
        let zombie = game.mobs.iter().find(|m| m.id == id).unwrap();
        assert_eq!(zombie.extra.profession.id(), "example:engineer");
        let saved = entity_nbt::mob_to_nbt(
            zombie,
            [0; 4],
            None,
            Some(game.pack.assets.registry),
            |_| None,
        );
        let restored = entity_nbt::mob_from_nbt(
            &saved,
            game.res.mob_types(),
            id,
            Some(game.pack.assets.registry),
        )
        .unwrap();
        let mut cured = horizon_client::mobs::Mob::new(
            id + 1,
            game.res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone(),
            restored.position,
            0.0,
        );
        super::super::zombie_villagers::convert_to_villager(
            &restored,
            &mut cured,
            false,
            &world_stations!(game).enchantments,
        );
        assert_eq!(cured.extra.profession.id(), "example:engineer");
    });
}

#[test]
fn a_saved_team_is_joined_only_when_the_scoreboard_has_it() {
    let mut board = Scoreboard::default();
    board.add_team("red");
    let with_team = |team: &str| {
        let mut t = entity("minecraft:zombie");
        if let Tag::Compound(c) = &mut t {
            c.insert("Team".into(), Tag::String(team.into()));
        }
        t
    };
    let name = "00000001-0002-0003-0004-000000000005";
    assert!(join_saved_team(&mut board, name, &with_team("red")));
    assert_eq!(
        board.players_team(name).map(|t| t.name.as_str()),
        Some("red")
    );
    // A team the scoreboard doesn't have is ignored, and the entity
    // stays on its team.
    assert!(!join_saved_team(&mut board, name, &with_team("blue")));
    assert_eq!(
        board.players_team(name).map(|t| t.name.as_str()),
        Some("red")
    );
    assert!(!join_saved_team(
        &mut board,
        "other",
        &entity("minecraft:zombie")
    ));
    assert!(board.players_team("other").is_none());
}

#[test]
fn only_mobs_and_boats_keep_a_leash_tag() {
    let with_leash = |kind: &str| {
        let mut t = entity(kind);
        if let Tag::Compound(c) = &mut t {
            c.insert("leash".into(), Tag::IntArray(vec![6, 100, 0]));
        }
        t
    };
    let has = |t: &Tag| t.get("leash").is_some();
    for kind in [
        "minecraft:armor_stand",
        "minecraft:minecart",
        "minecraft:tnt",
        "minecraft:item",
    ] {
        let mut t = with_leash(kind);
        drop_unleashable_leash(&mut t, kind, false);
        assert!(!has(&t), "{kind}");
    }
    let mut cow = with_leash("minecraft:cow");
    drop_unleashable_leash(&mut cow, "minecraft:cow", true);
    assert!(has(&cow));
    let mut boat = with_leash("minecraft:oak_boat");
    drop_unleashable_leash(&mut boat, "minecraft:oak_boat", false);
    assert!(has(&boat));
}

fn entity(kind: &str) -> Tag {
    Tag::compound([("id", Tag::String(kind.into()))])
}

#[test]
#[ignore = "daily"]
fn saved_villagers_keep_explicit_pickup_flags_with_cure_gossip() {
    for ledger in [false, true] {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            if ledger {
                let horizon_core::provenance::Loaded::Active(sink) =
                    horizon_antidupe::load_from_server_toml(
                        "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
                        dir.path(),
                    )
                else {
                    panic!("ledger did not open")
                };
                game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
                game.save.set_provenance(true);
            }
            assert_eq!(game.provenance_on(), ledger);
            game.build_registries();
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            for (cured, pickup, marked, expected) in [
                (true, false, false, true),
                (true, false, true, false),
                (true, true, false, true),
                (false, false, false, false),
            ] {
                let gossips = if cured {
                    Tag::List(vec![Tag::compound([
                        ("Type", Tag::String("major_positive".into())),
                        ("Value", Tag::Int(20)),
                        ("Target", Tag::IntArray(vec![1, 2, 3, 4])),
                    ])])
                } else {
                    Tag::List(Vec::new())
                };
                let flag = Tag::Byte(i8::from(pickup));
                let mut tag = Tag::compound([
                    ("id", Tag::String("minecraft:villager".into())),
                    ("UUID", Tag::IntArray(vec![1, 2, 3, 5])),
                    ("CanPickUpLoot", flag.clone()),
                    (
                        "Pos",
                        Tag::List(vec![
                            Tag::Double(5.5f64.to_bits()),
                            Tag::Double(100.0f64.to_bits()),
                            Tag::Double(5.5f64.to_bits()),
                        ]),
                    ),
                    ("Gossips", gossips.clone()),
                ]);
                if marked && let Tag::Compound(fields) = &mut tag {
                    fields.insert("horizon:pickup_off".into(), Tag::Byte(1));
                }
                if cured && !pickup && !marked {
                    let mut boat = Tag::compound([
                        ("id", Tag::String("minecraft:oak_boat".into())),
                        ("Pos", tag.get("Pos").unwrap().clone()),
                    ]);
                    add_passengers(&mut boat, vec![tag.clone()]);
                    game.world.queue_entity_nbt((0, 0), vec![boat]);
                    game.spawn_loaded_entities();
                    let mount = game.mobs[0].extra.mount.expect("villager boarded");
                    assert!(
                        game.mobs[0].extra.pick_up_loot,
                        "passenger, ledger={ledger}"
                    );
                    game.remove_vehicle_tree(mount);
                }
                game.world.queue_entity_nbt((0, 0), vec![tag]);
                game.spawn_loaded_entities();
                assert_eq!(game.mobs.len(), 1);
                let index = 0;
                let id = game.mobs[index].id;
                if cured && !pickup && !marked {
                    game.creatures.ticked.insert(id);
                    game.spawn_item(
                        horizon_client::items::ItemStack::new("minecraft:bread", 1),
                        [6.5, 100.0, 5.5],
                        [0.0; 3],
                        0,
                    );
                    game.villager_pickups();
                    assert!(game.dropped.is_empty(), "the repaired villager takes bread");
                    let villager = horizon_client::mobs::villager::ext(&game.mobs[index]).unwrap();
                    assert_eq!(villager.count_item("minecraft:bread"), 1);
                }
                assert_eq!(game.mobs[index].extra.pick_up_loot, expected);
                let saved = game.mob_object_nbt(MobObject::Resident(index));
                assert_eq!(
                    saved.get("CanPickUpLoot"),
                    Some(&Tag::Byte(i8::from(expected)))
                );
                assert_eq!(
                    saved.get("horizon:pickup_off"),
                    (cured && !expected).then_some(&Tag::Byte(1))
                );
                assert_eq!(saved.get("Gossips"), Some(&gossips));
                game.remove_vehicle_tree(id);

                game.world.queue_entity_nbt((0, 0), vec![saved]);
                game.spawn_loaded_entities();
                assert_eq!(game.mobs.len(), 1);
                let index = 0;
                let id = game.mobs[index].id;
                assert_eq!(game.mobs[index].extra.pick_up_loot, expected);
                let restored = game.mob_object_nbt(MobObject::Resident(index));
                assert_eq!(
                    restored.get("CanPickUpLoot"),
                    Some(&Tag::Byte(i8::from(expected)))
                );
                assert_eq!(
                    restored.get("horizon:pickup_off"),
                    (cured && !expected).then_some(&Tag::Byte(1))
                );
                assert_eq!(restored.get("Gossips"), Some(&gossips));
                game.remove_vehicle_tree(id);
            }
        });
    }
}

fn passengers(tag: &Tag) -> Vec<String> {
    match tag.get("Passengers") {
        Some(Tag::List(l)) => l.iter().filter_map(entity_nbt::kind).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn entity_attachment_boundary_does_not_alias_equal_uuid_passengers() {
    use horizon_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };
    let key = AttachmentType {
        namespace: "test",
        name: "counter",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("count".into(), Tag::Int(*n))].into()),
            decode: |c| match c.get(&"count".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    let root_id = [1, 2, 3, 4];
    let child_id = root_id;
    let mut data = Attachments::default();
    key.set(&mut data, Holder::Level, 29).unwrap();
    let maps = [(12, data)].into();
    let mut root = Tag::compound([
        ("UUID", Tag::IntArray(root_id.to_vec())),
        (
            "Passengers",
            Tag::List(vec![Tag::compound([(
                "UUID",
                Tag::IntArray(child_id.to_vec()),
            )])]),
        ),
    ]);
    write_attachments(&mut root, 12, &maps);
    let Some(Tag::List(children)) = root.get("Passengers") else {
        panic!("passenger missing");
    };
    assert!(children[0].get(ATTACHMENTS_KEY).is_none());
    let mut loaded = HashMap::new();
    read_attachments(&root, 12, &mut loaded, false);
    assert_eq!(key.get(loaded.get_mut(&12).unwrap(), Holder::Level), Ok(29));
}

/// `remember_uuid`'s read: a map an `entity_constructing` listener made just now takes the
/// saved values over its own (`Entity.load` after the constructor), a live map that came
/// with the entity keeps its values, and no map at all is the saved one.
#[test]
fn saved_attachments_read_over_a_constructed_map_but_not_a_live_one() {
    use horizon_mod_runtime::attachments::{
        AttachmentCodec, AttachmentError, AttachmentType, Attachments, Holder,
    };
    fn key(name: &'static str) -> AttachmentType<i32> {
        AttachmentType {
            namespace: "test",
            name,
            default: || 0,
            codec: Some(AttachmentCodec {
                encode: |n: &i32| Ok([("count".into(), Tag::Int(*n))].into()),
                decode: |c| match c.get(&"count".into()) {
                    Some(Tag::Int(n)) => Ok(*n),
                    _ => Err(AttachmentError::Decode),
                },
            }),
            copy_on_death: false,
            sync: false,
        }
    }
    let (saved, unsaved) = (key("saved"), key("unsaved"));
    let uuid = [1, 2, 3, 4];
    let mut data = Attachments::default();
    saved.set(&mut data, Holder::Level, 7).unwrap();
    let tag = Tag::compound([
        ("UUID", Tag::IntArray(uuid.to_vec())),
        (ATTACHMENTS_KEY, Tag::Compound(data.to_nbt())),
    ]);
    let listener = || {
        let mut map = Attachments::default();
        saved.set(&mut map, Holder::Level, 41).unwrap();
        unsaved.set(&mut map, Holder::Level, 41).unwrap();
        HashMap::from([(12, map)])
    };

    let mut constructed = listener();
    read_attachments(&tag, 12, &mut constructed, false);
    let map = constructed.get_mut(&12).unwrap();
    assert_eq!(saved.get(map, Holder::Level), Ok(7));
    assert_eq!(unsaved.get(map, Holder::Level), Ok(41));

    let mut live = listener();
    read_attachments(&tag, 12, &mut live, true);
    assert_eq!(saved.get(live.get_mut(&12).unwrap(), Holder::Level), Ok(41));

    let mut none = HashMap::new();
    read_attachments(&tag, 12, &mut none, false);
    let map = none.get_mut(&12).unwrap();
    assert_eq!(saved.get(map, Holder::Level), Ok(7));
    assert_eq!(unsaved.get(map, Holder::Level), Ok(0));
}

/// Entities as a save before every entity held attachments wrote them (a vanilla compound
/// with its `UUID`, and `horizon:attachments` where the mod set one), loaded and saved again:
/// each comes back on the entity with its UUID, and its attachments with it.
#[test]
#[ignore = "daily"]
fn an_older_save_loads_its_entities_attachments_back_onto_them() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    use horizon_mod_runtime::attachments::{AttachmentCodec, AttachmentError, AttachmentType};
    static MARK: AttachmentType<i32> = AttachmentType {
        namespace: "holdproof",
        name: "mark",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n: &i32| Ok([("n".into(), Tag::Int(*n))].into()),
            decode: |c| match c.get(&"n".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    let mark = |n: i32| {
        Tag::compound([(
            "holdproof",
            Tag::compound([(
                "mark",
                Tag::compound([("value", Tag::compound([("n", Tag::Int(n))]))]),
            )]),
        )])
    };
    let pos = |x: f64| Tag::List([x, 70.0, 3.0].map(|v| Tag::Double(v.to_bits())).to_vec());
    let kinds = [
        ("minecraft:zombie", vec![]),
        ("minecraft:arrow", vec![("NoGravity", Tag::Byte(1))]),
        ("minecraft:experience_orb", vec![("Value", Tag::Short(7))]),
        (
            "minecraft:falling_block",
            vec![
                (
                    "BlockState",
                    Tag::compound([("Name", Tag::String("minecraft:sand".into()))]),
                ),
                ("NoGravity", Tag::Byte(1)),
                ("Time", Tag::Int(1)),
            ],
        ),
        ("minecraft:snowball", vec![("NoGravity", Tag::Byte(1))]),
    ];
    let mut tags = Vec::new();
    let mut uuids = Vec::new();
    for (i, (kind, extra)) in kinds.iter().enumerate() {
        let n = i as i32 + 1;
        let uuid = [n, 2 * n, 3 * n, 4 * n];
        uuids.push((*kind, uuid, 1000 + n));
        let mut fields: Vec<(&str, Tag)> = vec![
            ("id", Tag::String((*kind).into())),
            ("Pos", pos(1.0 + i as f64)),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            (ATTACHMENTS_KEY, mark(1000 + n)),
        ];
        fields.extend(extra.iter().cloned());
        tags.push(Tag::compound(fields));
    }
    // The level is a server's, whose attachments a mod reaches.
    game.options.dedicated = Some(Vec::new());
    game.world.queue_entity_nbt((0, 0), tags);
    game.spawn_loaded_entities();
    let saved = game.entity_chunks(&HashSet::from([(0, 0)]), false);
    let saved: Vec<&Tag> = saved.iter().flat_map(|(_, tags)| tags).collect();
    for &(kind, uuid, n) in &uuids {
        let id = game
            .persist
            .uuids
            .iter()
            .find(|(_, u)| **u == uuid)
            .map(|(id, _)| *id);
        let id = id.unwrap_or_else(|| panic!("{kind}: loaded without its UUID"));
        let map = game.attachment_map_quiet(
            mod_api::Holder::Entity(id),
            mod_api::AttachmentAccess::Existing,
        );
        let map = map.unwrap_or_else(|e| panic!("{kind}: not a holder: {e:?}"));
        assert_eq!(
            MARK.get(map, mod_api::Holder::Level),
            Ok(n),
            "{kind}: attachments not loaded"
        );
        let tag = saved.iter().find(|t| entity_nbt::uuid(t) == Some(uuid));
        let tag = tag.unwrap_or_else(|| panic!("{kind}: saved without its UUID"));
        assert_eq!(
            tag.get(ATTACHMENTS_KEY),
            Some(&mark(n)),
            "{kind}: attachments not saved back"
        );
        println!("{kind}: id {id}, UUID kept, attachments loaded and saved back");
    }
    // Pruning drops the attachments of an entity that left the level and keeps every
    // live one's, whatever list it lives in.
    let (_, zombie, _) = uuids[0];
    let zombie_id = game
        .persist
        .uuids
        .iter()
        .find(|(_, u)| **u == zombie)
        .map(|(id, _)| *id);
    game.mobs.retain(|mob| Some(mob.id) != zombie_id);
    game.prune_entity_attachments();
    for (kind, uuid, _) in uuids {
        let kept = game
            .persist
            .uuids
            .iter()
            .any(|(id, u)| *u == uuid && game.entity_attachments.contains_key(id));
        assert_eq!(kept, uuid != zombie, "{kind}: pruned wrongly");
    }
}

/// A lingering potion's cloud is an entity of its chunk: unloading the chunk writes it and
/// takes it out of the level, so loading the chunk again gives back one cloud, not two.
#[test]
#[ignore = "daily"]
fn a_lingering_cloud_leaves_with_its_chunk() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let cloud = Tag::compound([
        ("id", Tag::String("minecraft:area_effect_cloud".into())),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(4.5f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
                Tag::Double(4.5f64.to_bits()),
            ]),
        ),
        ("UUID", Tag::IntArray(vec![5, 6, 7, 8])),
        ("Duration", Tag::Int(600)),
        (
            "potion_contents",
            Tag::compound([("potion", Tag::String("minecraft:poison".into()))]),
        ),
    ]);
    let clouds = |game: &Game| {
        game.breath_clouds
            .iter()
            .filter(|c| c.potion.is_some())
            .count()
    };
    game.world.queue_entity_nbt((0, 0), vec![cloud]);
    game.spawn_loaded_entities();
    assert_eq!(clouds(&game), 1, "the cloud loads");
    let unloaded = game.entity_chunks(&HashSet::from([(0, 0)]), true);
    let written: Vec<Tag> = unloaded.into_iter().flat_map(|(_, tags)| tags).collect();
    assert_eq!(written.len(), 1, "the unload writes the cloud");
    assert_eq!(clouds(&game), 0, "and takes it out of the level");
    game.world.queue_entity_nbt((0, 0), written);
    game.spawn_loaded_entities();
    assert_eq!(clouds(&game), 1, "loading the chunk again gives one cloud");
}

#[test]
fn a_lone_rider_saves_the_horse() {
    let horse = 7;
    assert_eq!(parent_vehicle_root(horse, &[], |_| None), Some(horse));
    let tag = root_vehicle_tag(MOUNT, entity("minecraft:horse"));
    assert_eq!(tag.get("Attach"), Some(&Tag::IntArray(MOUNT.to_vec())));
    let saved = tag.get("Entity").and_then(entity_nbt::kind);
    assert_eq!(saved.as_deref(), Some("minecraft:horse"));
    assert_eq!(vehicle_tree(horse, &[]), vec![horse]);
}

#[test]
fn two_players_on_one_boat_save_nothing() {
    let boat = 3;
    assert_eq!(parent_vehicle_root(boat, &[boat], |_| None), None);
    // A player on a mob in the same boat shares its tree too.
    let pig = 4;
    let of = |id| (id == pig).then_some(boat);
    assert_eq!(parent_vehicle_root(boat, &[pig], of), None);
    assert_eq!(parent_vehicle_root(boat, &[9], of), Some(boat));
}

#[test]
fn a_mob_in_a_boat_rides_under_the_boat() {
    let (boat, pig) = (3, 4);
    let of = |id| (id == pig).then_some(boat);
    assert_eq!(parent_vehicle_root(pig, &[], of), Some(boat));
    assert_eq!(vehicle_tree(boat, &[(pig, Some(boat))]), vec![boat, pig]);
    let mut tag = entity("minecraft:oak_boat");
    add_passengers(&mut tag, vec![entity("minecraft:pig")]);
    assert_eq!(passengers(&tag), ["minecraft:pig"]);
}

#[test]
fn a_cart_saves_and_takes_its_mob() {
    let (cart, zombie, chicken) = (5, 6, 8);
    // A chicken on a zombie in the cart: the cart is the root.
    let mounts = [(zombie, Some(cart)), (chicken, Some(zombie)), (9, None)];
    let of = |id| mounts.iter().find(|m| m.0 == id).and_then(|m| m.1);
    assert_eq!(parent_vehicle_root(chicken, &[], of), Some(cart));
    assert_eq!(vehicle_tree(cart, &mounts), vec![cart, zombie, chicken]);
    let mut tag = entity("minecraft:minecart");
    add_passengers(&mut tag, vec![entity("minecraft:zombie")]);
    assert_eq!(passengers(&tag), ["minecraft:zombie"]);
    // No rider leaves no empty list.
    let mut tag = entity("minecraft:minecart");
    add_passengers(&mut tag, Vec::new());
    assert!(tag.get("Passengers").is_none());
}

/// A portal arrival or a `/summon` is told as a fresh add, and the mark
/// never reaches the entity's kept or saved compound.
#[test]
fn a_fresh_add_is_told_apart_from_a_load_and_unmarked() {
    let mut loaded = Tag::Compound(Default::default());
    assert!(!take_fresh(&mut loaded));
    let mut fresh = Tag::Compound(Default::default());
    mark_fresh(&mut fresh);
    assert!(take_fresh(&mut fresh));
    assert!(!take_fresh(&mut fresh));
    assert_eq!(fresh, Tag::Compound(Default::default()));
}

/// `NeutralMob.addPersistentAngerSaveData` names the mob the anger is at,
/// also one never saved yet (a mob gets its UUID when it is first saved).
#[test]
#[ignore = "daily"]
fn anger_at_a_mob_not_saved_yet_names_it() {
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let types = game.res.mob_types();
    let golem = horizon_client::mobs::Mob::new(
        1,
        types.get("minecraft:iron_golem").unwrap().clone(),
        Vec3::ZERO,
        0.0,
    );
    let zombie = horizon_client::mobs::Mob::new(
        2,
        types.get("minecraft:zombie").unwrap().clone(),
        Vec3::new(3.0, 0.0, 0.0),
        0.0,
    );
    game.mobs.push(golem);
    game.mobs.push(zombie);
    game.mobs[0].extra.anger = 400;
    game.mobs[0].extra.angry_at = Some(horizon_client::mobs::Who::Mob(2));
    assert_eq!(game.persist.uuid_of(2), None);
    let tag = game.mob_tree_nbt(0);
    let Some(Tag::IntArray(named)) = tag.get("angry_at") else {
        panic!("no angry_at in {tag:?}");
    };
    assert_eq!(
        Some(named.as_slice()),
        game.persist.uuid_of(2).as_ref().map(|u| &u[..])
    );
}

/// An orb loaded with repeated names keeps the set in the copy the save overlays,
/// so the saved compound has one of each.
#[test]
#[ignore = "daily"]
fn a_loaded_orbs_duplicate_tags_save_once() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:experience_orb".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(4.5f64.to_bits()),
                    Tag::Double(70.0f64.to_bits()),
                    Tag::Double(4.5f64.to_bits()),
                ]),
            ),
            ("UUID", Tag::IntArray(vec![9, 0, 0, 2])),
            (
                "Tags",
                Tag::List(
                    ["b", "a", "a", "b", "c"]
                        .map(|tag| Tag::String(tag.into()))
                        .to_vec(),
                ),
            ),
            ("Value", Tag::Short(1)),
        ]);
        game.spawn_loaded_entity((0, 0), tag, None);
        let index = game
            .orbs
            .iter()
            .position(|o| game.persist.uuids.get(&o.id) == Some(&[9, 0, 0, 2]))
            .expect("the orb loaded");
        let keys = HashSet::from([(0, 0)]);
        let (_, saved) = game.save_orb(index, &keys).expect("the orb saves");
        let Some(Tag::List(tags)) = saved.get("Tags") else {
            panic!("no Tags list in the saved orb: {saved:?}");
        };
        let mut tags: Vec<String> = tags
            .iter()
            .map(|tag| match tag {
                Tag::String(s) => s.to_string_lossy(),
                other => panic!("a tag that is not a string: {other:?}"),
            })
            .collect();
        tags.sort();
        assert_eq!(tags, ["a", "b", "c"]);
    });
}

#[test]
#[ignore = "daily"]
fn entity_chunks_keep_stack_ids_while_the_network_tick_has_the_hub_out() {
    // A panic in the network tick saves the world with the hub out of the game
    // (`stop_after_crash`): the entities saved then still carry their anti-dupe IDs,
    // as the chunks' block entities do, or the next start mints them again.
    use horizon_client::{chunk::Chunk, items::ItemStack};
    use horizon_core::provenance::StackId;
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.save.set_provenance(true);
        game.world
            .chunks
            .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = StackId::from_raw(77);
        game.dropped.push(crate::game::ItemEntity::new(
            71,
            sword,
            horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        ));
        let hub = game.lan.take();
        let saved = game.entity_chunks(&std::collections::HashSet::from([(0, 0)]), false);
        game.lan = hub;
        let item = saved
            .iter()
            .flat_map(|(_, tags)| tags)
            .find_map(|tag| tag.get("Item"))
            .expect("the dropped item is saved");
        assert!(
            matches!(
                item.get(horizon_core::provenance::STACK_ID_NBT_KEY),
                Some(horizon_core::nbt::Tag::Long(77))
            ),
            "{item:?}"
        );
    });
}

fn unload_snapshot(
    save: &horizon_client::save::SaveDir,
    chunk: Arc<Chunk>,
    trees: Vec<Tag>,
) -> bool {
    let key = (chunk.x, chunk.z);
    let mut keys = HashSet::from([key]);
    let mut chunks = vec![(key, trees)];
    let place = horizon_core::provenance::Place::EntityChunk {
        dim: 0,
        cx: key.0,
        cz: key.1,
    };
    let mut census = Some(vec![(place, Vec::new())]);
    Game::select_unload(&[chunk], &mut keys, &mut chunks, &mut census);
    save.save_entities_for_census(chunks, &keys, None).unwrap();
    !census.unwrap().is_empty()
}

#[test]
fn an_unreadable_column_stays_protected_across_a_region_handover() {
    use horizon_client::save::{LevelShape, SaveDir};
    let dir = tempfile::tempdir().unwrap();
    let save = SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let folder = save.root.join("entities");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("r.0.0.mca");
    std::fs::create_dir(&path).unwrap();
    let mut chunk = Chunk::empty(0, 0);
    save.read_chunk_entities(&mut chunk);
    let mut map = horizon_client::chunk_map::ChunkMap::default();
    map.insert((0, 0), Arc::new(chunk));
    let part = map.lend(1, |_| Some(0), None).pop().unwrap();
    map.take_back(part);
    std::fs::remove_dir(&path).unwrap();
    let stored = Tag::compound([("id", Tag::String("minecraft:pig".into()))]);
    save.save_entities(vec![((0, 0), vec![stored.clone()])])
        .unwrap();
    assert_eq!(
        save.try_load_entities(0, 0).unwrap(),
        std::slice::from_ref(&stored)
    );
    assert!(!unload_snapshot(
        &save,
        map.remove(&(0, 0)).unwrap(),
        vec![]
    ));
    assert_eq!(
        SaveDir::new(dir.path().into(), LevelShape::OVERWORLD).load_entities(0, 0),
        [stored]
    );
}

#[test]
fn discarded_reads_do_not_replay_an_earlier_unload_or_append_uuid_less_tags() {
    use horizon_client::save::{LevelShape, SaveDir};
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let save = open();
    let folder = save.root.join("entities");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("r.0.0.mca");
    let raw = Tag::compound([("id", Tag::String("minecraft:pig".into()))]);
    let spawned = Tag::compound([
        ("id", Tag::String("minecraft:cow".into())),
        ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
    ]);
    save.save_entities(vec![((0, 0), vec![raw.clone()])])
        .unwrap();
    for trees in [vec![raw.clone(), spawned], vec![raw], vec![]] {
        let mut held = Chunk::empty(0, 0);
        save.read_chunk_entities(&mut held);
        discard_failed_read(&save, &path);
        assert!(unload_snapshot(&save, Arc::new(held), trees.clone()));
        save.write_refused(true).unwrap();
        save.flush_durable().unwrap();
        assert_eq!(open().try_load_entities(0, 0).unwrap(), trees);
    }
}

/// Make the codec unknown just for a speculative read on the same SaveDir.
fn discard_failed_read(save: &horizon_client::save::SaveDir, path: &std::path::Path) {
    use std::io::{Seek, SeekFrom, Write};
    let bytes = std::fs::read(path).unwrap();
    let sector = u32::from_be_bytes(bytes[..4].try_into().unwrap()) >> 8;
    let codec = sector as usize * 4096 + 4;
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    let mut set = |byte| {
        file.seek(SeekFrom::Start(codec as u64)).unwrap();
        file.write_all(&[byte]).unwrap();
    };
    set(127);
    let mut discarded = Chunk::empty(0, 0);
    save.read_chunk_entities(&mut discarded);
    set(bytes[codec]);
    assert!(discarded.entity_read == horizon_client::chunk::EntityRead::Unreadable);
}

#[test]
fn a_discarded_failure_after_a_limbo_merge_does_not_skip_the_save() {
    use horizon_client::save::{LevelShape, SaveDir};
    let dir = tempfile::tempdir().unwrap();
    let open = || SaveDir::new(dir.path().into(), LevelShape::OVERWORLD);
    let save = open();
    let raw = Tag::compound([("id", Tag::String("minecraft:pig".into()))]);
    let cow = Tag::compound([
        ("id", Tag::String("minecraft:cow".into())),
        ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
    ]);
    save.save_entities(vec![((0, 0), vec![raw.clone()])])
        .unwrap();
    let mut batch = vec![((0, 0), vec![cow.clone()])];
    let failed = stored_tree::merge(
        &mut batch,
        &HashSet::from([(0, 0)]),
        &HashSet::new(),
        |(x, z)| save.try_load_entities(x, z),
        |_| false,
        &mut HashMap::new(),
    );
    assert!(failed.is_empty());
    discard_failed_read(&save, &save.root.join("entities/r.0.0.mca"));
    save.save_entities_fenced(batch, true, None).unwrap();
    assert_eq!(open().try_load_entities(0, 0).unwrap(), [raw, cow]);
}

/// A one-chunk save, a multi-chunk batch, and the single-chunk
/// `with_entities` path eager saves use encode identically with comparators,
/// hoppers and moving pistons across chunk borders.
#[test]
#[ignore = "daily"]
fn save_bytes_match_single_batch_and_eager_paths_across_chunk_borders() {
    use crate::game::machines::HopperState;
    use horizon_client::{containers::BlockEntity, save};
    use horizon_core::{geometry::Direction, nbt::Limits};
    use horizon_mod_runtime::attachments::Attachments;
    use horizon_world::level::MovingPiston;
    use sha2::{Digest, Sha256};

    super::super::native_entity_refs::tests::with_game(|game| {
        game.world.game_time = 1234;
        let registry = game.pack.assets.registry;
        let comparator = registry.default_state("minecraft:comparator").unwrap().0;
        let hopper = registry.default_state("minecraft:hopper").unwrap().0;
        let barrel = registry.default_state("minecraft:barrel").unwrap().0;
        let stone = registry.default_state("minecraft:stone").unwrap().0;
        let stone_state = registry.default_state("minecraft:stone").unwrap();
        let raw = |id: &str, p: (i32, i32, i32), key: &str, value: i32| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("x", Tag::Int(p.0)),
                ("y", Tag::Int(p.1)),
                ("z", Tag::Int(p.2)),
                (key, Tag::Int(value)),
                (
                    "components",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::compound([("mark", Tag::String("preserved".into()))]),
                    )]),
                ),
            ])
        };
        let unknown = |p: (i32, i32, i32), mark: &str| {
            Tag::compound([
                ("id", Tag::String("example:kept".into())),
                ("x", Tag::Int(p.0)),
                ("y", Tag::Int(p.1)),
                ("z", Tag::Int(p.2)),
                ("mark", Tag::String(mark.into())),
            ])
        };
        let set = |chunk: &mut Chunk, state: u32, (x, y, z): (i32, i32, i32)| {
            assert_eq!((x >> 4, z >> 4), (chunk.x, chunk.z));
            chunk.set(x & 15, y, z & 15, state);
        };

        let keys = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let mut chunks = Vec::new();
        for &(cx, cz) in &keys {
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            match (cx, cz) {
                (0, 0) => {
                    for p in [(14, 64, 15), (15, 64, 15)] {
                        set(&mut chunk, comparator, p);
                    }
                    set(&mut chunk, hopper, (15, 65, 15));
                    set(&mut chunk, stone, (5, 64, 5));
                    set(&mut chunk, stone, (5, 65, 5));
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (14, 64, 15),
                        "OutputSignal",
                        1,
                    ));
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (15, 64, 15),
                        "OutputSignal",
                        2,
                    ));
                    extras.block_entities.push(unknown((2, 60, 2), "kept"));
                    extras
                        .block_entities
                        .push(unknown((14, 66, 15), "piston replaced"));
                    extras.block_entity_sources.push((
                        (15, 65, 15),
                        raw("minecraft:hopper", (15, 65, 15), "TransferCooldown", 30),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (1, 0) => {
                    for p in [(16, 64, 15), (17, 64, 15)] {
                        set(&mut chunk, comparator, p);
                    }
                    for p in [(16, 65, 15), (17, 65, 15)] {
                        set(&mut chunk, hopper, p);
                    }
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (17, 64, 15),
                        "OutputSignal",
                        4,
                    ));
                    extras.block_entities.push(unknown((1, 62, 2), "kept"));
                    extras.block_entity_sources.push((
                        (17, 65, 15),
                        raw("minecraft:hopper", (17, 65, 15), "TransferCooldown", 31),
                    ));
                    extras.block_entity_sources.push((
                        (16, 65, 15),
                        raw("minecraft:hopper", (16, 65, 15), "TransferCooldown", 32),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (0, 1) => {
                    set(&mut chunk, comparator, (15, 64, 16));
                    set(&mut chunk, hopper, (15, 65, 16));
                    let mut extras = ChunkExtras::default();
                    extras
                        .block_entities
                        .push(unknown((2, 61, 2), "before comparator"));
                    extras.block_entity_sources.push((
                        (15, 65, 16),
                        raw("minecraft:hopper", (15, 65, 16), "TransferCooldown", 33),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                (1, 1) => {
                    set(&mut chunk, comparator, (16, 64, 16));
                    set(&mut chunk, hopper, (16, 65, 16));
                    let mut extras = ChunkExtras::default();
                    extras.block_entities.push(raw(
                        "minecraft:comparator",
                        (16, 64, 16),
                        "OutputSignal",
                        6,
                    ));
                    extras.block_entity_sources.push((
                        (16, 65, 16),
                        raw("minecraft:hopper", (16, 65, 16), "TransferCooldown", 34),
                    ));
                    chunk.saved = Some(Arc::new(extras));
                }
                _ => unreachable!(),
            }
            set(&mut chunk, barrel, (cx * 16 + 3, 63, cz * 16 + 3));
            chunks.push(Arc::new(chunk));
        }

        let hopper_positions = [
            (15, 65, 15),
            (16, 65, 15),
            (17, 65, 15),
            (15, 65, 16),
            (16, 65, 16),
            (5, 65, 5),
        ];
        for &p in &hopper_positions {
            game.world
                .block_entities
                .insert(p, BlockEntity::Chest(vec![None; 27]));
        }
        for (index, &(cx, cz)) in keys.iter().enumerate() {
            let p = (cx * 16 + 3, 63, cz * 16 + 3);
            game.world
                .block_entities
                .insert(p, BlockEntity::Chest(vec![None; 27]));
            let saved = Tag::compound([(
                "save_tick_test",
                Tag::compound([(
                    "counter",
                    Tag::compound([("value", Tag::Int(index as i32 + 7))]),
                )]),
            )]);
            let Tag::Compound(saved) = saved else {
                unreachable!()
            };
            game.world
                .block_entities
                .restore_attachments(p, Attachments::from_nbt(saved));
        }

        let comparator_entries = [
            ((14, 64, 15), 15),
            ((15, 64, 15), 7),
            ((16, 64, 15), 3),
            ((17, 64, 15), 11),
            ((15, 64, 16), 9),
            ((16, 64, 16), 13),
            ((5, 64, 5), 4),
        ];
        for &((x, y, z), output) in &comparator_entries {
            game.block_ticks
                .comparator_outputs
                .insert(BlockPos::new(x, y, z), output);
        }
        for (index, &(x, y, z)) in hopper_positions.iter().enumerate() {
            game.hoppers
                .insert((x, y, z), HopperState::with_cooldown(index as i32 * 5 + 1));
        }
        let pistons = [
            ((16, 66, 15), Direction::East, 1),
            ((15, 66, 15), Direction::West, 2),
            ((16, 66, 16), Direction::South, 3),
            ((15, 66, 16), Direction::North, 4),
            ((17, 66, 15), Direction::Up, 5),
            ((14, 66, 15), Direction::Down, 6),
        ];
        for &((x, y, z), direction, id) in &pistons {
            game.block_ticks.moving_pistons.push((
                BlockPos::new(x, y, z),
                MovingPiston {
                    moved_state: stone_state,
                    direction,
                    extending: id % 2 == 0,
                    source: id % 3 == 0,
                    progress: 0.25 * id as f32,
                    progress_o: 0.25 * id as f32,
                    last_ticked: id,
                    death_ticks: 0,
                    id: id as u64,
                },
            ));
        }

        let encode = |chunk: &Chunk| -> Vec<u8> {
            let root = save::encode(chunk, registry, world_biomes!(game));
            horizon_core::nbt::write_named(&root, Limits::saved()).unwrap()
        };
        let single: Vec<Vec<u8>> = chunks
            .iter()
            .map(|chunk| {
                let mut saved = horizon_client::save::chunks_with_revised_block_entities(
                    [chunk],
                    &game.world.block_entities,
                    &game.world.block_names,
                )
                .pop()
                .unwrap();
                game.attach_save_data(&mut saved);
                encode(&saved)
            })
            .collect();
        let eager: Vec<Vec<u8>> = chunks
            .iter()
            .map(|chunk| {
                let saved = game.with_entities([chunk]);
                assert_eq!(saved.len(), 1);
                encode(&saved[0])
            })
            .collect();
        let batch = game.with_entities(&chunks);
        assert_eq!(batch.len(), chunks.len());
        let batched: Vec<Vec<u8>> = batch.iter().map(|chunk| encode(chunk)).collect();

        for (index, key) in keys.iter().enumerate() {
            assert_eq!(single[index], eager[index], "{key:?} single vs eager");
            assert_eq!(single[index], batched[index], "{key:?} single vs batch");
        }
        let digest = |bytes: &[Vec<u8>]| {
            let mut hasher = Sha256::new();
            for chunk in bytes {
                hasher.update(chunk);
                hasher.update((chunk.len() as u64).to_le_bytes());
            }
            hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let single_hash = digest(&single);
        assert_eq!(
            single_hash, "c7a7ec3cfdbe914a91e8d2236a0d42705b112ee000c015e3e0fd1de4609c12e1",
            "saved bytes hash"
        );
        assert_eq!(single_hash, digest(&eager), "eager saved bytes hash");
        assert_eq!(single_hash, digest(&batched), "batch saved bytes hash");
    });
}

#[test]
#[ignore = "daily"]
fn custom_entity_data_survives_eviction_with_lazy_uuids_and_unloaded_trees() {
    use horizon_client::{chunk::Chunk, entity_nbt::EntityData, world::PendingEntity};
    use horizon_core::{
        nbt::{Limits, parse_saved_snbt},
        position::ChunkPos,
    };
    use horizon_world::region::RegionFile;

    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world_root = game.save.root.clone();
            game.world.chunks.clear();
            let key = (1, 0);
            game.world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            // The orb gets its UUID at save. The pig defaults to an unloaded
            // chunk, so its original record stays with the source chunk.
            let (source, _) = parse_saved_snbt(
                "{Entities:[{id:'minecraft:experience_orb',Pos:[20.5d,64d,4.5d],data:{q:3,a:4}},{id:'minecraft:pig',data:{q:5,a:6}}]}"
            ).unwrap();
            let data = EntityData::capture(source.value(), source.order());
            let Some(Tag::List(entities)) = source.value().get("Entities") else {
                unreachable!()
            };
            let mut cursor = 0;
            let pending = entities
                .iter()
                .map(|tree| {
                    PendingEntity::with_data(tree.clone(), data.for_pending(tree, &mut cursor))
                })
                .collect();
            game.world.loaded_entities.push((key, pending));
            game.spawn_loaded_entities();
            assert_eq!(game.orbs.len(), 1);
            let chunk = game.world.chunks.remove(&key).unwrap();
            game.unload_entities(&[chunk]);
            game.save.flush().unwrap();

            let record = RegionFile::open(game.save.root.join("entities/r.0.0.mca"))
                .unwrap()
                .read(ChunkPos::new(1, 0))
                .unwrap()
                .unwrap();
            let raw = record
                .compression
                .decode(&record.compressed, Limits::saved().max_bytes)
                .unwrap();
            for expected in [
                b"\x0a\0\x04data\x03\0\x01q\0\0\0\x03\x03\0\x01a\0\0\0\x04\0",
                b"\x0a\0\x04data\x03\0\x01q\0\0\0\x05\x03\0\x01a\0\0\0\x06\0",
            ] {
                assert!(raw.windows(expected.len()).any(|bytes| bytes == expected));
            }
        });
    });
}
