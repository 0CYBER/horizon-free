#[test]
#[ignore = "daily"]
fn side_guards_agree_across_integrated_dedicated_and_client() {
    use super::super::execution_role::ExecutionRole;
    with_game(|game| {
        game.world
            .chunks
            .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
        let level = game.level(game.dim.id()).unwrap();
        // The integrated server thread (game/world/integrated.rs sets the role and
        // `dedicated` on the serving Game) and a dedicated server simulate;
        // a client never does. A remote client runs with the `Client` role
        // (connecting changes `remote`, not the role), and the guards read
        // only the role, so it answers like the title-screen game here.
        for (role, dedicated) in [
            (ExecutionRole::IntegratedServer, true),
            (ExecutionRole::DedicatedServer, true),
        ] {
            game.options.execution_role = role;
            game.options.dedicated = dedicated.then(Vec::new);
            assert!(game.native_simulates());
            assert!(game.level(game.dim.id()).is_some());
            assert!(game.level_in_place(level));
            assert!(game.native_level_write_allowed(level, [-32, 64, 48]));
        }
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        assert!(!game.native_simulates());
        assert!(game.level(game.dim.id()).is_none());
        assert!(!game.level_in_place(level));
        assert!(!game.native_level_write_allowed(level, [-32, 64, 48]));
    });
}

#[test]
#[ignore = "daily"]
fn chunk_handles_resolve_loaded_parked_and_stale_levels() {
    use mod_api::ChunkStatus;
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        game.world
            .chunks
            .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
        let chunk = game.chunk(level, [-2, 3]).unwrap();
        assert_eq!(chunk.pos(), [-2, 3]);
        assert_eq!(chunk.level(), level);
        assert!(chunk.loaded(game));
        assert_eq!(chunk.status(game), Some(ChunkStatus::Full));
        assert!(game.chunk(level, [99, 99]).is_none());
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        assert_eq!(chunk.status(game), Some(ChunkStatus::Full));
        assert_eq!(game.chunk(level, [-2, 3]), Some(chunk));
        assert!(
            game.enter_command_level(super::super::Dim::Overworld)
                .is_some()
        );
        game.world.chunks.remove(&(-2, 3));
        assert!(!chunk.loaded(game));
        assert_eq!(chunk.status(game), None);
        game.world
            .chunks
            .insert((-2, 3), Arc::new(Chunk::empty(-2, 3)));
        game.native_lifecycle
            .begin_open(Authority::IntegratedServer);
        assert!(game.chunk(level, [-2, 3]).is_none());
        assert!(!chunk.loaded(game));
        assert_eq!(chunk.status(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn level_reads_and_writes_use_dimension_build_height() {
    use horizon_client::chunk::LevelShape;
    with_game(|game| {
        game.world.shape = LevelShape::new(0, 128, 128, true, false).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(0, 127, 0, stone).unwrap();
        game.world.set(0, 128, 0, stone).unwrap();
        assert!(game.level_is_loaded(level, [0, 127, 0]));
        assert_eq!(game.level_block_state(level, [0, 127, 0]), Some(stone));
        assert_eq!(
            game.level_block(level, [0, 127, 0])
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:stone")
        );
        assert!(game.native_level_write_allowed(level, [0, 127, 0]));
        assert!(!game.level_is_loaded(level, [0, 128, 0]));
        assert_eq!(game.level_block_state(level, [0, 128, 0]), None);
        assert_eq!(game.level_block(level, [0, 128, 0]), None);
        assert!(!game.level_is_loaded(level, [0, -1, 0]));
        assert_eq!(game.level_block_state(level, [0, -1, 0]), None);
        assert_eq!(
            game.level_set_block(level, [0, 128, 0], stone, BlockUpdateFlags::NEIGHBORS),
            Ok(false)
        );
        assert!(
            game.level_destroy_block(level, [0, 128, 0], false, None, false)
                .is_none()
        );
    });
}

#[test]
#[ignore = "daily"]
fn equipping_mobs_by_hand_keeps_one_complete_stack() {
    use horizon_client::items::ItemStack;
    with_game(|game| {
        game.creative = false;
        for (id, kind, item) in [
            (12, "minecraft:horse", "minecraft:iron_horse_armor"),
            (13, "minecraft:llama", "minecraft:red_carpet"),
            (14, "minecraft:happy_ghast", "minecraft:red_harness"),
            (15, "minecraft:nautilus", "minecraft:iron_nautilus_armor"),
        ] {
            let kind = game.res.mob_types().get(kind).unwrap().clone();
            let mut mob = Mob::new(id, kind, Vec3::ZERO, 0.0);
            mob.extra.tame = true;
            let mut held = ItemStack::new(item, 3);
            held.damage = 7;
            held.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("kept".into()));
            game.inventory[game.selected] = Some(held.clone());
            let index = game.mobs.len();
            game.mobs.push(mob);
            let used = match id {
                12 => game.interact_mount(index, item),
                13 => game.interact_llama(index, item),
                14 => game.interact_happy_ghast(index, item),
                _ => game.interact_nautilus(index, item),
            };
            assert!(used, "{item}");
            assert_eq!(game.inventory[game.selected].as_ref().unwrap().count, 2);
            held.count = 1;
            assert_eq!(game.mobs[index].equipment_stacks()[6], Some(held), "{item}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn sulfur_cube_absorbs_one_complete_stack_by_hand_and_pickup() {
    use horizon_client::items::ItemStack;
    with_game(|game| {
        game.creative = false;
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        let item = kind.tempt.first().expect("a swallowable item").to_string();
        let mut held = ItemStack::new(&item, 3);
        held.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("kept".into()));
        game.inventory[game.selected] = Some(held.clone());
        game.mobs.push(Mob::new(12, kind.clone(), Vec3::ZERO, 0.0));
        assert!(game.interact_sulfur_cube(0, &item).unwrap());
        assert_eq!(game.inventory[game.selected].as_ref().unwrap().count, 2);
        held.count = 1;
        assert_eq!(game.mobs[0].equipment_stacks()[6], Some(held.clone()));
        game.mobs.clear();
        game.mobs.push(Mob::new(13, kind, Vec3::ZERO, 0.0));
        game.creatures.ticked.insert(13);
        game.spawn_item(
            ItemStack {
                count: 3,
                ..held.clone()
            },
            [0.0, 0.0, 0.0],
            [0.0; 3],
            0,
        );
        game.sulfur_cube_pickups();
        assert_eq!(game.mobs[0].equipment_stacks()[6], Some(held));
        assert_eq!(game.dropped[0].stack.count, 2);
    });
}

#[test]
#[ignore = "daily"]
fn shearing_llama_and_happy_ghast_returns_full_body_stacks() {
    use horizon_client::items::ItemStack;
    with_game(|game| {
        for (id, kind, item) in [
            (12, "minecraft:llama", "minecraft:red_carpet"),
            (13, "minecraft:happy_ghast", "minecraft:red_harness"),
        ] {
            let kind = game.res.mob_types().get(kind).unwrap().clone();
            let mut mob = Mob::new(id, kind, Vec3::ZERO, 0.0);
            mob.extra.tame = true;
            let mut stack = ItemStack::new(item, 3);
            stack.damage = 7;
            stack.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("kept".into()));
            mob.extra.set_body_stack(Some(stack.clone()));
            let index = game.mobs.len();
            game.mobs.push(mob);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:shears", 1));
            let used = if item.ends_with("carpet") {
                game.interact_llama(index, "minecraft:shears")
            } else {
                game.interact_happy_ghast(index, "minecraft:shears")
            };
            assert!(used);
            assert!(game.dropped.iter().any(|drop| drop.stack == stack));
            assert!(game.mobs[index].extra.body_id().is_none());
        }
    });
}

#[test]
#[ignore = "daily"]
fn acting_guest_handles_resolve_during_guest_turns() {
    use super::super::lan::LanSettings;
    use horizon_client::{items::ItemStack, lan::hub::HubConfig};
    use horizon_protocol::packets::configuration::ClientInformation;
    use mod_api::{EquipmentSlot, GameMode};
    use std::sync::atomic::{AtomicI32, AtomicUsize};

    with_game(|game| {
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 2,
            integrated: true,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        };
        game.lan_host(settings, net, config).unwrap();
        let host = game.lan.as_mut().unwrap();
        for id in [12, 13] {
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: id,
                    uuid: id as u128,
                    name: format!("guest{id}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                id as i32,
                [3.0, 64.0, 5.0],
                10,
            );
            guest.placed = true;
            if id == 12 {
                // A player loaded from a file saved with a walking speed.
                guest.abilities.walking_speed = 0.25;
                guest.loaded_body = Some(horizon_client::lan::guest::SavedBody {
                    fire_ticks: 0,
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
                });
            }
            guest.inventory[0] = Some(ItemStack::new("minecraft:stone", 1));
            host.hub.guests.push(guest);
        }
        let motion = PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.motion = Some(Box::new(motion)))
            .unwrap();
        let player = game.player(12).unwrap();
        assert_eq!(
            player.inventory(game),
            Some(vec![crate::game::api_values::test_snapshot(
                &ItemStack::new("minecraft:stone", 1)
            )])
        );
        let guest_living = game.living(player.fields().entity).unwrap();
        let host: &dyn mod_api::Host = game;
        assert_eq!(
            guest_living.attribute_base(host, "minecraft:max_health"),
            Some(20.0)
        );
        assert_eq!(
            guest_living.attribute_value(host, "minecraft:max_health"),
            Some(20.0)
        );
        assert_eq!(guest_living.max_health(host), Some(20.0));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.motion = None)
            .unwrap();
        // Body and saddle are stored on a guest like on a mob.
        let living = game.living(player.fields().entity).unwrap();
        let saddle = ItemStack::new("minecraft:saddle", 1);
        assert!(game.living_set_equipment(living, EquipmentSlot::Saddle, Some(saddle.clone())));
        assert!(game.living_set_equipment(
            living,
            EquipmentSlot::Body,
            Some(ItemStack::new("minecraft:iron_horse_armor", 1))
        ));
        assert_eq!(
            game.living_equipment(living, EquipmentSlot::Saddle),
            Some(saddle.clone())
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0]
                .equipment
                .get(horizon_items::equipment::BODY)
                .map(|s| &*s.item),
            Some("minecraft:iron_horse_armor")
        );
        assert!(game.living_set_equipment(living, EquipmentSlot::Saddle, None));
        assert_eq!(game.living_equipment(living, EquipmentSlot::Saddle), None);
        // The host's own previous mode, which no guest's change may touch.
        game.previous_mode = Some(horizon_client::command::args::GameMode::Adventure);
        assert_eq!(game.player_previous_game_mode(player), Some(None));
        assert!(!game.player_set_game_mode(player, GameMode::Survival));
        assert_eq!(game.player_previous_game_mode(player), Some(None));
        assert!(game.player_set_game_mode(player, GameMode::Creative));
        assert_eq!(game.player_game_mode(player), Some(GameMode::Creative));
        assert_eq!(
            game.player_previous_game_mode(player),
            Some(Some(GameMode::Survival))
        );
        let abilities = game.player_abilities(player).unwrap();
        assert!(abilities.invulnerable && abilities.may_fly && abilities.instabuild);
        assert!(game.player_set_game_mode(player, GameMode::Survival));
        assert_eq!(game.player_game_mode(player), Some(GameMode::Survival));
        let abilities = game.player_abilities(player).unwrap();
        assert!(!abilities.invulnerable && !abilities.may_fly && !abilities.instabuild);
        // A write sticks, is refused for a speed that is not a number, and a
        // mode change sets the flags again (the speeds stay).
        let mut written = abilities;
        written.may_build = false;
        written.walk_speed = 0.2;
        written.fly_speed = 0.1;
        assert!(game.player_set_abilities(player, written));
        assert_eq!(game.player_abilities(player), Some(written));
        assert_eq!(game.player_may_build(player), Some(false));
        let mut bad = written;
        bad.walk_speed = f32::NAN;
        assert!(!game.player_set_abilities(player, bad));
        assert_eq!(game.player_abilities(player), Some(written));
        assert!(game.player_set_game_mode(player, GameMode::Creative));
        let abilities = game.player_abilities(player).unwrap();
        assert!(abilities.may_build && abilities.instabuild && abilities.may_fly);
        assert_eq!((abilities.walk_speed, abilities.fly_speed), (0.2, 0.1));
        assert!(game.player_set_game_mode(player, GameMode::Survival));
        let stale = mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(WorldEpoch::new(0), player.fields().entity.id()),
            player.uuid(),
        );
        assert!(!game.player_set_game_mode(stale, GameMode::Creative));
        let other = game
            .native_lifecycle
            .epoch()
            .map(|epoch| mod_api::EntityRef::new(epoch, 13))
            .unwrap();
        game.as_guest(12, |game| {
            let player = game.player(12).unwrap();
            let entity = game.entity(12).unwrap();
            assert_eq!(player.fields().entity, entity);
            assert_eq!(entity.position(game), Some([3.0, 64.0, 5.0]));
            assert_eq!(entity.uuid(game), Some(12));
            let living = game.living(entity).unwrap();
            assert_eq!(
                living
                    .equipment(game, EquipmentSlot::MainHand)
                    .unwrap()
                    .item()
                    .id(game),
                "minecraft:stone"
            );
            assert_eq!(game.player.as_ref().unwrap().health.health(), 20.0);
            // The loaded walking speed is the movement speed's base.
            assert_eq!(
                game.player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:movement_speed")
                    .unwrap(),
                f64::from(0.25f32)
            );
            // In the player's own turn the write reaches the body as well.
            let mut a = game.player_abilities(player).unwrap();
            a.may_fly = true;
            a.walk_speed = 0.3;
            assert!(game.player_set_abilities(player, a));
            assert_eq!(game.player_abilities(player), Some(a));
            assert!(game.player.as_ref().unwrap().may_fly);
            assert_eq!(other.position(game), Some([3.0, 64.0, 5.0]));
            assert!(game.living(other).is_some());
        })
        .unwrap();
        // A mode change in a turn, then a write in the same turn: the write wins.
        game.as_guest(12, |game| {
            let player = game.player(12).unwrap();
            // The guest's own previous mode is swapped in for the turn.
            assert_eq!(
                game.player_previous_game_mode(player),
                Some(Some(GameMode::Creative))
            );
            assert_eq!(game.player_is_secondary_use_active(player), Some(false));
            game.player.as_mut().unwrap().shift_key_down = true;
            assert_eq!(game.player_is_secondary_use_active(player), Some(true));
            game.player.as_mut().unwrap().shift_key_down = false;
            assert!(game.player_set_game_mode(player, GameMode::Creative));
            assert_eq!(
                game.player_previous_game_mode(player),
                Some(Some(GameMode::Survival))
            );
            let mut a = game.player_abilities(player).unwrap();
            assert!(a.instabuild && a.may_fly);
            a.fly_speed = 0.4;
            a.walk_speed = 0.3;
            assert!(game.player_set_abilities(player, a));
        })
        .unwrap();
        let kept = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert_eq!(kept.game_mode, 1);
        assert_eq!(kept.previous_game_mode, Some(0));
        assert_eq!(
            game.previous_mode,
            Some(horizon_client::command::args::GameMode::Adventure)
        );
        assert!(kept.abilities.instabuild);
        assert_eq!(kept.abilities.flying_speed, 0.4);
        assert_eq!(kept.abilities.walking_speed, 0.3);
        // The turn's write is stored in the guest's record.
        let stored = game.lan.as_ref().unwrap().hub.guest(12).unwrap().abilities;
        assert!(stored.may_fly && stored.walking_speed == 0.3);
        let swap = game.enter_guest(12).unwrap();
        assert!(game.entity(12).is_some());
        let other = game.entity(13).unwrap();
        assert_eq!(other.position(game), Some([3.0, 64.0, 5.0]));
        assert_eq!(other.uuid(game), Some(13));
        assert_eq!(
            other.kind(game).map(|kind| kind.id(game)).as_deref(),
            Some("minecraft:player")
        );
        let living = game.living(other).unwrap();
        assert_eq!(
            living
                .equipment(game, EquipmentSlot::MainHand)
                .unwrap()
                .item()
                .id(game),
            "minecraft:stone"
        );
        let player = game.player(13).unwrap();
        assert_eq!(player.fields().entity, other);
        assert_eq!(player.game_mode(game), Some(GameMode::Survival));
        assert!(game.player_set_game_mode(player, GameMode::Creative));
        assert_eq!(player.game_mode(game), Some(GameMode::Creative));
        assert_eq!(game.lan_acting, Some(12));
        let acting = game.player(12).unwrap();
        assert!(game.player_set_game_mode(acting, GameMode::Adventure));
        assert_eq!(game.player_game_mode(acting), Some(GameMode::Adventure));
        let nested = game.enter_guest(13).unwrap();
        assert!(game.enter_guest(12).is_none());
        assert_eq!(game.lan_acting, Some(13));
        assert!(game.entity(12).is_none());
        assert!(game.player(12).is_none());
        assert!(
            game.living(mod_api::EntityRef::new(other.epoch(), 12))
                .is_none()
        );
        assert!(game.entity(13).is_some());
        game.leave_guest(nested);
        assert_eq!(game.lan_acting, Some(12));
        game.leave_guest(swap);
        assert!(game.lan_guest_swaps.is_empty());
        // A player saved in creative (game mode 1, mayfly and instabuild)
        // joins again: without force they stay creative; forced into the
        // default mode (survival) they get its abilities.
        let root = std::env::temp_dir().join(format!("abilities-force-{}", std::process::id()));
        game.world_root = root.clone();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| {
                g.game_mode = 1;
                g.abilities.update_for_mode(1);
                assert!(g.abilities.may_fly && g.abilities.instabuild);
                horizon_client::lan::playerdata::save(g, &root);
            })
            .unwrap();
        let joined = |game: &mut super::super::Game<'_>, force| {
            let host = game.lan.as_mut().unwrap();
            host.hub.config.default_game_mode = 0;
            // `IntegratedServer.getForcedGameType` forces no mode on an unpublished world.
            host.hub.config.integrated = false;
            host.hub.config.force_game_mode = force;
            host.hub
                .update_guest(13, |g| {
                    g.game_mode = 0;
                    g.abilities = Default::default();
                })
                .unwrap();
            game.lan_guest_joined(13, &[], [0.0, 64.0, 0.0]);
            let g = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            (
                g.game_mode,
                g.abilities.may_fly,
                g.abilities.instabuild,
                g.abilities.may_build,
            )
        };
        assert_eq!(joined(game, false), (1, true, true, true));
        assert_eq!(joined(game, true), (0, false, false, true));
        // A remote guest can mount through the same handle path as the acting player.
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs
            .push(horizon_client::mobs::Mob::new(21, kind, Vec3::ZERO, 0.0));
        let guest = game.entity(12).unwrap();
        let vehicle = game.entity(21).unwrap();
        assert!(game.entity_start_riding(guest, vehicle, true));
        assert_eq!(game.command_guest(12).unwrap().vehicle, Some(21));
        assert!(game.entity_stop_riding(guest));
        assert_eq!(game.command_guest(12).unwrap().vehicle, None);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.dimension = "minecraft:the_nether".into())
            .unwrap();
        assert!(!game.entity_start_riding(guest, vehicle, true));
        assert!(!game.entity_start_riding(vehicle, guest, true));
        let _ = std::fs::remove_dir_all(root);
    });
}

#[test]
#[ignore = "daily"]
fn entities_in_returns_readable_handles_and_intersects_boxes() {
    use horizon_client::entities::ArmorStand;
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        game.armor_stands
            .push(ArmorStand::new(0, Vec3::new(0.5, 0.0, 0.0), 0.0));
        assert!(game.entity(0).is_none());
        game.armor_stands
            .push(ArmorStand::new(12, Vec3::new(1.0, 0.0, 0.0), 0.0));
        let found = game
            .level_entities_in(level, [0.0, 0.0, -1.0], [0.8, 1.0, 1.0])
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(game.entity_position(found[0]), Some([1.0, 0.0, 0.0]));
        assert_eq!(
            game.entity_kind(found[0])
                .map(|kind| kind.id(game))
                .as_deref(),
            Some("minecraft:armor_stand")
        );
        assert!(
            game.level_entities_in(level, [0.0, 0.0, -1.0], [0.75, 1.0, 1.0])
                .unwrap()
                .is_empty()
        );
        assert!(
            game.level_entities_in(
                LevelRef::new(WorldEpoch::new(0), game.dim.key()),
                [0.0; 3],
                [2.0; 3]
            )
            .is_none()
        );
    });
}

#[test]
#[ignore = "daily"]
fn connectionless_guest_has_no_transport() {
    use horizon_client::lan::{
        Lan,
        chunks::ChunkEncoder,
        conn::{Holding, flush_all},
        data::SyncData,
        hub::{Hub, HubConfig},
    };
    use horizon_protocol::packets::{
        configuration::ClientInformation,
        play::{Clientbound, Distance},
    };
    use mod_api::HostTransaction;
    use std::sync::atomic::Ordering;
    with_game(|game| {
        let sync = Arc::new(SyncData::empty());
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "test".into(), 2)
        };
        let lan = Lan::start_with(sync.clone(), net).unwrap();
        let real_id = lan.shared.next_id().unwrap();
        let fake_id = lan.shared.next_id().unwrap();
        assert_ne!(real_id, fake_id);
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let config = HubConfig {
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
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let mut hub = Hub::new(
            lan,
            sync,
            encoder,
            config.clone(),
            std::sync::Arc::new(
                crate::game::test_server_load()
                    .loop_context(horizon_world::native_load_context::LoopSide::Server, []),
            ),
        );
        let motion = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
        let fake = Guest::connectionless(fake_id, 2, "fake".into(), 2, [0.0; 3], motion);
        assert!(fake.placed && fake.motion.is_some());
        assert!(fake.loaded && fake.client_loaded());
        assert!(!fake.participates_online() && !fake.participates_in_player_simulation());
        assert_eq!((fake.game_mode, fake.permission, fake.input), (0, 0, 0));
        assert!(fake.vehicle.is_none() && fake.bed.is_none() && fake.menu.is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut real = Guest::new(
            Joined {
                conn: real_id,
                uuid: 1,
                name: "real".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 1).into(),
                expected: false,
            },
            1,
            [0.0; 3],
            10,
        );
        real.placed = true;
        hub.guests.push(real);
        hub.guests.push(fake);
        assert!(hub.here(&hub.guests[0]));
        assert!(!hub.here(&hub.guests[1]));
        let packet = Clientbound::SetSimulationDistance(Distance { distance: 8 });
        let hold = Holding::start();
        hub.send_to(fake_id, &packet);
        hub.broadcast(&packet);
        hub.guests[1].sender.send_many([vec![1, 2, 3]]);
        flush_all(hub.guests.iter().map(|g| &g.sender));
        drop(hold);
        assert_eq!(hub.guests[1].sender.pending.load(Ordering::Relaxed), 0);
        assert!(rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok());
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::lan(0, "swap".into(), 2)
            },
            config,
        )
        .unwrap();
        let host = game.lan.as_mut().unwrap();
        host.hub.guests = std::mem::take(&mut hub.guests);
        {
            let value = [1600.0, 64.0, 0.0];
            host.hub.guests.update(1, |guest| guest.position = value);
        }
        game.lan_update_streaming();
        assert!(
            game.streaming
                .extra
                .iter()
                .any(|(chunk, _)| *chunk == (0, 0))
        );
        assert!(
            !game
                .streaming
                .extra
                .iter()
                .any(|(chunk, _)| *chunk == (100, 0))
        );
        game.next_entity = 100;
        game.lan.as_ref().unwrap().hub.lan.shared.next_id();
        game.lan.as_ref().unwrap().hub.lan.shared.next_id();
        let level = game.level(game.dim.id()).unwrap();
        let role = game.options.execution_role;
        game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
        assert!(game.fake_player(level, 1234, "machine").is_none());
        game.options.execution_role = role;
        let made = game.fake_player(level, 1234, "machine").unwrap();
        assert_eq!(game.fake_player(level, 1234, "machine"), Some(made));
        assert!(game.fake_player(level, 1234, "other").is_none());
        assert!(game.fake_player(level, 1, "real").is_none());
        assert_eq!(game.player_is_fake(made), Some(true));
        assert!(game.player(1234).is_none());
        let mut abilities = game.player_abilities(made).unwrap();
        abilities.may_fly = true;
        assert!(game.player_set_abilities(made, abilities));
        assert!(game.player_abilities(made).unwrap().may_fly);
        assert!(game.player_set_food_level(made, 10));
        assert!(game.player_feed(made, 3, 0.0));
        assert_eq!(game.player_food(made).unwrap().level, 13);
        assert!(game.player_set_experience_levels(made, 7));
        assert_eq!(game.player_experience(made).unwrap().level, 7);
        assert!(game.player_set_item_cooldown(made, "minecraft:stone", 20));
        assert_eq!(
            game.player_has_item_cooldown(made, "minecraft:stone"),
            Some(true)
        );
        assert!(game.player_remove_fake(made));
        assert!(!game.player_remove_fake(made));
        assert_eq!(game.player_is_fake(made), None);
        let replacement = game.fake_player(level, 1234, "machine").unwrap();
        assert_ne!(made, replacement);
        let saved_root = game.world_root.clone();
        let scratch = std::env::current_dir()
            .unwrap()
            .join("target/fake-player-save-test");
        let _ = std::fs::remove_dir_all(&scratch);
        game.world_root = scratch.clone();
        let host = game.lan.as_mut().unwrap();
        let i = host.hub.guests.iter().position(|g| g.uuid == 1234).unwrap();
        let mut actor = host.hub.guests.remove(i);
        game.save_guest(&mut actor);
        game.lan.as_mut().unwrap().hub.guests.insert(i, actor);
        assert!(!scratch.exists());
        game.world_root = saved_root;
        let conn = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == 1234)
            .unwrap()
            .conn;
        game.as_guest(conn, |game| {
            assert_eq!(game.player_permission_level(replacement), Some(0));
            assert!(!game.player_remove_fake(replacement));
            assert!(game.fake_player(level, 4321, "other").is_none());
        })
        .unwrap();
        assert!(game.player_remove_fake(replacement));
        let overworld_actor = game.fake_player(level, 2345, "parked").unwrap();
        let attachment = horizon_mod_runtime::attachments::AttachmentType {
            namespace: "test",
            name: "identity",
            default: || 0i32,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        let holder = horizon_mod_runtime::attachments::Holder::Player(2345);
        game.options.dedicated = Some(Vec::new());
        let real_holder = horizon_mod_runtime::attachments::Holder::Player(1);
        attachment
            .set(
                game.attachment_map_quiet(real_holder, mod_api::AttachmentAccess::Existing)
                    .unwrap(),
                horizon_mod_runtime::attachments::Holder::Level,
                17,
            )
            .unwrap();
        attachment
            .set(
                game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                    .unwrap(),
                horizon_mod_runtime::attachments::Holder::Level,
                3,
            )
            .unwrap();
        assert!(
            game.enter_command_level(super::super::Dim::Nether)
                .is_some()
        );
        let nether = game.level("minecraft:the_nether").unwrap();
        assert!(game.fake_player(level, 3456, "other").is_none());
        let nether_actor = game.fake_player(nether, 2345, "parked").unwrap();
        attachment
            .set(
                game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                    .unwrap(),
                horizon_mod_runtime::attachments::Holder::Level,
                8,
            )
            .unwrap();
        assert_eq!(
            attachment
                .get(
                    game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                        .unwrap(),
                    horizon_mod_runtime::attachments::Holder::Level
                )
                .unwrap(),
            8
        );
        assert_ne!(overworld_actor, nether_actor);
        let host: &mut dyn mod_api::ServerHost = game;
        let aborted: Result<(), ()> = host.transaction(|host, _| {
            attachment.set(host, holder, 99).unwrap();
            Err(())
        });
        assert!(aborted.is_err());
        assert_eq!(
            attachment
                .get(
                    game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                        .unwrap(),
                    horizon_mod_runtime::attachments::Holder::Level
                )
                .unwrap(),
            8
        );
        let place = mod_api::ItemPlace::PlayerSlot {
            player: 2345,
            slot: 0,
        };
        let sticks = mod_api::ItemResource::of(&crate::game::api_values::test_snapshot(
            &horizon_client::items::ItemStack::new("minecraft:stick", 1),
        ));
        let host: &mut dyn mod_api::ServerHost = game;
        let rolled_back: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(place.insert(host, tx, &sticks, 1), 1);
            Err(())
        });
        assert!(rolled_back.is_err());
        assert!(place.stack(game).is_none());
        assert_eq!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id as u32 == overworld_actor.entity().id())
                .unwrap()
                .inventory[0],
            None
        );
        let host: &mut dyn mod_api::ServerHost = game;
        assert_eq!(
            host.transaction(|host, tx| Ok::<_, ()>(place.insert(host, tx, &sticks, 1))),
            Ok(1)
        );
        assert_eq!(place.stack(game).unwrap().count(), 1);
        assert_eq!(game.fake_player(nether, 2345, "parked"), Some(nether_actor));
        assert!(game.player_set_experience_levels(nether_actor, 8));
        assert!(game.player_set_experience_levels(overworld_actor, 3));
        assert_eq!(game.player_experience(nether_actor).unwrap().level, 8);
        assert_eq!(game.player_experience(overworld_actor).unwrap().level, 3);
        assert!(
            game.enter_command_level(super::super::Dim::Overworld)
                .is_some()
        );
        assert_eq!(
            attachment
                .get(
                    game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                        .unwrap(),
                    horizon_mod_runtime::attachments::Holder::Level
                )
                .unwrap(),
            3
        );
        assert!(game.player_remove_fake(overworld_actor));
        assert_eq!(
            attachment
                .get(
                    game.attachment_map_quiet(real_holder, mod_api::AttachmentAccess::Existing)
                        .unwrap(),
                    horizon_mod_runtime::attachments::Holder::Level
                )
                .unwrap(),
            17
        );
        game.enter_command_level(super::super::Dim::Nether).unwrap();
        assert_eq!(
            attachment
                .get(
                    game.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                        .unwrap(),
                    horizon_mod_runtime::attachments::Holder::Level
                )
                .unwrap(),
            8
        );
        assert!(game.player_remove_fake(nether_actor));
        game.enter_command_level(super::super::Dim::Overworld)
            .unwrap();
        game.options.dedicated = None;
        let players = game.native_server_players();
        assert_eq!(players.len(), 1);
        assert_eq!(players[0].uuid(), 1);
        // A fake record in the Nether does not keep that level ticking.
        {
            let value = "minecraft:the_nether".into();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(1, |guest| guest.dimension = value);
        }
        let ticking = game.levels_to_tick();
        assert!(!ticking.contains(&super::super::Dim::Nether));
        {
            let value = "minecraft:the_nether".into();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.dimension = value);
        }
        assert!(game.levels_to_tick().contains(&super::super::Dim::Nether));
        {
            let value = "minecraft:overworld".into();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.dimension = value);
        }
        game.lan_acting = Some(real_id);
        let selector = horizon_client::command::args::Selector {
            kind: 'a',
            limit: usize::MAX,
            ..Default::default()
        };
        assert_eq!(game.select(&selector).len(), 1);
        let named = horizon_client::command::args::Selector {
            player_name: Some("fake".into()),
            ..Default::default()
        };
        assert!(game.select(&named).is_empty());
        assert!(game.run_command_quietly("list"));
        assert!(!game.run_command_quietly("tp fake 0 64 0"));
        game.lan_acting = None;
        for (conn, learns) in [(fake_id, false), (real_id, true)] {
            game.as_guest(conn, |game| {
                let mut book = horizon_client::items::ItemStack::new("minecraft:knowledge_book", 1);
                book.data_mut().set_other(
                    "minecraft:recipes",
                    Some(horizon_core::nbt::Tag::List(vec![
                        horizon_core::nbt::Tag::String("minecraft:stick".into()),
                    ])),
                );
                let slot = game.held_slot();
                *game.stack_in_mut(slot) = Some(book.clone());
                assert!(game.use_knowledge_book(&book));
                assert!(game.stack_in(slot).is_none());
                assert_eq!(game.level.recipe_book.knows("minecraft:stick"), learns);
            })
            .unwrap();
        }
        game.guest_packets
            .push(Clientbound::SetSimulationDistance(Distance { distance: 4 }));
        game.as_guest(fake_id, |game| {
            assert!(game.lan_acting_fake);
            assert!(game.player.as_ref().is_some_and(|p| p.client_loaded));
            assert!(game.player_view().is_none());
            let mut visited = 0;
            game.for_each_player(|_| visited += 1);
            assert_eq!(visited, 0);
            let before = game.stats.get("custom", "minecraft:jump");
            game.award_stat("custom", "minecraft:jump", 1);
            assert_eq!(game.stats.get("custom", "minecraft:jump"), before);
            game.trigger("minecraft:tick", |_, _| panic!("fake criterion evaluated"));
            assert_eq!(game.award_recipes(&["minecraft:test".into()]), 0);
            let source = horizon_client::command::args::Selector {
                kind: 's',
                limit: 1,
                ..Default::default()
            };
            assert_eq!(
                game.select(&source),
                vec![super::super::commands::Target::Player]
            );
            let named = horizon_client::command::args::Selector {
                player_name: Some("fake".into()),
                ..Default::default()
            };
            assert!(game.select(&named).is_empty());
            let uuid = horizon_client::command::args::Selector {
                uuid: Some(2),
                ..Default::default()
            };
            assert!(game.select(&uuid).is_empty());
            game.guest_packets
                .push(Clientbound::SetSimulationDistance(Distance {
                    distance: 12,
                }));
            game.guest_entity_events.push(3);
            game.guest_cooldowns.push(("minecraft:test".into(), 20));
        })
        .unwrap();
        assert_eq!(game.guest_packets.len(), 1);
        assert!(game.guest_entity_events.is_empty() && game.guest_cooldowns.is_empty());
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[1]
                .sender
                .pending
                .load(Ordering::Relaxed),
            0
        );
        assert!(rx.try_recv().is_err());
        let outer = game.enter_guest(real_id).unwrap();
        assert!(!game.lan_acting_fake);
        game.guest_cooldowns.push(("minecraft:real".into(), 7));
        game.guest_player_sounds
            .push(("outer".into(), [0.0; 3], 1.0, 1.0));
        game.as_guest(fake_id, |game| {
            assert!(game.lan_acting_fake);
            game.guest_cooldowns.push(("minecraft:fake".into(), 20));
        })
        .unwrap();
        assert!(!game.lan_acting_fake);
        assert_eq!(game.guest_cooldowns.len(), 1);
        assert_eq!(&*game.guest_cooldowns[0].0, "minecraft:real");
        assert_eq!(game.guest_player_sounds[0].0, "outer");
        game.guest_player_sounds.clear();
        game.leave_guest(outer);
        let out = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        let horizon_client::lan::Out::Packet(body) = out else {
            panic!("expected cooldown packet")
        };
        let mut reader = horizon_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let packet = Clientbound::decode(id, reader.rest()).unwrap();
        let Clientbound::Cooldown(cooldown) = packet else {
            panic!("expected cooldown")
        };
        assert_eq!(cooldown.group, "minecraft:real");
        assert_eq!(cooldown.duration, 7);
        assert!(rx.try_recv().is_err());

        // A real turn nested in a fake must not receive the fake's cooldown.
        let outer = game.enter_guest(fake_id).unwrap();
        assert!(game.lan_acting_fake);
        game.guest_cooldowns
            .push(("minecraft:fake_outer".into(), 8));
        game.guest_player_sounds
            .push(("fake_outer".into(), [0.0; 3], 1.0, 1.0));
        game.as_guest(real_id, |game| {
            assert!(!game.lan_acting_fake);
            let before = game.stats.get("custom", "minecraft:jump");
            game.award_stat("custom", "minecraft:jump", 1);
            assert_eq!(game.stats.get("custom", "minecraft:jump"), before + 1);
            game.guest_cooldowns
                .push(("minecraft:real_inner".into(), 9));
        })
        .unwrap();
        assert!(game.lan_acting_fake);
        assert_eq!(&*game.guest_cooldowns[0].0, "minecraft:fake_outer");
        assert_eq!(game.guest_player_sounds[0].0, "fake_outer");
        game.guest_player_sounds.clear();
        game.leave_guest(outer);
        let horizon_client::lan::Out::Packet(body) =
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
        else {
            panic!("expected cooldown")
        };
        let mut reader = horizon_protocol::buf::Reader::new(&body);
        let id = reader.varint().unwrap();
        let Clientbound::Cooldown(cooldown) = Clientbound::decode(id, reader.rest()).unwrap()
        else {
            panic!("expected cooldown")
        };
        assert_eq!(cooldown.group, "minecraft:real_inner");
        assert!(rx.try_recv().is_err());

        // Two real nested turns deliver each queue to its own connection.
        let (tx2, rx2) = std::sync::mpsc::channel();
        let mut second = Guest::new(
            Joined {
                conn: 3,
                uuid: 3,
                name: "second".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx2, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 3).into(),
                expected: false,
            },
            3,
            [0.0; 3],
            10,
        );
        second.placed = true;
        game.lan.as_mut().unwrap().hub.guests.push(second);
        let outer = game.enter_guest(real_id).unwrap();
        game.guest_cooldowns
            .push(("minecraft:real_outer".into(), 10));
        game.guest_player_sounds
            .push(("real_outer".into(), [0.0; 3], 1.0, 1.0));
        game.as_guest(3, |game| {
            assert_eq!(game.lan_acting, Some(3));
            assert!(
                game.as_guest(real_id, |_| panic!("active guest re-entered"))
                    .is_none()
            );
            assert_eq!(game.lan_acting, Some(3));
            game.guest_cooldowns
                .push(("minecraft:real_second".into(), 11))
        })
        .unwrap();
        assert_eq!(&*game.guest_cooldowns[0].0, "minecraft:real_outer");
        assert_eq!(game.guest_player_sounds[0].0, "real_outer");
        game.guest_player_sounds.clear();
        game.leave_guest(outer);
        for (receiver, expected) in [
            (&rx, "minecraft:real_outer"),
            (&rx2, "minecraft:real_second"),
        ] {
            let horizon_client::lan::Out::Packet(body) = receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
            else {
                panic!("expected cooldown")
            };
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            let Clientbound::Cooldown(cooldown) = Clientbound::decode(id, reader.rest()).unwrap()
            else {
                panic!("expected cooldown")
            };
            assert_eq!(cooldown.group, expected);
            assert!(receiver.try_recv().is_err());
        }
        let fake = game.fake_player(level, 5678, "joiner").unwrap();
        game.enter_command_level(super::super::Dim::Nether).unwrap();
        let nether = game.level("minecraft:the_nether").unwrap();
        let other_fake = game.fake_player(nether, 5678, "joiner").unwrap();
        game.enter_command_level(super::super::Dim::Overworld)
            .unwrap();
        let saved_root = game.world_root.clone();
        let scratch = std::env::current_dir()
            .unwrap()
            .join("target/fake-login-save-test");
        let _ = std::fs::remove_dir_all(&scratch);
        game.world_root = scratch.clone();
        let shared = &game.lan.as_ref().unwrap().hub.lan.shared;
        let conn = shared.next_id().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        shared
            .events
            .send(horizon_client::lan::NetEvent::Joined(Box::new(Joined {
                conn,
                uuid: 5678,
                name: "joiner".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 1).into(),
                expected: false,
            })))
            .unwrap();
        use mod_api;
        struct Logout(std::sync::Arc<std::sync::atomic::AtomicUsize>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Logout {
            fn player_logged_out(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PlayerLoggedOutEvent<'_>,
            ) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let logouts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "logout-test",
            Box::new(Logout(logouts.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            game.native_player_logged_out(0, "control");
            assert_eq!(logouts.swap(0, std::sync::atomic::Ordering::Relaxed), 1);
            game.tick_lan_packets();
            assert_eq!(logouts.load(std::sync::atomic::Ordering::Relaxed), 0);
        });
        assert_eq!(game.player_is_fake(fake), None);
        assert_eq!(game.player_is_fake(other_fake), None);
        assert!(
            !horizon_client::lan::playerdata::path(&scratch, 5678).exists(),
            "fake login replacement saved player data"
        );
        game.world_root = saved_root;
        let matching: Vec<_> = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .filter(|g| g.uuid == 5678)
            .collect();
        assert_eq!(matching.len(), 1);
        assert!(matching[0].participates_online());
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "logout-shutdown-test",
            Box::new(Logout(logouts.clone())),
        )]
        .into();
        let real_count = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .count();
        mod_platform::testing::with_mods(mods, || game.native_players_leaving());
        assert_eq!(logouts.load(Ordering::Relaxed), real_count);
        game.lan.as_mut().unwrap().play.entry(fake_id).or_default();
        game.award_leave_game_to_all();
        let host = game.lan.as_mut().unwrap();
        assert!(!host.play.get(&fake_id).unwrap().left_game);
        assert!(host.play.get(&real_id).unwrap().left_game);
        host.hub.ticks = 2401;
        assert_eq!(game.ban_ip_target("fake"), None);
        assert_eq!(game.ban_ip_target("real").as_deref(), Some("127.0.0.1"));
        game.kick_idle(1);
        let host = game.lan.as_ref().unwrap();
        assert!(host.hub.guest(fake_id).unwrap().left_reason.is_empty());
        assert!(!host.hub.guest(real_id).unwrap().left_reason.is_empty());
        let old = game.fake_player(level, 6789, "reopen").unwrap();
        game.native_lifecycle_world_closed();
        game.native_lifecycle_open_started();
        let reopened = game.level(game.dim.id()).unwrap();
        assert_ne!(level.epoch(), reopened.epoch());
        assert_eq!(game.player_is_fake(old), None);
        let fresh = game.fake_player(reopened, 6789, "reopen").unwrap();
        assert_ne!(fresh, old);
    });
}
