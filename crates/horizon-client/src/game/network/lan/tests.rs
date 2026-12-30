use super::sync::{SyncCache, cached_sync_data, initialize_world_sync_data};
use super::{EventTimings, OFFHAND_SLOT, equipment_slot_name, living_flags, mob_freeze_meta};
use horizon_client::lan::{Joined, PlayerSender, guest::Guest, hub::HostEvent};
use horizon_protocol::packets::play;
use horizon_world::{damage_source::Catalog, loot::PackOverlay};
use std::{
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicI32, mpsc},
};

#[test]
fn a_burst_of_short_events_still_has_a_slow_tick_note() {
    use horizon_client::spans;
    // Thread-local recording avoids changing instrumentation on other test threads.
    spans::record_here(true);
    spans::take_notes();
    let mut timings = EventTimings::new(spans::NOTE_MS);
    for _ in 0..200 {
        spans::note(5.0, || "UseItemOn of fixture player".into());
        timings.add("UseItemOn", "fixture player", None::<()>, 5.0);
    }
    assert!(
        spans::take_notes().is_empty(),
        "every individual event is below NOTE_MS"
    );
    for burst in timings.bursts() {
        spans::note(burst.ms, || format!("{} x {}", burst.count, burst.kind));
    }
    let notes = spans::take_notes();
    spans::record_here(false);
    assert_eq!(notes, vec![(1000.0, "200 x UseItemOn".into())]);
}
use horizon_client::mobs::Mob;
use horizon_protocol::entity_data::{Value, serializer};

fn sync_test_items(
    root: &std::path::Path,
) -> std::sync::Arc<horizon_world::item_defaults::ItemData> {
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
    let inputs = Arc::new(LoadInputs::new(Default::default(), Default::default()));
    let context = LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, std::iter::empty());
    Arc::new(horizon_world::item_defaults::ItemData::load(root, context).unwrap())
}

#[test]
#[ignore = "daily"]
fn guest_climbable_glide() {
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::lan::NetConfig;
    use horizon_client::motion::MotionWorld;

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
    let res = loaded.resources;
    let mut game = super::Game::new(
        &res,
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
    let render = game
        .pack
        .assets
        .reload(&horizon_assets::resource_source::ResourceRoot::directory(
            root.clone(),
        ))
        .unwrap();
    game.world = horizon_client::world::World::test_scene(&game.pack.assets, &render, 2).unwrap();

    let sync = Arc::new(horizon_client::lan::data::SyncData::empty());
    let net = NetConfig {
        listen: false,
        ..NetConfig::loopback(0, String::new(), 2)
    };
    let lan = horizon_client::lan::Lan::start_with(sync.clone(), net).unwrap();
    let encoder = horizon_client::lan::chunks::ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let config = horizon_client::lan::hub::HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 10,
        simulation_distance: 10,
        dimension: "minecraft:overworld".into(),
        allow_flight: false,
        seed: 0,
        max_players: 20,
        integrated: true,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    let mut hub =
        horizon_client::lan::hub::Hub::new(lan, sync, encoder, config, game.loop_context.clone());
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 1,
            uuid: 1,
            name: "Test".into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        1,
        [0.5, 4.0, 0.5],
        8,
    );
    guest.placed = true;
    guest.dimension = "minecraft:overworld".into();
    hub.guests.push(guest);
    game.lan = Some(super::LanHost {
        region_fakes: Vec::new(),
        placing: None,
        hub,
        players_told_left: false,
        braked: std::time::Instant::now(),
        settings: super::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        play: Default::default(),
        menus: Default::default(),
        broken: Default::default(),
        mob_state: Default::default(),
        poses: Default::default(),
        mob_players: Default::default(),
        owner: None,
        waypoints: Default::default(),
        waypoint_dead: Default::default(),
        silent_mob_revisions: Default::default(),
        border_sent: None,
        commands: Default::default(),
        deferred_commands: Default::default(),
        events: Default::default(),
        quiet: Default::default(),
        far: None,
        native_commands_sent: None,
        sleep_ignored: Default::default(),
        states: Default::default(),
        states_next_entity: None,
        states_prev_next_entity: None,
        joined_early: Default::default(),
        idle_states: Default::default(),
        ender_pearls: Vec::new(),
    });
    for (block, expected) in [
        ("minecraft:ladder", false),
        ("minecraft:scaffolding", false),
        ("minecraft:vine", true),
    ] {
        let state = game.pack.assets.registry.default_state(block).unwrap();
        game.world.set(0, 4, 0, state).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.fall_flying = true);
        game.as_guest(1, |game| {
            let player = game.player.as_mut().unwrap();
            MotionWorld {
                entities: &[],
                player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                tag_items: Some(world_items!(game)),
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                block_registries: Some(&game.pack.block_registries),
            }
            .server_travel()
            .unwrap();
        })
        .unwrap();
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].fall_flying,
            expected,
            "{block}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn datapack_damage_world_open_reuses_the_no_pack_preload() {
    use super::SyncData;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let item_data = sync_test_items(&root);
    let preloaded = Arc::new(
        SyncData::load(
            &root,
            &PackOverlay::NONE,
            item_data.defaults(),
            &super::sync::server_sources(&root, &item_data, &PackOverlay::NONE).unwrap(),
        )
        .unwrap(),
    );
    let mut cache = SyncCache {
        data: Some(super::sync::Synced {
            root: root.join("no-such-resources"),
            with_packs: false,
            generation: item_data.defaults().generation(),
            result: Ok(preloaded.clone()),
        }),
        ..Default::default()
    };
    let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
    // A missing root makes an accidental second disk read fail, rather
    // than merely comparing equal snapshots loaded twice.
    let absent = root.join("no-such-resources");
    initialize_world_sync_data(
        &mut cache,
        &absent,
        &PackOverlay::NONE,
        &damage,
        &item_data,
        None,
    )
    .unwrap();
    let opened = cached_sync_data(&mut cache, &absent, &PackOverlay::NONE, &item_data).unwrap();
    assert!(Arc::ptr_eq(&preloaded, &opened));
    assert!(Arc::ptr_eq(
        &opened,
        &cached_sync_data(&mut cache, &absent, &PackOverlay::NONE, &item_data).unwrap()
    ));
}

#[test]
#[ignore = "daily"]
fn datapack_damage_world_open_replaces_preload_atomically() {
    use super::SyncData;
    use std::sync::Barrier;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let item_data = sync_test_items(&root);
    let preloaded = Arc::new(
        SyncData::load(
            &root,
            &PackOverlay::NONE,
            item_data.defaults(),
            &super::sync::server_sources(&root, &item_data, &PackOverlay::NONE).unwrap(),
        )
        .unwrap(),
    );
    let cache = Arc::new(Mutex::new(SyncCache {
        data: Some(super::sync::Synced {
            root: root.clone(),
            with_packs: false,
            generation: item_data.defaults().generation(),
            result: Ok(preloaded.clone()),
        }),
        ..Default::default()
    }));
    let barrier = Arc::new(Barrier::new(2));
    let worker = {
        let cache = cache.clone();
        let barrier = barrier.clone();
        let root = root.clone();
        let item_data = item_data.clone();
        std::thread::spawn(move || {
            barrier.wait();
            for _ in 0..32 {
                cached_sync_data(
                    &mut cache.lock().unwrap(),
                    &root,
                    &PackOverlay::NONE,
                    &item_data,
                )
                .unwrap();
            }
        })
    };
    let files = vec![(
        "damage_type/demo:world_heat".into(),
        vec![br#"{"message_id":"world_heat","scaling":"never","exhaustion":0.25}"#.to_vec()],
    )];
    barrier.wait();
    let overlay = PackOverlay::new(&files);
    let damage = Catalog::load(&root, &overlay).unwrap();
    initialize_world_sync_data(
        &mut cache.lock().unwrap(),
        &root,
        &overlay,
        &damage,
        &item_data,
        None,
    )
    .unwrap();
    let opened = cached_sync_data(&mut cache.lock().unwrap(), &root, &overlay, &item_data).unwrap();
    worker.join().unwrap();
    assert!(!Arc::ptr_eq(&preloaded, &opened));
    let id = opened
        .id("minecraft:damage_type", "demo:world_heat")
        .unwrap();
    let later = cached_sync_data(
        &mut cache.lock().unwrap(),
        &root,
        &PackOverlay::NONE,
        &item_data,
    )
    .unwrap();
    assert!(
        Arc::ptr_eq(&opened, &later),
        "a late helper or disabled pack cannot replace a frozen world"
    );
    let packet = later.registry_packets(true, &horizon_client::chunk::LevelShapes::VANILLA);
    let packet = packet
        .iter()
        .find(|p| p.registry == "minecraft:damage_type")
        .unwrap();
    assert_eq!(packet.entries[id as usize].id, "demo:world_heat");
    assert!(packet.entries[id as usize].data.is_some());
}

/// `TagLoader` binds a world's biome tags against that world's biome
/// registry: a tag naming a biome its pack adds loads on the first lazy
/// wire load, rather than failing against the built-in biomes alone.
#[test]
#[ignore = "daily"]
fn pack_biome_tags_bind_against_the_worlds_biomes() {
    use horizon_client::lan::data::BIOME_REGISTRY;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let item_data = sync_test_items(&root);
    let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
    let oasis = serde_json::json!({
        "has_precipitation": true, "temperature": 0.8, "downfall": 0.4,
        "effects": {"water_color": 4159204}, "spawners": {}, "spawn_costs": {},
        "carvers": [], "features": []
    });
    let files = vec![
        (
            "worldgen/biome/demo:oasis".into(),
            vec![oasis.to_string().into_bytes()],
        ),
        (
            "tags/demo:worldgen/biome/wet".into(),
            vec![br#"{"values":["demo:oasis","minecraft:plains"]}"#.to_vec()],
        ),
    ];
    let overlay = PackOverlay::new(&files);
    let builtin = horizon_client::biome::Biomes::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
    )
    .unwrap();
    let world = Arc::new(builtin.with_packs([("demo:oasis", &oasis)]));
    let mut cache = SyncCache {
        biomes: Some(world.clone()),
        ..Default::default()
    };
    initialize_world_sync_data(&mut cache, &root, &overlay, &damage, &item_data, None).unwrap();
    let sync = cached_sync_data(&mut cache, &root, &overlay, &item_data).unwrap();
    let biome_tags = sync
        .tags
        .registries
        .iter()
        .find(|r| r.registry == BIOME_REGISTRY)
        .expect("biome tags are synced");
    let wet = biome_tags
        .tags
        .iter()
        .find(|t| t.name == "demo:wet")
        .expect("the pack's tag naming its own biome loads");
    assert_eq!(wet.ids.len(), 2);
}

#[test]
#[ignore = "daily"]
fn datapack_damage_unrelated_packs_do_not_load_sync_data_at_open() {
    use super::SyncData;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let item_data = sync_test_items(&root);
    let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
    let preloaded = Arc::new(
        SyncData::load(
            &root,
            &PackOverlay::NONE,
            item_data.defaults(),
            &super::sync::server_sources(&root, &item_data, &PackOverlay::NONE).unwrap(),
        )
        .unwrap(),
    );
    // A recipe-only pack and a damage-tag-only pack must retain main's
    // lazy wire-data path. An absent root proves no full load happens.
    for key in ["recipe/demo:test", "tags/minecraft:damage_type/is_fire"] {
        let files = vec![(key.into(), vec![br#"{"values":[]}"#.to_vec()])];
        let mut cache = SyncCache {
            data: Some(super::sync::Synced {
                root: root.clone(),
                with_packs: false,
                generation: item_data.defaults().generation(),
                result: Ok(preloaded.clone()),
            }),
            ..Default::default()
        };
        initialize_world_sync_data(
            &mut cache,
            &root.join("absent"),
            &PackOverlay::new(&files),
            &damage,
            &item_data,
            None,
        )
        .unwrap();
        assert!(cache.data.is_none(), "{key} must not eagerly load SyncData");
        assert!(cache.damage.is_some());
    }
    let mut empty = SyncCache::default();
    initialize_world_sync_data(
        &mut empty,
        &root.join("absent"),
        &PackOverlay::NONE,
        &damage,
        &item_data,
        None,
    )
    .unwrap();
    assert!(
        empty.data.is_none(),
        "no-pack worlds need no synchronous fallback load either"
    );
}

#[test]
#[ignore = "daily"]
fn datapack_damage_lazy_wire_snapshot_survives_reload_before_first_hub() {
    use super::sync::prepare_sync_reload;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let item_data = sync_test_items(&root);
    let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
    let initial = vec![(
        "dialog/demo:before".into(),
        vec![br#"{"type":"minecraft:notice"}"#.to_vec()],
    )];
    let mut cache = SyncCache::default();
    initialize_world_sync_data(
        &mut cache,
        &root,
        &PackOverlay::new(&initial),
        &damage,
        &item_data,
        None,
    )
    .unwrap();
    assert!(cache.data.is_none());
    // A late vanilla helper cannot install its overlay over this world.
    cached_sync_data(&mut cache, &root, &PackOverlay::NONE, &item_data).unwrap();
    assert!(cache.data.is_none());
    let changed = vec![
        (
            "damage_type/demo:too_late".into(),
            vec![br#"{"message_id":"too_late","scaling":"never","exhaustion":0.5}"#.to_vec()],
        ),
        (
            "damage_type/minecraft:fall".into(),
            vec![br#"{"message_id":"changed","scaling":"never","exhaustion":0.9}"#.to_vec()],
        ),
        (
            "dialog/demo:after".into(),
            vec![br#"{"type":"minecraft:notice"}"#.to_vec()],
        ),
        (
            "tags/demo:damage_type/reloaded".into(),
            vec![
                br#"{"values":["minecraft:fall",{"id":"demo:too_late","required":false}]}"#
                    .to_vec(),
            ],
        ),
    ];
    let overlay = PackOverlay::new(&changed);
    assert!(prepare_sync_reload(&mut cache, &overlay).is_none());
    let health = damage.reload_tags(&root, &overlay).unwrap();
    let wire = cached_sync_data(&mut cache, &root, &overlay, &item_data).unwrap();
    assert!(wire.id("minecraft:damage_type", "demo:too_late").is_none());
    assert!(health.id("demo:too_late").is_none());
    assert!(wire.id("minecraft:dialog", "demo:before").is_none());
    assert!(
        wire.id("minecraft:dialog", "demo:after").is_some(),
        "unrelated registries stay lazy"
    );
    let fall = wire.id("minecraft:damage_type", "minecraft:fall").unwrap();
    let packets = wire.registry_packets(false, &horizon_client::chunk::LevelShapes::VANILLA);
    let packet = packets
        .iter()
        .find(|p| p.registry == "minecraft:damage_type")
        .unwrap();
    let definition = health
        .definition(health.id("minecraft:fall").unwrap())
        .unwrap();
    assert_eq!(
        packet.entries[fall as usize].data.as_ref(),
        Some(&definition.to_nbt())
    );
    let tags = wire
        .tags
        .registries
        .iter()
        .find(|r| r.registry == "minecraft:damage_type")
        .unwrap();
    assert_eq!(
        tags.tags
            .iter()
            .find(|t| t.name == "demo:reloaded")
            .unwrap()
            .ids,
        vec![fall]
    );
    assert_eq!(
        health.tag_members("demo:reloaded").collect::<Vec<_>>(),
        vec!["minecraft:fall"]
    );
    // The next world's initial load can register the previously-late type.
    let next = Catalog::load(&root, &overlay).unwrap();
    let mut next_cache = SyncCache::default();
    initialize_world_sync_data(&mut next_cache, &root, &overlay, &next, &item_data, None).unwrap();
    assert!(
        cached_sync_data(&mut next_cache, &root, &overlay, &item_data)
            .unwrap()
            .id("minecraft:damage_type", "demo:too_late")
            .is_some()
    );
}

#[test]
#[ignore = "daily"]
fn datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed() {
    if crate::game::native_entity_refs::tests::run_fresh_cases(
        "game::lan::tests::datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed",
        "HORIZON_LAZY_DAMAGE_CUSTOM_COMPONENTS",
        &["custom"],
    ) {
        return;
    }
    // Component registration is process-global. Exercise the identity path
    // deterministically, without depending on another test's registration.
    horizon_protocol::item::custom::install(1000, vec!["lazy_damage:test".into()]).unwrap();
    use super::sync::prepare_sync_reload;

    fn copy_tree(source: &Path, destination: &Path) {
        std::fs::create_dir_all(destination).unwrap();
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let target = destination.join(entry.file_name());
            if entry.path().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    let prepared = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    let root = std::env::temp_dir().join(format!(
        "horizon-lazy-wire-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // Keep the cache's resource-root identity stable while making a reload fail.
    // Copy data and the identity inputs, not prepared assets. Custom components
    // make wire loading hash facts.json even when this world's packs are empty.
    copy_tree(&prepared.join("data"), &root.join("data"));
    std::fs::copy(prepared.join("facts.json"), root.join("facts.json")).unwrap();
    let report = horizon_protocol::registry::Builtin::find(&prepared)
        .expect("prepared test resources require registries.json");
    std::fs::copy(report, root.join("registries.json")).unwrap();
    let item_data = sync_test_items(&prepared);
    let damage = Catalog::load(&prepared, &PackOverlay::NONE).unwrap();
    let files = vec![(
        "recipe/demo:unrelated".into(),
        vec![br#"{"type":"minecraft:crafting_special_mapcloning"}"#.to_vec()],
    )];
    let mut cache = SyncCache::default();
    initialize_world_sync_data(
        &mut cache,
        &root,
        &PackOverlay::new(&files),
        &damage,
        &item_data,
        None,
    )
    .unwrap();
    assert!(cache.data.is_none());
    assert!(prepare_sync_reload(&mut cache, &PackOverlay::NONE).is_none());
    let opened = cached_sync_data(&mut cache, &root, &PackOverlay::NONE, &item_data).unwrap();
    assert!(opened.content_identity.is_some());
    // Changing the root invalidates the cache. Instead remove the private
    // fixture's files: an accidental reload at the same root must now fail.
    std::fs::remove_dir_all(&root).unwrap();
    assert!(horizon_protocol::registry::Builtin::find(&root).is_none());
    let reused = cached_sync_data(&mut cache, &root, &PackOverlay::NONE, &item_data).unwrap();
    assert!(Arc::ptr_eq(&opened, &reused));
}

fn mob_of(kind: &str) -> Option<Mob> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
    let t = Arc::new(types.types.get(kind)?.clone());
    Some(Mob::new(
        1,
        t,
        horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
        0.0,
    ))
}

fn freeze_meta(m: &Mob) -> (Vec<(u8, i32, Value)>, Vec<(u8, i32, Value)>) {
    let (mut meta, mut defaults) = (Vec::new(), Vec::new());
    mob_freeze_meta(m, &mut meta, &mut defaults);
    (meta, defaults)
}

/// Entity.setTicksFrozen can go negative; index 7 must carry it. Index 1
/// (air supply) goes out for every mob, with the species' own default.
#[test]
fn negative_frozen_ticks_and_axolotl_air_are_synced() {
    let Some(mut cow) = mob_of("minecraft:cow") else {
        return;
    };
    cow.ticks_frozen = -3;
    let (meta, _) = freeze_meta(&cow);
    assert!(meta.contains(&(7, serializer::INT, Value::Int(-3))));
    cow.air = 100;
    assert!(
        freeze_meta(&cow)
            .0
            .contains(&(1, serializer::INT, Value::Int(100)))
    );

    let Some(mut axolotl) = mob_of("minecraft:axolotl") else {
        return;
    };
    axolotl.air = 5000;
    let (meta, defaults) = freeze_meta(&axolotl);
    assert!(meta.contains(&(1, serializer::INT, Value::Int(5000))));
    assert!(defaults.contains(&(1, serializer::INT, Value::Int(6000))));
    axolotl.air = 6000;
    assert!(freeze_meta(&axolotl).0.iter().all(|e| e.0 != 1));
}

/// Raider.IS_CELEBRATING goes out through the tracker's own metadata
/// (`mob_meta`), not only through the helper: false is listed as a
/// default so the end of a celebration is sent, and true is sent while
/// the raider celebrates.
#[test]
fn a_celebrating_raider_is_sent_by_mob_meta() {
    let Some(mut pillager) = mob_of("minecraft:pillager") else {
        return;
    };
    let hub = meta_hub("RaiderMetaTest");
    let meta_of = |m: &Mob| {
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::mob_meta(m, &hub, None, 0, &mut meta, &mut defaults);
        (meta, defaults)
    };

    let (meta, defaults) = meta_of(&pillager);
    assert!(defaults.contains(&(16, serializer::BOOLEAN, Value::Bool(false))));
    assert!(meta.iter().all(|e| e.0 != 16), "{meta:?}");
    horizon_client::mobs::raider::state_mut(&mut pillager).celebrating = true;
    let (meta, _) = meta_of(&pillager);
    assert!(
        meta.contains(&(16, serializer::BOOLEAN, Value::Bool(true))),
        "{meta:?}"
    );
}

/// `Enderman.setTarget` and `setBeingStaredAt` reach normal tracker data,
/// including defaults needed to send the clear.
#[test]
#[ignore = "daily"]
fn enderman_target_flags_are_tracked_and_cleared() {
    let mut enderman = mob_of("minecraft:enderman").expect("prepared mob types");
    let hub = meta_hub("EndermanTargetMetaTest");
    let metadata = |m: &Mob| {
        let (mut values, mut defaults) = (Vec::new(), Vec::new());
        super::mob_meta(m, &hub, None, 0, &mut values, &mut defaults);
        (values, defaults)
    };
    enderman.extra.flag2 = true;
    enderman.set_target(Some(horizon_client::mobs::Who::Mob(2)));
    let (values, defaults) = metadata(&enderman);
    for index in [17, 18] {
        assert!(values.contains(&(index, serializer::BOOLEAN, Value::Bool(true))));
        assert!(defaults.contains(&(index, serializer::BOOLEAN, Value::Bool(false))));
    }
    enderman.set_target(None);
    let (values, defaults) = metadata(&enderman);
    for index in [17, 18] {
        assert!(!values.iter().any(|entry| entry.0 == index));
        assert!(defaults.contains(&(index, serializer::BOOLEAN, Value::Bool(false))));
    }
}

/// What is stuck in a mob goes out through the tracker's metadata
/// (`LivingEntity.DATA_ARROW_COUNT_ID`, `DATA_STINGER_COUNT_ID`): the
/// counts that are set, and zero as the default so a count that falls
/// back to none is sent.
#[test]
fn a_mobs_stuck_counts_are_sent_by_mob_meta() {
    let types = super::super::mods::living_mod_types();
    let hub = meta_hub("StuckMetaTest");
    let mut mob = Mob::new(
        1,
        types["minecraft:zombie"].clone(),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let meta_of = |m: &Mob| {
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::mob_meta(m, &hub, None, 0, &mut meta, &mut defaults);
        (meta, defaults)
    };
    let count = |index| (index, serializer::INT, Value::Int(0));

    let (meta, defaults) = meta_of(&mob);
    assert!(meta.iter().all(|e| e.0 != 12 && e.0 != 13), "{meta:?}");
    assert!(defaults.contains(&count(12)) && defaults.contains(&count(13)));
    mob.extra.stuck.arrows = 4;
    mob.extra.stuck.stingers = 2;
    let (meta, _) = meta_of(&mob);
    assert!(
        meta.contains(&(12, serializer::INT, Value::Int(4))),
        "{meta:?}"
    );
    assert!(
        meta.contains(&(13, serializer::INT, Value::Int(2))),
        "{meta:?}"
    );
}

#[test]
#[ignore = "daily"]
fn tamable_owner_is_sent_and_can_be_cleared() {
    let hub = meta_hub("TamableOwnerMetaTest");
    let owner = [1, 2, 3, 4];
    let expected = Value::OptUuid(Some(0x00000001000000020000000300000004));
    for kind in [
        "minecraft:parrot",
        "minecraft:cat",
        "minecraft:wolf",
        "minecraft:nautilus",
        "minecraft:zombie_nautilus",
    ] {
        let mut mob =
            mob_of(kind).unwrap_or_else(|| panic!("prepared mob data missing for {kind}"));
        mob.extra.tame = true;
        mob.extra.owner = Some(owner);
        let metadata = |mob: &Mob| {
            let (mut meta, mut defaults) = (Vec::new(), Vec::new());
            super::mob_meta(mob, &hub, None, 0, &mut meta, &mut defaults);
            (meta, defaults)
        };

        let (meta, defaults) = metadata(&mob);
        assert!(
            meta.contains(&(
                19,
                serializer::OPTIONAL_LIVING_ENTITY_REFERENCE,
                expected.clone(),
            )),
            "{kind}: {meta:?}"
        );
        assert!(defaults.contains(&(
            19,
            serializer::OPTIONAL_LIVING_ENTITY_REFERENCE,
            Value::OptUuid(None)
        )));

        mob.extra.owner = None;
        let (meta, defaults) = metadata(&mob);
        assert!(meta.iter().all(|entry| entry.0 != 19), "{kind}: {meta:?}");
        assert!(defaults.contains(&(
            19,
            serializer::OPTIONAL_LIVING_ENTITY_REFERENCE,
            Value::OptUuid(None)
        )));
    }
}

/// A mod's custom name and its visibility reach the tracking players
/// (`Entity.DATA_CUSTOM_NAME`, `DATA_CUSTOM_NAME_VISIBLE`), and taking
/// them away is sent as none / false.
#[test]
#[ignore = "daily"]
fn a_mods_custom_name_and_its_visibility_are_sent() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let at = horizon_core::geometry::Vec3::new(0.5, 70.0, 0.5);
        game.mobs.push(Mob::new(12, kind, at, 0.0));
        let mob = game.entity(12).unwrap();
        let hub = meta_hub("CustomNameMetaTest");
        let meta_of = |game: &super::super::Game<'_>| {
            let m = game.mobs.iter().find(|m| m.id == 12).unwrap();
            let (mut meta, mut defaults) = (Vec::new(), Vec::new());
            super::mob_meta(m, &hub, None, 0, &mut meta, &mut defaults);
            (meta, defaults)
        };
        assert!(
            mob.set_custom_name(game, Some(mod_api::Text::literal("Grumbles")))
                .unwrap()
        );
        assert!(mob.set_custom_name_visible(game, true));
        let (meta, _) = meta_of(game);
        let sent = horizon_protocol::text::literal("Grumbles");
        assert!(meta.contains(&(
            2,
            serializer::OPTIONAL_COMPONENT,
            Value::OptText(Some(sent))
        )));
        assert!(meta.contains(&(3, serializer::BOOLEAN, Value::Bool(true))));
        assert!(mob.set_custom_name(game, None).unwrap());
        assert!(mob.set_custom_name_visible(game, false));
        let (meta, defaults) = meta_of(game);
        assert!(meta.iter().all(|e| e.0 != 2 && e.0 != 3), "{meta:?}");
        assert!(defaults.contains(&(2, serializer::OPTIONAL_COMPONENT, Value::OptText(None))));
        assert!(defaults.contains(&(3, serializer::BOOLEAN, Value::Bool(false))));
    });
}

#[test]
fn unresolved_profession_sends_none_without_changing_saved_identity() {
    let types = super::super::mods::living_mod_types();
    let hub = meta_hub("MissingProfessionMeta");
    let mut mob = Mob::new(
        1,
        types["minecraft:villager"].clone(),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let metadata = |mob: &Mob| {
        let (mut entries, mut defaults) = (Vec::new(), Vec::new());
        super::mob_meta(mob, &hub, None, 0, &mut entries, &mut defaults);
        entries
            .into_iter()
            .find(|(_, serializer, _)| *serializer == serializer::VILLAGER_DATA)
    };
    let expected = metadata(&mob);
    assert!(expected.is_some());
    mob.extra.profession =
        horizon_client::mobs::villager::ProfessionState::from_id("example:engineer");
    assert_eq!(metadata(&mob), expected);
    assert_eq!(mob.extra.profession.id(), "example:engineer");
}

/// A content mod's living type sends the entity data of its template's
/// class (`Zombie.DATA_BABY_ID`, the villager's unhappy counter), entry
/// for entry what its template sends.
#[test]
fn a_mod_living_type_sends_its_templates_entity_data() {
    let types = super::super::mods::living_mod_types();
    let hub = meta_hub("ModMobMetaTest");
    let meta_of = |id: &str| {
        let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
        let mut m = Mob::new(1, types[id].clone(), at, 0.0);
        m.extra.age = -24000;
        // The same health: the ghoul's own maximum is 40, the zombie's 20.
        m.health = 10.0;
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::mob_meta(&m, &hub, None, 0, &mut meta, &mut defaults);
        (meta, defaults)
    };
    for (template, id) in [
        ("minecraft:zombie", "ruby:ghoul"),
        ("minecraft:villager", "ruby:settler"),
        ("minecraft:wandering_trader", "ruby:merchant"),
    ] {
        assert_eq!(
            meta_of(id),
            meta_of(template),
            "{id} sends what {template} sends"
        );
    }
}

pub(super) use crate::game::villager_client::tests::meta_hub;

/// `LivingEntity.startUsingItem` sets flag 1 for the use and flag 2 for
/// the off hand, so an off-hand use is 3, not 2. A reader takes bit 0 as
/// `isUsingItem` and bit 1 as `getUsedItemHand`.
#[test]
fn an_off_hand_use_flags_both_the_use_and_the_hand() {
    assert_eq!(living_flags(None, false), 0);
    assert_eq!(living_flags(Some((0, 12)), false), 1);
    assert_eq!(living_flags(Some((OFFHAND_SLOT, 12)), false), 3);
}

/// `LivingEntity.startAutoSpinAttack` sets flag 4, which a use of an item
/// leaves as it is (a trident is charged before it launches, and a
/// spinning player can use another item).
#[test]
fn a_riptide_spin_flags_bit_four() {
    assert_eq!(living_flags(None, true), 4);
    assert_eq!(living_flags(Some((0, 12)), true), 5);
    assert_eq!(living_flags(Some((OFFHAND_SLOT, 12)), true), 7);
}

/// `ComposterBlock.useItemOn` calls `levelEvent(1500, pos, data)`, the
/// null-source overload, so the player who filled it still receives
/// `handleFill`. `Block.playerWillDestroy`'s 2001 names that player.
#[test]
fn the_composter_fill_reaches_the_player_who_filled_it() {
    let actor = Some(4);
    assert_eq!(super::level_event_except(1500, actor, false), None);
    assert_eq!(super::level_event_except(2001, actor, false), actor);
    assert_eq!(super::level_event_except(2001, actor, true), None);
}

/// The names a mod matches on for a broken item's slot (a contract).
#[test]
fn a_broken_items_slot_is_named_for_mods() {
    use horizon_core::equipment_slot::EquipmentSlot::*;
    let named: Vec<_> = [MainHand, OffHand, Head, Chest, Legs, Feet, Body, Saddle]
        .map(equipment_slot_name)
        .to_vec();
    assert_eq!(
        named,
        [
            "mainhand", "offhand", "head", "chest", "legs", "feet", "body", "saddle"
        ]
    );
}

include!("tests_chat_and_logout.rs");
