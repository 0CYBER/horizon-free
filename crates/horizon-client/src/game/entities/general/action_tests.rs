//! Declared types through the command dispatcher and the same handles a server mod uses.
use super::save_load_tests::{saved_chunk, with_types_and};
use crate::game::Game;
use horizon_client::chunk::Chunk;
use horizon_client::lan::entity::{Riding, States};
use horizon_client::text::Text;
use mod_api::{EntityRef, EntitySpawn, Flow, Hooks, LeaveReason, ServerHost, SpawnBody};
use std::sync::{Arc, Mutex};

fn with_rows(mods: Vec<mod_api::ModEntry>, test: impl FnOnce(&mut Game<'_>)) {
    with_types_and(mods, |game| {
        game.options.dedicated = Some(Vec::new());
        game.native_level_opened(crate::game::Dim::Overworld);
        game.build_registries();
        game.reset_entity_residency();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        test(game);
    });
}

fn spawn(game: &mut Game<'_>, kind: &str, x: f64) -> EntityRef {
    let level = game.level(game.dim.id()).unwrap();
    level
        .spawn_entity(
            game,
            kind,
            [x, 64.0, 0.5],
            &EntitySpawn::new(SpawnBody::General),
        )
        .unwrap()
}

fn command(game: &mut Game<'_>, line: &str) -> i32 {
    game.execute_line(line, game.player_source()).unwrap()
}

#[test]
#[ignore = "daily"]
fn selectors_teleport_rotate_and_kill_the_named_declared_rows() {
    #[derive(Clone, Default)]
    struct Observer {
        left: Arc<Mutex<Vec<(u32, String, LeaveReason)>>>,
        teleported: Arc<Mutex<Vec<(u32, [f64; 3], [f64; 3])>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn entity_leave_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            self.left
                .lock()
                .unwrap()
                .push((event.entity, event.kind.into(), event.reason));
        }
        fn entity_teleport(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::EntityTeleportEvent<'_>,
        ) {
            self.teleported
                .lock()
                .unwrap()
                .push((event.entity, event.from, event.to));
        }
    }
    let observer = Observer::default();
    let listener = mod_api::ModEntry::new("observer", Box::new(observer.clone()));
    with_rows(vec![listener], |game| {
        let one = spawn(game, "mymod:robot", 0.5);
        let two = spawn(game, "mymod:robot", 1.5);
        let ghost = spawn(game, "mymod:ghost", 2.5);
        assert_eq!(one.kind(game).unwrap().id(game), "mymod:robot");
        assert_eq!(ghost.kind(game).unwrap().id(game), "mymod:ghost");
        assert!(game.entity_set_custom_name(one, Some(Text::literal("Clank"))));
        assert_eq!(game.entity_custom_name(one).unwrap().plain(), "Clank");
        assert!(one.set_velocity(game, [0.25, 0.5, 0.75]));
        game.chat_capture = Some(Vec::new());
        assert_eq!(
            command(game, "tp @e[type=mymod:robot,name=Clank] 8 70 3 400 -120"),
            1
        );
        assert_eq!(one.position(game), Some([8.5, 70.0, 3.5]));
        assert_eq!(one.previous_position(game), one.position(game));
        assert_eq!(one.velocity(game), Some([0.0; 3]));
        assert_eq!(one.on_ground(game), Some(true));
        assert_eq!(one.rotation(game), Some([40.0, -90.0]));
        assert_eq!(one.previous_rotation(game), one.rotation(game));
        assert_eq!(two.position(game), Some([1.5, 64.0, 0.5]));
        assert_eq!(
            *observer.teleported.lock().unwrap(),
            [(one.id(), [0.5, 64.0, 0.5], [8.5, 70.0, 3.5])]
        );
        assert!(one.set_velocity(game, [0.25, 0.5, 0.75]));
        assert_eq!(
            command(
                game,
                "rotate @e[type=mymod:robot,y_rotation=40,limit=1] 75 110"
            ),
            1
        );
        assert_eq!(one.rotation(game), Some([75.0, 90.0]));
        assert_eq!(one.previous_rotation(game), one.rotation(game));
        assert_eq!(one.velocity(game), Some([0.25, 0.5, 0.75]));
        assert_eq!(
            command(
                game,
                "tp @e[type=mymod:ghost] @e[type=mymod:robot,name=Clank,limit=1]"
            ),
            1
        );
        assert_eq!(ghost.position(game), one.position(game));
        assert_eq!(ghost.rotation(game), one.rotation(game));
        // The chunk walk must write the new pose, omit the NoSave ghost,
        // and never bring back a killed row awaiting its deferred sweep.
        let saved = saved_chunk(game, (0, 0));
        assert_eq!(saved.len(), 2);
        let clank = saved
            .iter()
            .map(|tag| super::record_from_compound(tag).unwrap())
            .find(|row| {
                row.custom_name
                    .as_ref()
                    .is_some_and(|name| name.plain() == "Clank")
            })
            .unwrap();
        assert_eq!(clank.position, [8.5, 70.0, 3.5]);
        assert_eq!(clank.rotation, [75.0, 90.0]);
        assert!(clank.on_ground);
        assert_eq!(command(game, "kill @e[type=mymod:robot]"), 2);
        assert_eq!(one.kind(game), None);
        assert_eq!(two.position(game), None);
        assert!(saved_chunk(game, (0, 0)).is_empty());
        assert_eq!(ghost.position(game), Some([8.5, 70.0, 3.5]));
        assert_eq!(command(game, "kill @e[type=mymod:ghost]"), 1);
        assert_eq!(ghost.position(game), None);
        let messages = game.chat_capture.take().unwrap();
        let clank = Text::literal("Clank").component();
        assert_eq!(messages[0].component()["with"][0], clank);
        assert_eq!(messages[1].component()["with"][0], clank);
        assert_eq!(messages[2].component()["with"][1], clank);
        assert_eq!(messages[3].component()["with"][0], 2);
        assert_eq!(
            messages[4].component()["with"][0]["translate"],
            "entity.mymod.ghost"
        );
        let mut left = observer.left.lock().unwrap();
        left.sort_by_key(|e| e.0);
        assert_eq!(
            *left,
            [
                (one.id(), "mymod:robot".to_owned(), LeaveReason::Killed),
                (two.id(), "mymod:robot".to_owned(), LeaveReason::Killed),
                (ghost.id(), "mymod:ghost".to_owned(), LeaveReason::Killed),
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn host_moves_honor_bounds_collision_and_transition_motion() {
    with_rows(Vec::new(), |game| {
        let row = spawn(game, "mymod:robot", 0.5);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(2, 64, 0, stone).unwrap();
        let stale = EntityRef::new(mod_api::WorldEpoch::new(row.epoch().get() + 1), row.id());
        assert!(!stale.teleport_to(game, [4.0; 3], None));
        assert!(!stale.set_rotation(game, 90.0, 10.0));
        assert!(!stale.discard(game));
        game.enter_level(crate::game::Dim::Nether).unwrap();
        assert!(!row.teleport_to(game, [2.0; 3], None));
        assert!(!row.move_by(game, [1; 3]));
        assert!(!row.discard(game));
        game.enter_level(crate::game::Dim::Overworld).unwrap();
        assert!(row.move_self(game, [4.0, 0.0, 0.0]));
        assert!((row.position(game).unwrap()[0] - 1.6).abs() < 1e-6);
        assert_eq!(row.previous_position(game), Some([0.5, 64.0, 0.5]));
        assert!(row.set_rotation(game, 15.0, 370.0));
        assert_eq!(row.rotation(game), Some([15.0, 10.0]));
        assert_eq!(row.previous_rotation(game), Some([0.0; 2]));
        assert!(row.set_velocity(game, [1.0, 2.0, 3.0]));
        assert!(row.teleport_to_level(
            game,
            "minecraft:overworld",
            [8.5, 64.0, 7.5],
            Some([-90.0, 360.0])
        ));
        assert_eq!(row.previous_rotation(game), Some([-90.0, 90.0]));
        assert!(row.move_by(game, [1, 2, -3]));
        assert_eq!(row.position(game), Some([9.5, 66.0, 4.5]));
        assert_eq!(row.velocity(game), Some([1.0, 2.0, 3.0]));
        assert!(!row.teleport_to(game, [30_000_000.0, 64.0, 0.0], None));
        assert!(!row.teleport_to(game, [0.0; 3], Some([0.0, f32::NAN])));
        assert!(!row.set_rotation(game, f32::INFINITY, 0.0));
        assert_eq!(row.position(game), Some([9.5, 66.0, 4.5]));
        assert_eq!(row.rotation(game), Some([-90.0, 90.0]));
        assert!(row.teleport_to(game, [1.5, 72.0, 1.5], Some([115.0, 20.0])));
        assert_eq!(row.velocity(game), Some([0.0; 3]));
        let mut states = States::default();
        game.lan_general_states(&mut states, 0);
        let state = &states.as_slice()[0];
        assert_eq!(state.position, [1.5, 72.0, 1.5]);
        assert_eq!((state.yaw, state.pitch), (115.0, 20.0));
        assert!(row.discard(game));
        assert!(!row.teleport_to(game, [0.0; 3], None));
        assert!(!row.set_rotation(game, 60.0, 0.0));
        assert!(!row.move_by(game, [1, 0, 0]));
        let mut after = States::default();
        game.lan_general_states(&mut after, 0);
        assert!(after.as_slice().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn vehicle_transition_carries_riders_but_direct_teleport_dismounts() {
    with_rows(Vec::new(), |game| {
        let vehicle = spawn(game, "mymod:robot", 1.5);
        let rider = spawn(game, "mymod:ghost", 2.5);
        assert_eq!(rider.name(game).as_deref(), Some("entity.mymod.ghost"));
        assert!(game.entity_set_dimensions(vehicle, 1.0, 2.5));
        assert_eq!(vehicle.eye_height(game), Some(2.125));
        assert!(rider.start_riding(game, vehicle, false));
        assert!(!rider.move_by(game, [1, 0, 0]));
        assert!(!rider.move_self(game, [1.0, 0.0, 0.0]));
        assert!(!vehicle.move_self(game, [1.0, 0.0, 0.0]));
        game.tickets.update(None);
        game.begin_ordered_ticks();
        game.tick_general().unwrap();
        assert_eq!(rider.position(game), Some([1.5, 66.5, 0.5]));
        assert!(rider.set_rotation(game, 40.0, 10.0));
        assert_eq!(command(game, "tp @e[type=mymod:robot] 7 70 8 90 5"), 1);
        assert_eq!(rider.position(game), Some([7.5, 72.5, 8.5]));
        assert_eq!(rider.rotation(game), Some([130.0, 15.0]));
        assert_eq!(rider.vehicle(game), Some(vehicle));
        let mut riding = Riding::default();
        game.lan_riding(&[], &mut riding);
        assert_eq!(riding.passengers(vehicle.id() as i32), [rider.id() as i32]);
        assert_eq!(
            command(game, "rotate @e[type=mymod:ghost,limit=1] 45 -15"),
            1
        );
        assert_eq!(rider.vehicle(game), Some(vehicle));
        assert_eq!(rider.rotation(game), Some([45.0, -15.0]));
        assert_eq!(command(game, "tp @e[type=mymod:ghost] 4.0 64 2.0"), 1);
        assert_eq!(rider.vehicle(game), None);
        assert_eq!(rider.position(game), Some([4.0, 64.0, 2.0]));
        assert!(rider.start_riding(game, vehicle, true));
        let pig_id = game.take_entity_id();
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            pig_id,
            pig,
            horizon_core::geometry::Vec3::new(7.5, 72.5, 8.5),
            0.0,
        ));
        let pig = game.entity(pig_id).unwrap();
        assert!(pig.start_riding(game, vehicle, true));
        assert!(!vehicle.teleport_to_level(game, "minecraft:the_nether", [1.5, 65.0, 1.5], None));
        assert_eq!(pig.vehicle(game), Some(vehicle));
        assert_eq!(rider.vehicle(game), Some(vehicle));
        assert_eq!(command(game, "kill @e[type=mymod:robot]"), 1);
        assert_eq!(pig.is_passenger(game), Some(false));
        assert_eq!(rider.is_passenger(game), Some(false));
    });
}

#[test]
#[ignore = "daily"]
fn canceled_command_still_counts_its_row_but_only_the_redirected_row_lands() {
    struct Redirect;
    #[mod_api::__subscriptions]
    impl Hooks for Redirect {
        fn teleport_command(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::TeleportCommandEvent<'_>,
        ) -> Flow {
            if event.from[0] == 0.5 {
                return Flow::Cancel;
            }
            *event.to = [6.5, 74.0, 8.5];
            Flow::Continue
        }
    }
    with_rows(
        vec![mod_api::ModEntry::new("redirect", Box::new(Redirect))],
        |game| {
            let stay = spawn(game, "mymod:robot", 0.5);
            let go = spawn(game, "mymod:robot", 1.5);
            assert!(stay.set_velocity(game, [0.25, -0.5, 0.75]));
            assert_eq!(command(game, "tp @e[type=mymod:robot] 9 70 3 35 15"), 2);
            assert_eq!(stay.position(game), Some([0.5, 64.0, 0.5]));
            assert_eq!(stay.velocity(game), Some([0.25, -0.5, 0.75]));
            assert_eq!(stay.rotation(game), Some([0.0; 2]));
            assert_eq!(stay.on_ground(game), Some(false));
            assert_eq!(go.position(game), Some([6.5, 74.0, 8.5]));
            assert_eq!(go.rotation(game), Some([35.0, 15.0]));
            assert_eq!(go.on_ground(game), Some(true));
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_veto_or_discard_during_dismount_stops_the_teleport() {
    struct Veto;
    #[mod_api::__subscriptions]
    impl Hooks for Veto {
        fn entity_mount(
            &self,
            host: &mut dyn ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> Flow {
            if event.mounting {
                return Flow::Continue;
            }
            if event.kind == "mymod:ghost" {
                assert!(host.entity(event.entity).unwrap().discard(host));
                return Flow::Continue;
            }
            Flow::Cancel
        }
    }
    with_rows(
        vec![mod_api::ModEntry::new("veto", Box::new(Veto))],
        |game| {
            let vehicle = spawn(game, "mymod:robot", 0.5);
            let rider = spawn(game, "mymod:robot", 1.5);
            let ghost = spawn(game, "mymod:ghost", 2.5);
            assert!(rider.start_riding(game, vehicle, true));
            assert!(ghost.start_riding(game, vehicle, true));
            assert!(game.entity_set_custom_name(rider, Some(Text::literal("Sitting"))));
            assert!(rider.set_velocity(game, [0.25, -0.5, 0.75]));
            assert!(!rider.teleport_to(game, [7.0; 3], Some([90.0, 30.0])));
            // Both TeleportCommand forms track the selected entity even when
            // teleportTo refuses. Only a successful placement lands the rider.
            assert_eq!(command(game, "tp @e[name=Sitting] 8 70 3"), 1);
            assert_eq!(
                command(game, "tp @e[name=Sitting] @e[type=mymod:ghost,limit=1]"),
                1
            );
            assert_eq!(rider.vehicle(game), Some(vehicle));
            assert_eq!(rider.position(game), Some([1.5, 64.0, 0.5]));
            assert_eq!(rider.velocity(game), Some([0.25, -0.5, 0.75]));
            assert_eq!(rider.on_ground(game), Some(false));
            assert!(!ghost.teleport_to(game, [7.0; 3], None));
            assert_eq!(ghost.position(game), None);
            assert_eq!(vehicle.passengers(game).unwrap(), [rider]);
        },
    );
}

#[test]
#[ignore = "daily"]
fn killed_general_vehicle_waits_for_a_guests_vetoed_dismount() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Veto(Arc<AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for Veto {
        fn entity_mount(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> Flow {
            if !event.mounting && event.kind == "minecraft:player" && self.0.load(Ordering::Relaxed)
            {
                return Flow::Cancel;
            }
            Flow::Continue
        }
    }
    let veto = Arc::new(AtomicBool::new(true));
    let listener = mod_api::ModEntry::new("veto", Box::new(Veto(veto.clone())));
    with_rows(vec![listener], |game| {
        crate::game::native_player_death::tests::add_guest(game);
        let vehicle = spawn(game, "mymod:robot", 0.5);
        let id = vehicle.id();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.vehicle = Some(id));
        assert_eq!(command(game, "kill @e[type=mymod:robot]"), 1);
        game.native_removals_flush();
        assert!(game.entity(id).is_none());
        assert_eq!(game.guest_current_vehicle(1), Some(id));
        game.guest_vehicle_tick(1);
        assert_eq!(game.guest_current_vehicle(1), Some(id));
        assert!(saved_chunk(game, (0, 0)).is_empty());

        veto.store(false, Ordering::Relaxed);
        game.native_removals_flush();
        assert_eq!(game.guest_current_vehicle(1), None);
        assert!(game.general_row(id).is_none());
    });
}
