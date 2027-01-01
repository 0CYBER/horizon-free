//! A world's spawn search follows its level seed: two searches on one seed
//! walk the same candidates, the ones the level random's first draw names.
use super::*;
use horizon_client::world_spawn::{PlayerSpawnFinder, SpawnCandidate};
use horizon_core::random::{LegacyRandom, RandomSource};

/// The first eight column candidates of a spawn search on `seed`, in order.
fn candidates(game: &mut Game<'_>, seed: i64, suggestion: [i32; 3]) -> Vec<(i32, i32)> {
    game.world.random.set_seed(seed);
    let mut state = None;
    // The suggestion's chunk is not loaded, so the search keeps the finder it
    // built and asks for that candidate's chunk.
    assert!(game.search_spawn(suggestion, &mut state).is_err());
    let mut finder = state.expect("the search keeps its finder");
    let mut columns = Vec::new();
    while columns.len() < 8 {
        match finder.next_candidate() {
            Some(SpawnCandidate::Column(x, z)) => columns.push((x, z)),
            _ => break,
        }
    }
    columns
}

#[test]
#[ignore = "daily"]
fn a_spawn_search_follows_the_level_seed() {
    native_entity_refs::tests::with_game(|game| {
        assert!(game.ui.rules.set_string("respawn_radius", "10"));
        let suggestion = [100, 70, -40];
        let seed = 19_426;

        let first = candidates(game, seed, suggestion);
        let second = candidates(game, seed, suggestion);
        assert_eq!(
            first, second,
            "the same level seed must walk the same spawn candidates"
        );

        // PlayerSpawnFinder.findSpawn draws its start offset from the level
        // random, over the square of the respawn radius (10, the default).
        let mut level_random = LegacyRandom::new(seed);
        let offset = level_random.next_int_bound(21 * 21).unwrap();
        let mut expected = PlayerSpawnFinder::new(suggestion, 10, |_| offset);
        let mut expected_columns = Vec::new();
        while expected_columns.len() < 8 {
            match expected.next_candidate() {
                Some(SpawnCandidate::Column(x, z)) => expected_columns.push((x, z)),
                _ => break,
            }
        }
        assert_eq!(
            first, expected_columns,
            "the candidates come from the level random's first draw"
        );
    });
}

/// Stone up to y 63, but for the chunks that fail to generate.
struct FloorBut {
    fails: fn(i32, i32) -> bool,
    stone: u32,
}
impl horizon_client::streaming::ChunkGenerator for FloorBut {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> horizon_client::streaming::Proto {
        Box::new((x, z))
    }
    fn generated(&self, proto: &horizon_client::streaming::Proto) -> bool {
        let &(x, z) = proto.downcast_ref::<(i32, i32)>().unwrap();
        !(self.fails)(x, z)
    }
    /// Told, as vanilla's are: chunks are sent beside proto chunks that tell them.
    fn non_air_sections(
        &self,
        _: &horizon_client::streaming::Proto,
    ) -> Option<horizon_client::section_mask::SectionMask> {
        Some(horizon_client::section_mask::SectionMask::EMPTY)
    }
    fn finish(&self, proto: horizon_client::streaming::Proto) -> horizon_client::chunk::Chunk {
        let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
        let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
        for i in 0..256 {
            chunk.set(i & 15, 63, i >> 4, self.stone);
        }
        chunk
    }
}

pub(super) fn generate_floor_but(game: &mut Game<'_>, fails: fn(i32, i32) -> bool) {
    let stone = (game.pack.assets.registry).default_state("minecraft:stone");
    let generator = FloorBut {
        fails,
        stone: stone.unwrap().0,
    };
    game.streaming = Streaming::new(Arc::new(generator), game.worker_context(), 2);
    game.streaming.radius = 2;
}

/// Runs the level until `done` answers. A wait that never ends fails the test.
pub(super) fn until<T>(game: &mut Game<'_>, mut done: impl FnMut(&mut Game<'_>) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(answer) = done(game) {
            return answer;
        }
        assert!(Instant::now() < deadline, "still waiting");
        game.lan_update_streaming();
        game.update_world();
        game.streaming.wait(Duration::from_millis(1));
    }
}

/// `setInitialSpawn` past chunks that failed: the next one of the spiral whose ground can be drawn
/// is the spawn, else the first that can be there at all, and with none of them the origin is.
#[test]
#[ignore = "daily"]
fn the_world_spawn_search_ends_when_chunks_fail_to_generate() {
    use execution_role::ExecutionRole::{DedicatedServer, IntegratedServer};
    for role in [DedicatedServer, IntegratedServer] {
        native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = role;
            game.options.test_terrain = true;
            // A chunk needs its neighbours generated, its light needs theirs, and a client draws
            // it once the chunks around it are lit.
            generate_floor_but(game, |x, z| (x, z) == (0, 0));
            let [x, y, z] = until(game, |game| game.find_world_spawn().unwrap());
            assert_eq!(y, 64);
            assert_eq!((x >> 4).abs().max((z >> 4).abs()), 4, "{x} {z}");
        });
        native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = role;
            game.options.test_terrain = true;
            generate_floor_but(game, |_, _| true);
            // The server starts in either role, and its joins are told (below).
            (game.player, game.remote) = (None, None);
            (game.spawn, game.level.spawn, game.level.position) = (None, None, None);
            // `settle_spawn` has no deadline: these end first.
            until(game, |game| game.find_world_spawn().unwrap());
            game.settle_spawn().unwrap();
            assert_eq!(game.level.spawn, Some([8.0, 64.0, 8.0]));
            assert!(game.spawn.is_some() && game.player.is_none());
        });
    }
    // Only the chunks 3 from the origin get their light. A dedicated server reads no further than
    // the chunk it tests, and may not know of the failures yet.
    native_entity_refs::tests::with_game(|game| {
        game.options.execution_role = IntegratedServer;
        game.options.test_terrain = true;
        generate_floor_but(game, |x, z| !(1..=5).contains(&x.abs().max(z.abs())));
        let [x, y, z] = until(game, |game| game.find_world_spawn().unwrap());
        assert_eq!(y, 64);
        assert_eq!((x >> 4).abs().max((z >> 4).abs()), 3, "{x} {z}");
    });
}

/// The local player at a saved place: one that a failed chunk keeps without light is an error, and
/// beside such a place the world opens with a hole in it.
#[test]
#[ignore = "daily"]
fn a_saved_place_opens_beside_a_failed_chunk_and_not_in_one() {
    for (x, opens) in [(56.5, true), (40.5, false), (8.5, false)] {
        native_entity_refs::tests::with_game(|game| {
            generate_floor_but(game, |x, z| (x, z) == (0, 0));
            (game.player, game.remote) = (None, None);
            game.level.position = Some([x, 64.0, 8.5]);
            let opened = until(game, |game| match game.spawn_player() {
                Ok(()) => game.player.is_some().then_some(Ok(())),
                Err(error) => Some(Err(error.to_string())),
            });
            assert_eq!(opened.is_ok(), opens, "{opened:?}");
        });
    }
}

/// A join near a failed chunk lands where the ground can be drawn if its spawn reaches that far,
/// else where it can be sent, lit; one whose spawn is too close to it is sent away. Chunks loading elsewhere don't hold either answer back.
#[test]
#[ignore = "daily"]
fn a_join_ends_when_chunks_of_its_spawn_fail_to_generate() {
    let places = [
        (1016.5, "0", Some(63)),
        (1016.5, "10", Some(64)),
        (1000.5, "0", None),
        (968.5, "0", None),
    ];
    for (from_nether, (x, radius, lands)) in [false, true].map(|n| places.map(|p| (n, p))).concat()
    {
        native_guest_turn_tests::with_guests(|game| {
            assert!(game.ui.rules.set_string("respawn_radius", radius));
            // The chunk of block (968, 1000).
            generate_floor_but(game, |x, z| (x, z) == (60, 62));
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.placed = false).unwrap();
            // The level of somebody else can be in place when the join is read.
            if from_nether {
                game.enter_level(crate::game::Dim::Nether).unwrap();
            }
            game.lan_guest_joined(13, &[], [x, 64.0, 1000.5]);
            assert_eq!(game.pending_spawns.len(), 1);
            game.enter_level(crate::game::Dim::Overworld).unwrap();
            let mut turns = 0;
            until(game, |game| {
                // Somebody exploring, whose chunks are in flight meanwhile.
                turns += 1;
                game.streaming.center = (-turns / 8, -60);
                game.resume_pending_spawns();
                game.pending_spawns.is_empty().then_some(())
            });
            let guest = game.lan.as_ref().unwrap().hub.guest(13);
            let placed = guest
                .filter(|g| g.placed)
                .map(|g| g.position[0] as i32 >> 4);
            assert_eq!(placed, lands);
            assert_eq!(guest.is_none_or(|g| g.disconnect_pending), lands.is_none());
            assert!(lands.is_none_or(|x| game.streaming.is_lit(x, 62)));
        });
    }
}
