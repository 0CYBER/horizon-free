#[test]
#[ignore = "daily"]
fn a_level_ref_draws_from_its_levels_own_stream() {
    use horizon_core::random::RandomSource;

    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        // The level in place: the draws advance `World.random` itself.
        let mut expected = game.world.random.clone();
        let host: &mut dyn ServerHost = game;
        let drawn: Vec<i32> = (0..3)
            .map(|_| level.with_random(&mut *host, |r| r.next_int()).unwrap())
            .collect();
        let want: Vec<i32> = (0..3).map(|_| expected.next_int()).collect();
        assert_eq!(drawn, want);
        assert_eq!(game.world.random.next_int(), expected.next_int());

        // A parked level answers with its own stream, not the one in place.
        let other = if game.dim == Dim::Nether {
            Dim::End
        } else {
            Dim::Nether
        };
        let parked = LevelRef::new(level.epoch(), other.key());
        let host: &mut dyn ServerHost = game;
        assert!(parked.random(&*host).is_none(), "not open yet");
        let back = game.dim;
        game.enter_level(other).unwrap();
        game.enter_level(back).unwrap();
        let mut expected = game
            .levels
            .parked_world_of(other.id())
            .unwrap()
            .random
            .clone();
        let in_place = game.world.random.clone();
        let host: &mut dyn ServerHost = game;
        let drawn = parked.with_random(&mut *host, |r| r.next_long()).unwrap();
        assert_eq!(drawn, expected.next_long());
        let mut after = game
            .levels
            .parked_world_of(other.id())
            .unwrap()
            .random
            .clone();
        assert_eq!(after.next_long(), expected.next_long());
        let mut untouched = in_place;
        assert_eq!(game.world.random.next_long(), untouched.next_long());

        // A handle of an earlier open names nothing.
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), game.dim.key());
        let host: &mut dyn ServerHost = game;
        assert!(stale.with_random(&mut *host, |r| r.next_int()).is_none());
    });
}

fn in_mod(id: &'static str) -> mod_api::content::crash::ModGuard {
    mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
        id,
        hook: "test",
        part: None,
    })
}

use horizon_client::mod_chunk_tickets::{ModTicket, TicketOwner};
use mod_api::{
    self, Hooks, ModEntry, Registrar, ServerHost, TicketController, ValidateTicketsEvent, testing,
};

/// Registers three controllers: `quarry` and `drill` validate, `plain` doesn't. `quarry`'s
/// validation prunes the block at [1, 64, 1]; each validation tells what it was shown.
struct Machines;
#[mod_api::__subscriptions]
impl Hooks for Machines {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        r.register_ticket_controller("quarry", true);
        r.register_ticket_controller("machines:drill", true);
        r.register_ticket_controller("plain", false);
    }
    fn validate_tickets(&self, _: &mut dyn ServerHost, e: &mut ValidateTicketsEvent<'_>) {
        SEEN.with_borrow_mut(|seen| {
            seen.push((
                e.controller.id(),
                e.validation
                    .block_tickets()
                    .into_iter()
                    .map(|(pos, _)| pos)
                    .collect(),
            ))
        });
        if e.controller.id() == "machines:quarry" {
            e.validation.remove_block_tickets([1, 64, 1]);
        }
    }
}
/// Registers one validating controller, and prunes everything it is shown.
struct Other;
#[mod_api::__subscriptions]
impl Hooks for Other {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        r.register_ticket_controller("vault", true);
    }
    fn validate_tickets(&self, _: &mut dyn ServerHost, e: &mut ValidateTicketsEvent<'_>) {
        SEEN.with_borrow_mut(|seen| {
            seen.push((
                e.controller.id(),
                e.validation
                    .block_tickets()
                    .into_iter()
                    .map(|(pos, _)| pos)
                    .collect(),
            ))
        });
        e.validation.remove_block_tickets([1, 64, 1]);
    }
}
thread_local! {
    /// What each validation was shown: its controller, then the block positions.
    static SEEN: std::cell::RefCell<Vec<(&'static str, Vec<[i32; 3]>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn mods() -> mod_api::Mods {
    vec![
        ModEntry::new("machines", Box::new(Machines)),
        ModEntry::new("other", Box::new(Other)),
    ]
    .into()
}
fn controller(id: &str) -> TicketController {
    testing::ticket_controller(id).unwrap()
}
/// The slot of a registered controller id.
fn known_slot(id: &str) -> Option<u32> {
    TicketController::from_id(id).map(TicketController::slot)
}
fn quarry() -> TicketController {
    controller("machines:quarry")
}
/// A game whose mods are `Machines` and `Other`, with their controllers registered.
fn with_machines(test: impl FnOnce(&mut super::super::Game<'_>)) {
    mod_platform::testing::with_mods(mods(), || with_chunk_streaming(test));
}

/// A request made without generation for a chunk the save lacks answers `Absent` and holds
/// nothing; with generation it holds the chunk and is `Pending`; the ticket is the calling
/// mod's own, released once, and another mod can neither read nor release it.
#[test]
#[ignore = "daily"]
fn chunk_requests_hold_only_what_they_ask_for_and_release_once() {
    use mod_api::ChunkTicketState;
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        // Outside a mod's hook there is no caller to own a request.
        assert_eq!(
            game.level_request_chunk(level, [50, 50], quarry(), true),
            None
        );
        let guard = in_mod("machines");
        assert_eq!(
            game.level_request_chunk(level, [50, 50], controller("other:vault"), true),
            None,
            "another mod's controller"
        );
        let absent = game
            .level_request_chunk(level, [50, 50], quarry(), false)
            .unwrap();
        assert_eq!(
            game.chunk_request_ticket_state(absent),
            Some(ChunkTicketState::Absent)
        );
        assert!(
            !game.streaming.mod_tickets().holds((50, 50)),
            "nothing held"
        );
        let held = game
            .level_request_chunk(level, [51, 51], quarry(), true)
            .unwrap();
        assert_eq!(
            game.chunk_request_ticket_state(held),
            Some(ChunkTicketState::Pending)
        );
        assert!(game.streaming.mod_tickets().holds((51, 51)));
        drop(guard);
        let _other = in_mod("other");
        assert_eq!(
            game.chunk_request_ticket_state(held),
            None,
            "not the owner's"
        );
        assert!(!game.chunk_request_ticket_release(held));
        drop(_other);
        let _guard = in_mod("machines");
        assert!(game.chunk_request_ticket_release(held));
        assert!(!game.chunk_request_ticket_release(held), "released once");
        assert_eq!(game.chunk_request_ticket_state(held), None);
        assert!(!game.streaming.mod_tickets().holds((51, 51)));
        assert!(game.chunk_request_ticket_release(absent));
    });
}

#[test]
#[ignore = "daily"]
fn chunk_ticket_diagnostics_distinguish_direct_sources_and_propagated_status() {
    use crate::game::execution_role::ExecutionRole;
    use horizon_client::{
        motion::PlayerMotion,
        ticket_levels::{Sources, ViewedTicket},
    };
    use horizon_core::geometry::Vec3;
    use mod_api::FullChunkStatus::{self, BlockTicking, EntityTicking, Full, Inaccessible};

    with_machines(|game| {
        let insert = |game: &mut super::Game<'_>, level: LevelRef, [x, z]: [i32; 2]| {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            game.chunk(level, [x, z]).unwrap()
        };
        let reads = |game: &super::Game<'_>,
                     chunk: ChunkRef,
                     status: FullChunkStatus,
                     direct: &[(&str, i32)]| {
            assert_eq!(chunk.full_status(game), Some(status), "{chunk:?}");
            let tickets = chunk.tickets(game).unwrap();
            let actual: Vec<_> = tickets.iter().map(|t| (t.kind.as_str(), t.level)).collect();
            assert_eq!(actual, direct, "{chunk:?}");
        };
        let unavailable = |game: &super::Game<'_>, chunk: ChunkRef| {
            assert_eq!(chunk.full_status(game), None, "{chunk:?}");
            assert_eq!(chunk.tickets(game), None, "{chunk:?}");
        };

        let overworld = game.level(Dim::Overworld.id()).unwrap();
        let end = LevelRef::new(overworld.epoch(), Dim::End.key());
        let player = insert(game, overworld, [0, 0]);
        let player_view = insert(game, overworld, [2, 0]);
        let player_ring = insert(game, overworld, [3, 0]);
        let forced = insert(game, overworld, [20, 0]);
        let forced_ring = insert(game, overworld, [21, 1]);
        let full_ring = insert(game, overworld, [22, 2]);
        let idle = insert(game, overworld, [23, 3]);
        let portal = insert(game, overworld, [40, 0]);
        let portal_neighbor = insert(game, overworld, [41, 1]);
        let mod_only = insert(game, overworld, [60, 0]);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.settings.render_distance = 2;
        game.settings.simulation_distance = 6;
        assert!(forced.set_forced(game, true));
        {
            let _guard = in_mod("machines");
            assert!(forced.set_mod_forced(
                game,
                quarry(),
                TicketOwner::Block([320, 64, 0]),
                true,
                false
            ));
            assert!(forced.set_transient_forced(game, quarry(), 1, true, false));
            assert!(mod_only.set_transient_forced(game, quarry(), 2, true, false));
        }
        game.tickets.add_portal((40, 0));
        game.update_chunk_tickets();
        let count = game.world.chunks.len();

        reads(
            game,
            player,
            EntityTicking,
            &[("player_loading", 31), ("player_simulation", 25)],
        );
        reads(game, player_view, EntityTicking, &[("player_loading", 31)]);
        // Simulation permits entities here, but the loading track is only block ticking.
        assert!(game.tickets.levels().in_entity_ticking_range(3, 0));
        reads(game, player_ring, BlockTicking, &[]);
        let forced_sources = [
            ("forced", 31),
            ("machines:quarry", 31),
            ("machines:quarry", 31),
        ];
        reads(game, forced, EntityTicking, &forced_sources);
        reads(game, forced_ring, BlockTicking, &[]);
        reads(game, full_ring, Full, &[]);
        reads(game, idle, Inaccessible, &[]);
        reads(game, portal, EntityTicking, &[("portal", 30)]);
        reads(game, portal_neighbor, EntityTicking, &[]);
        reads(game, mod_only, EntityTicking, &[("machines:quarry", 31)]);
        assert_eq!(idle.status(game), Some(mod_api::ChunkStatus::Full));

        game.world.chunks.remove(&(21, 1)).unwrap();
        game.world.chunks.remove(&(60, 0)).unwrap();
        unavailable(game, forced_ring);
        unavailable(game, mod_only);
        unavailable(game, ChunkRef::new(end, forced.pos()));
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        unavailable(game, ChunkRef::new(stale, forced.pos()));
        assert_eq!(game.world.chunks.len(), count - 2, "reads must not load");
        assert_eq!(
            game.tickets.portal_tickets()[0].ticks_left,
            300,
            "reads must not age tickets"
        );

        game.player = None;
        game.world_root = game.save.root.clone();
        game.enter_level(Dim::End).unwrap();
        let viewed = insert(game, end, forced.pos());
        let arena = insert(game, end, [0, 0]);
        let arena_ring = insert(game, end, [9, 9]);
        let ticking_view = insert(game, end, [2000, 2000]);
        // Supply these inputs to the real scheduler without joining a remote viewer.
        game.tickets.update(Some(Sources {
            dragon: Some((0, 0)),
            viewed: vec![
                ViewedTicket {
                    center: (19, 0),
                    radius: 1,
                    ticking: false,
                },
                ViewedTicket {
                    center: (2000, 2000),
                    radius: 0,
                    ticking: true,
                },
            ],
            ..Sources::default()
        }));
        reads(game, viewed, Full, &[("viewed", 33)]);
        reads(game, ticking_view, EntityTicking, &[("viewed", 31)]);
        reads(game, arena, EntityTicking, &[("dragon", 24)]);
        reads(game, arena_ring, Full, &[]);
        reads(game, forced, EntityTicking, &forced_sources);
        assert_eq!(game.dim, Dim::End, "parked reads must not switch levels");

        game.options.execution_role = ExecutionRole::Client;
        unavailable(game, arena);
        game.options.execution_role = ExecutionRole::IntegratedServer;
        game.native_lifecycle.begin_close();
        game.native_lifecycle_world_closed();
        unavailable(game, arena);
    });
}

#[test]
#[ignore = "daily"]
fn water_tickets_hydrate_real_farmland_and_preserve_vanilla_water_and_rain() {
    with_machines(|game| {
        game.install_live_features();
        let level = game.level(game.dim.id()).unwrap();
        let registry = &game.pack.assets.registry;
        let dry = registry.default_state("minecraft:farmland").unwrap();
        let wheat = registry.default_state("minecraft:wheat").unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let plains = game.res.biomes().id("minecraft:plains");
        let mut chunk = Chunk::empty(0, 0);
        for qy in 0..game.world.shape.height / 4 {
            for qx in 0..4 {
                for qz in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, plains);
                }
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        assert!(level.set_weather_levels(game, 0.0, 0.0));
        let moisture = |game: &super::super::Game<'_>, pos| {
            level
                .block_property(game, pos, "moisture")
                .unwrap()
                .parse::<i32>()
                .unwrap()
        };
        for x in 4..9 {
            for z in 4..9 {
                game.world.set(x, 64, z, dry).unwrap();
                game.world.set(x, 65, z, wheat).unwrap();
            }
        }
        game.world.set(9, 64, 4, dry).unwrap();
        game.world.set(9, 65, 4, wheat).unwrap();
        let guard = in_mod("machines");
        let ticket = level
            .add_water_ticket(game, [4, 64, 4], [9, 65, 9])
            .unwrap();
        for x in 4..9 {
            for z in 4..9 {
                assert!(level.has_water_ticket(game, [x, 64, z]));
                assert!(level.block_random_tick(game, [x, 64, z]));
                assert_eq!(moisture(game, [x, 64, z]), 7);
            }
        }
        assert!(!level.has_water_ticket(game, [9, 64, 4]));
        assert!(level.block_random_tick(game, [9, 64, 4]));
        assert_eq!(moisture(game, [9, 64, 4]), 0);
        assert!(ticket.remove(game));
        assert!(!ticket.remove(game));
        for expected in (0..7).rev() {
            for x in 4..9 {
                for z in 4..9 {
                    assert!(level.block_random_tick(game, [x, 64, z]));
                    assert_eq!(moisture(game, [x, 64, z]), expected);
                }
            }
        }
        // A real water block at vanilla's four-block edge still hydrates without a ticket.
        game.world.set(0, 64, 4, water).unwrap();
        assert!(level.block_random_tick(game, [4, 64, 4]));
        assert_eq!(moisture(game, [4, 64, 4]), 7);
        game.world.set(0, 64, 4, air).unwrap();
        game.world.set(4, 64, 4, dry).unwrap();
        game.world.set(4, 65, 4, air).unwrap();
        assert!(level.set_weather_levels(game, 1.0, 0.0));
        assert_eq!(level.is_raining_at(game, [4, 65, 4]), Some(true));
        assert!(level.block_random_tick(game, [4, 64, 4]));
        assert_eq!(moisture(game, [4, 64, 4]), 7);
        // A roof still excludes rain: tickets have not replaced the rain predicate.
        game.world.set(4, 66, 4, stone).unwrap();
        assert_eq!(level.is_raining_at(game, [4, 65, 4]), Some(false));
        assert!(level.block_random_tick(game, [4, 64, 4]));
        assert_eq!(moisture(game, [4, 64, 4]), 6);
        drop(guard);
    });
}

#[test]
#[ignore = "daily"]
fn water_ticket_handles_isolate_dimensions_owners_and_unload_lifetimes() {
    with_machines(|game| {
        let overworld = game.level(game.dim.id()).unwrap();
        assert!(
            overworld
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .is_none()
        );
        let guard = in_mod("machines");
        let a = overworld
            .add_water_ticket(game, [-17, 64, -1], [18, 65, 2])
            .unwrap();
        let stale = LevelRef::new(
            WorldEpoch::new(overworld.epoch().get() + 1),
            overworld.dimension(),
        );
        assert!(!stale.has_water_ticket(game, [0, 64, 0]));
        assert!(
            stale
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .is_none()
        );
        for pos in [[-17, 64, -1], [17, 64, 1]] {
            assert!(overworld.has_water_ticket(game, pos));
        }
        for pos in [
            [-18, 64, 0],
            [18, 64, 0],
            [0, 63, 0],
            [0, 65, 0],
            [0, 64, -2],
            [0, 64, 2],
        ] {
            assert!(!overworld.has_water_ticket(game, pos), "{pos:?}");
        }
        game.enter_level(Dim::Nether).unwrap();
        let nether = game.level(game.dim.id()).unwrap();
        assert!(!nether.has_water_ticket(game, [0, 64, 0]));
        assert!(overworld.has_water_ticket(game, [0, 64, 0]));
        let b = nether
            .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
            .unwrap();
        assert!(
            overworld
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .is_some()
        );
        drop(guard);
        let guard = in_mod("other");
        assert!(!a.remove(game), "only its owner removes a ticket");
        let overlap = nether
            .add_water_ticket(game, [3, 64, 3], [4, 65, 4])
            .unwrap();
        drop(guard);
        assert!(mod_api::__private::set_mod_enabled("machines", false));
        assert!(!overworld.has_water_ticket(game, [0, 64, 0]));
        assert!(!nether.has_water_ticket(game, [0, 64, 0]));
        assert!(nether.has_water_ticket(game, [3, 64, 3]));
        assert!(mod_api::__private::set_mod_enabled("machines", true));
        assert!(
            !overworld.has_water_ticket(game, [0, 64, 0]),
            "re-enable never restores old tickets"
        );
        let guard = in_mod("machines");
        assert!(!b.remove(game));
        let fresh = overworld
            .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
            .unwrap();
        game.native_levels_closing();
        assert!(!overworld.has_water_ticket(game, [0, 64, 0]));
        assert!(!nether.has_water_ticket(game, [3, 64, 3]));
        assert!(!fresh.remove(game));
        drop(guard);
        let guard = in_mod("other");
        assert!(!overlap.remove(game));
        drop(guard);
        // The client cannot query or mutate the server's in-memory marks.
        game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
        let guard = in_mod("machines");
        assert!(!nether.has_water_ticket(game, [0, 64, 0]));
        assert!(
            nether
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .is_none()
        );
        assert!(!b.remove(game));
        drop(guard);
    });
}

#[test]
#[ignore = "daily"]
fn water_tickets_are_not_restored_with_saved_farmland() {
    use horizon_client::{save::SaveDir, world::World};

    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let registry = &game.pack.assets.registry.clone();
        let dry = registry.default_state("minecraft:farmland").unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        game.world.set(4, 64, 4, dry).unwrap();
        let guard = in_mod("machines");
        let old = level
            .add_water_ticket(game, [4, 64, 4], [9, 65, 9])
            .unwrap();
        assert!(level.block_random_tick(game, [4, 64, 4]));
        assert_eq!(
            level
                .block_property(game, [4, 64, 4], "moisture")
                .as_deref(),
            Some("7")
        );
        game.save
            .save(
                &[game.world.chunks.get(&(0, 0)).unwrap().clone()],
                registry,
                game.res.biomes(),
            )
            .unwrap();
        let root = game.save.root.clone();
        let shape = game.world.shape;
        game.native_levels_closing();
        let save = SaveDir::new(root, shape);
        let chunk = save.load(0, 0, registry, game.res.biomes()).unwrap();
        game.world = World::new(registry.default_state("minecraft:air").unwrap(), 0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.save = Arc::new(save);
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        let reopened = game.level(game.dim.id()).unwrap();
        assert_ne!(level.epoch(), reopened.epoch());
        assert!(!reopened.has_water_ticket(game, [4, 64, 4]));
        assert!(!old.remove(game));
        assert_eq!(
            reopened
                .block_property(game, [4, 64, 4], "moisture")
                .as_deref(),
            Some("7")
        );
        assert!(reopened.block_random_tick(game, [4, 64, 4]));
        assert_eq!(
            reopened
                .block_property(game, [4, 64, 4], "moisture")
                .as_deref(),
            Some("6")
        );
        drop(guard);
    });
}

#[test]
#[ignore = "daily"]
fn mod_tickets_are_scoped_by_owner_and_share_the_forceload_store() {
    use mod_api::TicketOwner::{Block, Entity};
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let chunk = game.level_chunk_ref(level, [5, 6]).unwrap();
        let (a, b) = (Block([80, 64, 96]), Entity(7));
        // Outside a mod's hook there is no caller to own a ticket.
        assert!(!game.chunk_set_mod_forced(chunk, quarry(), a, true, false));
        let guard = in_mod("machines");
        assert!(game.chunk_set_mod_forced(chunk, quarry(), a, true, false));
        assert!(
            !game.chunk_set_mod_forced(chunk, quarry(), a, true, false),
            "held"
        );
        assert!(game.chunk_set_mod_forced(chunk, quarry(), b, true, false));
        assert!(game.streaming.forced.contains(&(5, 6)));
        assert_eq!(game.chunk_forced(chunk), Some(false), "not /forceload's");
        assert_eq!(game.level_forced_chunks(level), Some(vec![]));
        // Two owners in one chunk release separately.
        assert!(game.chunk_set_mod_forced(chunk, quarry(), a, false, false));
        assert!(game.streaming.forced.contains(&(5, 6)));
        assert_eq!(
            game.level_mod_forced_chunks(level, quarry()),
            Some(vec![(b, [5, 6], false)])
        );
        // Another mod cannot use our controller, however it asks; its own is empty.
        drop(guard);
        let guard = in_mod("other");
        assert_eq!(game.level_mod_forced_chunks(level, quarry()), None);
        assert!(!game.chunk_set_mod_forced(chunk, quarry(), b, false, false));
        assert!(!game.chunk_set_mod_forced(chunk, quarry(), b, true, false));
        let vault = controller("other:vault");
        assert_eq!(game.level_mod_forced_chunks(level, vault), Some(vec![]));
        assert!(game.chunk_set_mod_forced(chunk, vault, b, true, false));
        assert!(game.chunk_set_mod_forced(chunk, vault, b, false, false));
        drop(guard);
        // Our other controller is apart from the first: it neither lists nor releases its tickets.
        let guard = in_mod("machines");
        let drill = controller("machines:drill");
        assert_eq!(game.level_mod_forced_chunks(level, drill), Some(vec![]));
        assert!(!game.chunk_set_mod_forced(chunk, drill, b, false, false));
        assert!(game.chunk_set_mod_forced(chunk, drill, b, true, false));
        assert!(game.chunk_set_mod_forced(chunk, drill, b, false, false));
        assert_eq!(
            game.level_mod_forced_chunks(level, quarry()),
            Some(vec![(b, [5, 6], false)])
        );
        drop(guard);
        // /forceload and a ticket on one chunk: the chunk stays until both go.
        assert!(game.chunk_set_forced(chunk, true));
        assert!(game.chunk_set_forced(chunk, false));
        assert!(
            game.streaming.forced.contains(&(5, 6)),
            "the ticket holds it"
        );
        assert!(game.chunk_set_forced(chunk, true));
        let _guard = in_mod("machines");
        assert!(game.chunk_set_mod_forced(chunk, quarry(), b, false, false));
        assert!(
            game.streaming.forced.contains(&(5, 6)),
            "/forceload holds it"
        );
        game.streaming.clear_forced();
        assert!(game.streaming.forced.is_empty());
        // The world's bounds, as /forceload checks them.
        let outside = mod_api::ChunkRef::new(level, [1_875_000, 0]);
        assert!(!game.chunk_set_mod_forced(outside, quarry(), a, true, false));
    });
}

#[test]
#[ignore = "daily"]
fn mod_tickets_save_apart_from_vanillas_tickets_and_release_with_the_world() {
    use mod_api::TicketOwner::{Block, Entity};
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let chunk = game.level_chunk_ref(level, [-9, 4]).unwrap();
        let _guard = in_mod("machines");
        let drill = controller("machines:drill");
        let (block, entity) = (Block([-140, 70, 70]), Entity(u128::MAX - 3));
        assert!(game.chunk_set_mod_forced(chunk, quarry(), block, true, false));
        assert!(game.chunk_set_mod_forced(chunk, quarry(), entity, true, false));
        assert!(game.chunk_set_mod_forced(chunk, drill, block, true, false));
        game.save_chunk_tickets().unwrap();
        let vanilla = game.save.load_forced_chunks();
        assert!(vanilla.is_empty(), "vanilla's file has no mod ticket");
        // The world closes: its streaming goes, the next opening reads the file.
        let reopen = |game: &mut super::super::Game<'_>, slot_of: fn(&str) -> Option<u32>| {
            game.streaming.load_forced(
                game.save.load_forced_chunks(),
                game.save.load_mod_tickets(slot_of),
            );
            game.validate_mod_chunk_tickets(game.dim);
        };
        reopen(game, known_slot);
        // Each ticket comes back under the controller that held it.
        let listed =
            |game: &super::super::Game<'_>, c| game.level_mod_forced_chunks(level, c).unwrap();
        assert_eq!(listed(game, quarry()).len(), 2);
        assert_eq!(listed(game, drill), vec![(block, [-9, 4], false)]);
        assert!(game.streaming.forced.contains(&(-9, 4)));
        // No loaded mod registers the controller: its tickets are discarded, nothing
        // is forced, and the next save drops them from the file.
        reopen(game, |_| None);
        assert!(game.streaming.forced.is_empty());
        game.save_chunk_tickets().unwrap();
        reopen(game, known_slot);
        assert!(game.streaming.forced.is_empty());
        assert!(game.save.load_mod_tickets(known_slot).is_empty());
        // Released tickets leave the file.
        assert!(game.chunk_set_mod_forced(chunk, quarry(), Block([-140, 70, 70]), true, false));
        assert!(game.chunk_set_mod_forced(chunk, quarry(), Block([-140, 70, 70]), false, false));
        game.save_chunk_tickets().unwrap();
        assert!(game.save.load_mod_tickets(known_slot).is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_ticket_keeps_a_parked_level_active() {
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let other = if game.dim == Dim::Nether {
            Dim::End
        } else {
            Dim::Nether
        };
        let back = game.dim;
        game.enter_level(other).unwrap();
        game.enter_level(back).unwrap();
        let parked = LevelRef::new(level.epoch(), other.key());
        let chunk = ChunkRef::new(parked, [2, 2]);
        let _guard = in_mod("machines");
        let owner = mod_api::TicketOwner::Block([32, 64, 32]);
        assert!(!game.levels_to_tick().contains(&other));
        assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, true, false));
        assert!(game.levels_to_tick().contains(&other));
        assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, false, false));
        assert!(!game.levels_to_tick().contains(&other));
    });
}

/// The result `/forceload query` gives: the chunks listed, or 0 when it reports none.
fn query_result(game: &mut super::super::Game<'_>, command: &str) -> Option<i32> {
    let d = game.ui.dispatcher.0.clone();
    let parse = d.parse(command, &game.ui.registries);
    let (ctx, _) = parse.executable().ok()?;
    let (ctx, root) = (ctx.clone(), parse.context.clone());
    game.run_chain(&root, &ctx).ok()
}

#[test]
#[ignore = "daily"]
fn forceload_add_returns_with_each_new_column_loaded() {
    with_chunk_streaming(|game| {
        game.ui.registries.permission = 4;
        assert!(!game.world.chunks.contains_key(&(8, -4)));
        assert!(!game.world.chunks.contains_key(&(9, -4)));
        assert_eq!(query_result(game, "forceload add 128 -64 144 -64"), Some(2));
        for key in [(8, -4), (9, -4)] {
            assert!(
                game.world.chunks.contains_key(&key),
                "loaded {key:?} before command return"
            );
            assert!(game.streaming.commanded().contains(&key));
        }
        assert_eq!(query_result(game, "forceload add 128 -64 144 -64"), None);
        assert_eq!(
            query_result(game, "forceload remove 128 -64 144 -64"),
            Some(2)
        );
    });
}

#[test]
#[ignore = "daily"]
fn forceload_query_lists_only_command_tickets() {
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let chunk = game.level_chunk_ref(level, [3, 3]).unwrap();
        game.ui.registries.permission = 4;
        let _guard = in_mod("machines");
        let owner = mod_api::TicketOwner::Block([48, 64, 48]);
        assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, true, false));
        assert!(game.streaming.forced.contains(&(3, 3)));
        assert_eq!(query_result(game, "forceload query"), Some(0), "list form");
        assert_eq!(
            query_result(game, "forceload query 48 48"),
            None,
            "position form"
        );
        assert!(game.chunk_set_forced(chunk, true));
        assert_eq!(query_result(game, "forceload query"), Some(1));
        assert_eq!(query_result(game, "forceload query 48 48"), Some(1));
    });
}

#[test]
#[ignore = "daily"]
fn natural_spawning_tickets_and_plain_ones_save_and_load_apart() {
    use mod_api::TicketOwner::Block;
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let plain = game.level_chunk_ref(level, [11, 12]).unwrap();
        let spawning = game.level_chunk_ref(level, [13, 12]).unwrap();
        let _guard = in_mod("machines");
        let owner = Block([176, 64, 192]);
        assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, false));
        assert!(game.chunk_set_mod_forced(spawning, quarry(), owner, true, true));
        let tickets = game.streaming.mod_tickets();
        assert!(!tickets.forces_natural_spawning((11, 12)));
        assert!(tickets.forces_natural_spawning((13, 12)));
        // Both kinds load and tick: they are forced chunks.
        assert!(game.streaming.forced.contains(&(11, 12)));
        assert!(game.streaming.forced.contains(&(13, 12)));
        assert!(game.levels_to_tick().contains(&game.dim));
        assert_eq!(
            game.level_mod_forced_chunks(level, quarry()),
            Some(vec![(owner, [11, 12], false), (owner, [13, 12], true)])
        );
        // One owner holds both kinds on one chunk apart.
        assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, true));
        assert!(game.chunk_set_mod_forced(plain, quarry(), owner, false, true));
        assert!(game.streaming.forced.contains(&(11, 12)));
        assert!(
            !game
                .streaming
                .mod_tickets()
                .forces_natural_spawning((11, 12))
        );
        game.save_chunk_tickets().unwrap();
        let saved = game.save.load_mod_tickets(known_slot);
        game.streaming.load_forced(Default::default(), saved);
        game.validate_mod_chunk_tickets(game.dim);
        let tickets = game.streaming.mod_tickets();
        assert!(!tickets.forces_natural_spawning((11, 12)));
        assert!(tickets.forces_natural_spawning((13, 12)));
        assert!(tickets.holds((11, 12)));
    });
}

/// The flag adds a chunk to the spawning chunks (inhabited time, a spawn
/// attempt); the local mob cap still wants a non-spectator within 128
/// blocks of its centre.
#[test]
#[ignore = "daily"]
fn a_natural_spawning_ticket_far_from_every_player_runs_the_attempt_but_the_local_cap_refuses() {
    use horizon_client::mobs::spawn_selection::{Category, SpawnPlayer, SpawnState};
    use horizon_client::motion::PlayerMotion;
    use horizon_core::geometry::Vec3;
    use mod_api::TicketOwner::Block;
    with_machines(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        for cx in 6..=10 {
            for cz in 6..=10 {
                let mut chunk = Chunk::empty(cx, cz);
                chunk.lit = true;
                game.world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        let level = game.level(game.dim.id()).unwrap();
        // Both chunks lie in the player's 8-chunk area and past 128 blocks of it.
        let flagged = game.level_chunk_ref(level, [8, 8]).unwrap();
        let plain = game.level_chunk_ref(level, [8, 7]).unwrap();
        {
            let _guard = in_mod("machines");
            let owner = Block([128, 64, 128]);
            assert!(game.chunk_set_mod_forced(flagged, quarry(), owner, true, true));
            assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, false));
        }
        game.spawn_natural();
        assert_eq!(game.world.inhabited.get(&(8, 8)), Some(&1));
        assert!(
            !game.world.inhabited.contains_key(&(8, 7)),
            "without the flag it is no spawning chunk"
        );
        assert!(game.mobs.is_empty(), "the local cap refuses");
        // The cap itself: no player within 128 blocks of the chunk.
        let players: Vec<SpawnPlayer> = game
            .level_players()
            .iter()
            .map(|p| SpawnPlayer {
                position: [p.position.x, p.position.y, p.position.z],
                spectator: p.spectator,
            })
            .collect();
        let natural = game.natural_level();
        let mut state = SpawnState::new(&natural, 1, players, &[], |_, _| true);
        assert!(!state.can_spawn_local(Category::Monster, 8, 8));
        assert!(state.can_spawn_local(Category::Monster, 0, 0));
    });
}

fn saved(controller: &str, pos: [i32; 3], chunk: (i32, i32)) -> ModTicket {
    ModTicket {
        controller: controller_slot(controller),
        owner: TicketOwner::Block(pos),
        chunk,
        natural_spawning: false,
    }
}
fn controller_slot(id: &str) -> u32 {
    controller(id).slot()
}

#[test]
#[ignore = "daily"]
fn validation_drops_a_removed_ticket_and_leaves_the_rest() {
    with_machines(|game| {
        // `quarry` and `vault` validate; `plain` doesn't. All of them hold the pruned block.
        let tickets = vec![
            saved("machines:quarry", [1, 64, 1], (7, 7)),
            saved("machines:quarry", [9, 64, 9], (8, 8)),
            saved("machines:drill", [1, 64, 1], (9, 9)),
            saved("machines:plain", [1, 64, 1], (10, 10)),
            saved("other:vault", [1, 64, 1], (11, 11)),
        ];
        game.streaming.load_forced(Default::default(), tickets);
        assert!(
            game.streaming.forced.is_empty(),
            "loaded, not yet validated"
        );
        game.validate_mod_chunk_tickets(game.dim);
        let forced = &game.streaming.forced;
        assert!(!forced.contains(&(7, 7)), "quarry's prune");
        assert!(forced.contains(&(8, 8)));
        assert!(
            forced.contains(&(9, 9)),
            "drill's validation prunes nothing"
        );
        assert!(forced.contains(&(10, 10)), "no validator, no validation");
        assert!(!forced.contains(&(11, 11)), "other's own controller");
        // A validation is shown one controller's tickets, whichever mod hears it.
        let seen = SEEN.take();
        let quarry_seen = vec![[1, 64, 1], [9, 64, 9]];
        assert!(seen.contains(&("machines:quarry", quarry_seen.clone())));
        assert!(seen.contains(&("machines:drill", vec![[1, 64, 1]])));
        assert!(seen.contains(&("other:vault", vec![[1, 64, 1]])));
        assert!(
            seen.iter().all(|(id, _)| *id != "machines:plain"),
            "never asked"
        );
        // The mod that doesn't own the controller saw an empty view.
        assert!(
            seen.iter()
                .any(|(id, tickets)| *id == "machines:quarry" && tickets.is_empty())
        );
        game.save_chunk_tickets().unwrap();
        let file = game.save.load_mod_tickets(known_slot);
        assert_eq!(file.len(), 3);
        assert!(
            !file
                .iter()
                .any(|t| t.chunk == (7, 7) || t.chunk == (11, 11))
        );
    });
}

#[test]
#[ignore = "daily"]
fn validation_runs_when_a_parked_level_opens_and_not_without_a_listener() {
    mod_platform::testing::with_mods(mods(), || {
        with_game(|game| {
            let other = if game.dim == Dim::Nether {
                Dim::End
            } else {
                Dim::Nether
            };
            let world =
                std::env::temp_dir().join(format!("horizon-validate-{}", std::process::id()));
            game.world_root = world.clone();
            let root = horizon_client::save::dimension_dir(&world, other.id());
            let save = horizon_client::save::SaveDir::new(root, other.shape());
            let mut tickets = horizon_client::mod_chunk_tickets::ModTickets::default();
            tickets.insert(saved("machines:quarry", [1, 64, 1], (7, 7)));
            tickets.insert(saved("machines:quarry", [9, 64, 9], (8, 8)));
            save.save_mod_tickets(&tickets, |slot| {
                TicketController::from_slot(slot).map(TicketController::id)
            })
            .unwrap();
            let back = game.dim;
            game.enter_level(other).unwrap();
            game.enter_level(back).unwrap();
            let parked = game.levels.parked_streaming_of(other.id()).unwrap();
            assert!(!parked.forced.contains(&(7, 7)));
            assert!(parked.forced.contains(&(8, 8)));
            assert!(game.levels_to_tick().contains(&other));
            let _ = std::fs::remove_dir_all(&world);
        });
    });
    // No mod listens: the tickets stay as loaded.
    struct Idle;
    #[mod_api::__subscriptions]
    impl Hooks for Idle {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.register_ticket_controller("quarry", true);
        }
    }
    let mods: mod_api::Mods = vec![ModEntry::new("idle", Box::new(Idle))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let tickets = vec![saved("idle:quarry", [1, 64, 1], (7, 7))];
            game.streaming.load_forced(Default::default(), tickets);
            game.validate_mod_chunk_tickets(game.dim);
            assert!(game.streaming.forced.contains(&(7, 7)));
        });
    });
}

#[test]
#[ignore = "daily"]
fn saved_tickets_open_unopened_dimensions_on_startup() {
    mod_platform::testing::with_mods(mods(), || {
        with_game(|game| {
            let (mod_dim, forced_dim) = match game.dim {
                Dim::Overworld => (Dim::Nether, Dim::End),
                Dim::Nether => (Dim::End, Dim::Overworld),
                _ => (Dim::Nether, Dim::Overworld),
            };
            let back = game.dim;
            let world_dir = tempfile::tempdir().unwrap();
            let world = world_dir.path().to_path_buf();
            game.world_root = world.clone();
            // An unregistered controller alone must not open its dimension.
            let mod_save = horizon_client::save::SaveDir::new(
                horizon_client::save::dimension_dir(&world, mod_dim.id()),
                mod_dim.shape(),
            );
            let mut dead = horizon_client::mod_chunk_tickets::ModTickets::default();
            dead.insert(ModTicket {
                controller: 0,
                owner: TicketOwner::Block([1, 64, 1]),
                chunk: (5, 5),
                natural_spawning: false,
            });
            mod_save
                .save_mod_tickets(&dead, |_| Some("missing:controller"))
                .unwrap();
            game.open_saved_portal_levels().unwrap();
            assert!(!game.levels.parked.contains_key(&mod_dim));
            assert!(!game.levels.parked.contains_key(&forced_dim));
            // Saved registered mod tickets and /forceload chunks both open
            // their dimensions, validate mod tickets, and schedule ticks.
            let mut tickets = horizon_client::mod_chunk_tickets::ModTickets::default();
            tickets.insert(saved("machines:quarry", [1, 64, 1], (7, 7)));
            tickets.insert(saved("machines:quarry", [9, 64, 9], (8, 8)));
            let absent = ModTicket {
                controller: u32::MAX,
                owner: TicketOwner::Entity(42),
                chunk: (5, 5),
                natural_spawning: true,
            };
            tickets.insert(absent.clone());
            mod_save
                .save_mod_tickets(&tickets, |slot| {
                    if slot == u32::MAX {
                        Some("missing:controller")
                    } else {
                        TicketController::from_slot(slot).map(TicketController::id)
                    }
                })
                .unwrap();
            let forced_save = horizon_client::save::SaveDir::new(
                horizon_client::save::dimension_dir(&world, forced_dim.id()),
                forced_dim.shape(),
            );
            forced_save
                .save_chunk_tickets(&std::collections::HashSet::from([(3, 4)]), &[])
                .unwrap();
            SEEN.take();
            game.open_saved_portal_levels().unwrap();
            assert_eq!(game.dim, back);
            let mod_parked = game.levels.parked_streaming_of(mod_dim.id()).unwrap();
            assert!(!mod_parked.forced.contains(&(5, 5)));
            assert!(!mod_parked.forced.contains(&(7, 7)));
            assert!(mod_parked.forced.contains(&(8, 8)));
            let forced_parked = game.levels.parked_streaming_of(forced_dim.id()).unwrap();
            assert!(forced_parked.commanded().contains(&(3, 4)));
            assert!(forced_parked.forced.contains(&(3, 4)));
            let seen = SEEN.take();
            assert!(seen.contains(&("machines:quarry", vec![[1, 64, 1], [9, 64, 9]])));
            let ticking = game.levels_to_tick();
            assert!(ticking.contains(&mod_dim));
            assert!(ticking.contains(&forced_dim));
            // Saving the automatically opened level keeps an absent mod's
            // tickets exactly once, but doesn't revive a rejected ticket.
            game.enter_level(mod_dim).unwrap();
            game.save_chunk_tickets().unwrap();
            game.save_chunk_tickets().unwrap();
            assert_eq!(
                mod_save.load_mod_tickets(known_slot),
                [saved("machines:quarry", [9, 64, 9], (8, 8))]
            );
            assert_eq!(
                mod_save.load_mod_tickets(|id| (id == "missing:controller").then_some(u32::MAX)),
                [absent]
            );
            game.enter_level(back).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_failed_ticketed_level_does_not_block_the_next_one() {
    with_game(|game| {
        let world = tempfile::tempdir().unwrap();
        game.world_root = world.path().to_path_buf();
        let back = game.dim;
        assert_eq!(back, Dim::Overworld);
        for dim in [Dim::Nether, Dim::End] {
            let save = horizon_client::save::SaveDir::new(
                horizon_client::save::dimension_dir(world.path(), dim.id()),
                dim.shape(),
            );
            save.save_chunk_tickets(&std::collections::HashSet::from([(1, 2)]), &[])
                .unwrap();
            if dim == Dim::Nether {
                let journal = horizon_world::world_storage::DIMENSION_CONVERT_JOURNALS[0];
                std::fs::write(save.root.join(journal), []).unwrap();
                assert!(game.open_level(dim).is_err());
            }
        }
        game.open_saved_portal_levels().unwrap();
        assert_eq!(game.dim, back);
        assert!(!game.levels.parked.contains_key(&Dim::Nether));
        assert!(game.levels_to_tick().contains(&Dim::End));

        // A built-in level with portal tickets has to open.
        let nether = horizon_client::save::SaveDir::new(
            horizon_client::save::dimension_dir(world.path(), Dim::Nether.id()),
            Dim::Nether.shape(),
        );
        let portal = horizon_client::ticket_levels::PortalTicket {
            chunk: (1, 2),
            level: 30,
            ticks_left: 300,
        };
        nether
            .save_chunk_tickets(&Default::default(), &[portal])
            .unwrap();
        assert!(game.open_saved_portal_levels().is_err());
        assert_eq!(game.dim, back);
    });
}

#[test]
#[ignore = "daily"]
fn validation_sees_the_saved_tickets_not_ones_added_after_the_load() {
    with_machines(|game| {
        let level = game.level(game.dim.id()).unwrap();
        let tickets = vec![saved("machines:quarry", [1, 64, 1], (7, 7))];
        game.streaming.load_forced(Default::default(), tickets);
        // `level_load` runs after the load: its hold is the same owner's.
        let fresh = game.level_chunk_ref(level, [6, 6]).unwrap();
        {
            let _guard = in_mod("machines");
            let owner = mod_api::TicketOwner::Block([1, 64, 1]);
            assert!(game.chunk_set_mod_forced(fresh, quarry(), owner, true, false));
        }
        game.validate_mod_chunk_tickets(game.dim);
        assert!(!game.streaming.forced.contains(&(7, 7)), "saved one pruned");
        assert!(game.streaming.forced.contains(&(6, 6)), "fresh one kept");
    });
}

#[test]
#[ignore = "daily"]
fn compact_ticket_footprints_control_exact_ticking_area() {
    struct Loaders;
    #[mod_api::__subscriptions]
    impl Hooks for Loaders {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.register_ticket_controller_with_footprint(
                "single",
                false,
                mod_api::TicketFootprint::Compact1x1,
            );
            r.register_ticket_controller_with_footprint(
                "grid3",
                false,
                mod_api::TicketFootprint::Compact3x3,
            );
        }
    }
    let mods: mod_api::Mods = vec![ModEntry::new("loaders", Box::new(Loaders))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let single = controller("loaders:single");
            let grid3 = controller("loaders:grid3");
            let level = game.level(game.dim.id()).unwrap();
            let c1 = game.level_chunk_ref(level, [50, 0]).unwrap();
            let c3 = game.level_chunk_ref(level, [80, 0]).unwrap();

            {
                let _guard = in_mod("loaders");
                assert!(c1.set_transient_forced(game, single, 1, true, false));
                assert!(c3.set_mod_forced(
                    game,
                    grid3,
                    TicketOwner::Block([1280, 64, 0]),
                    true,
                    false
                ));
            }
            game.update_chunk_tickets();

            // Compact1x1 at (50, 0): center entity-ticks, ±1 is FULL (not block-ticking), ±2 is unloaded.
            let levels = game.tickets.levels();
            assert!(levels.entity_ticking(50, 0));
            assert!(!levels.block_ticking(51, 0) && !levels.entity_ticking(51, 0));
            assert_eq!(
                game.tickets.loading_level(51, 0),
                horizon_client::ticket_levels::FULL
            );
            assert_eq!(
                game.tickets.loading_level(52, 0),
                horizon_client::ticket_levels::UNLOADED
            );

            // Compact3x3 at (80, 0): ±1 entity-ticks, ±2 is FULL (not block-ticking), ±3 is unloaded.
            assert!(levels.entity_ticking(80, 0));
            assert!(levels.entity_ticking(81, -1));
            assert!(!levels.block_ticking(82, 0) && !levels.entity_ticking(82, 0));
            assert_eq!(
                game.tickets.loading_level(82, 0),
                horizon_client::ticket_levels::FULL
            );
            assert_eq!(
                game.tickets.loading_level(83, 0),
                horizon_client::ticket_levels::UNLOADED
            );

            // Overlapping /forceload on (50, 0) adds vanilla BLOCK_TICKING at ±1 without losing compact state.
            game.streaming.set_forced(50, 0, true);
            game.update_chunk_tickets();
            assert!(game.tickets.levels().block_ticking(51, 0));
            game.streaming.set_forced(50, 0, false);
            game.update_chunk_tickets();
            assert!(game.tickets.levels().entity_ticking(50, 0));
            assert!(!game.tickets.levels().block_ticking(51, 0));

            // Reloading a saved compact ticket restores its compact footprint.
            let saved_c3 = vec![saved("loaders:grid3", [1280, 64, 0], (100, 0))];
            game.streaming.load_forced(Default::default(), saved_c3);
            game.validate_mod_chunk_tickets(game.dim);
            game.update_chunk_tickets();
            let reloaded = game.tickets.levels();
            assert!(reloaded.entity_ticking(101, 1));
            assert!(!reloaded.block_ticking(102, 0));
            assert_eq!(
                game.tickets.loading_level(102, 0),
                horizon_client::ticket_levels::FULL
            );
        });
    });
}
