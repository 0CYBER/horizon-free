//! `entity_set_hanging_direction` and `entity_set_item_frame_rotation` on a server: a frame and a
//! painting turn and their bounds follow, a painting refuses up and down, a frame's item turns
//! with vanilla's wrap, and another kind is refused.
use super::native_entity_refs::tests::with_game;
use horizon_client::entities::{ItemFrame, Painting};
use horizon_core::geometry::Direction;

const FRAME: u32 = 900;
const PAINTING: u32 = 901;

/// A server's game with a south-facing item frame and painting hanging at 4, 70, 4 and 4, 70, 6.
fn with_hanging(test: impl FnOnce(&mut super::Game<'_>)) {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        with_hanging_in(game);
        test(game);
    });
}

fn frame() -> ItemFrame {
    ItemFrame {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: FRAME,
        pos: [4, 70, 4],
        facing: 3,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        custom_name: None,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        check_interval: 0,
        size_answer: None,
    }
}

fn with_hanging_in(game: &mut super::Game<'_>) {
    game.item_frames.push(frame());
    game.paintings.push(Painting {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: PAINTING,
        pos: [4, 70, 6],
        facing: 0,
        variant: "minecraft:kebab".into(),
        width: 1,
        height: 1,
        check_interval: 0,
        size_answer: None,
    });
    game.next_entity = game.next_entity.max(PAINTING);
}

#[test]
fn framed_map_coverage_follows_the_frame_face_and_resets_on_removal() {
    let mut frame = frame();
    frame.facing = 1;
    let mut map = horizon_client::items::ItemStack::new("minecraft:filled_map", 1);
    map.data_mut().map_id = Some(7);
    frame.set_item(Some(map));
    assert_eq!(frame.bounds(), ([4.0, 70.0, 4.0], [5.0, 70.0625, 5.0]));
    frame.set_item(None);
    assert_eq!(
        frame.bounds(),
        ([4.125, 70.0, 4.125], [4.875, 70.0625, 4.875])
    );
}

/// Which axes of a box are thin (a hanging entity's depth).
fn thin((lo, hi): ([f64; 3], [f64; 3])) -> [bool; 3] {
    std::array::from_fn(|axis| hi[axis] - lo[axis] < 0.1)
}

#[test]
#[ignore = "daily"]
fn a_frame_turns_to_every_direction_and_its_bounds_follow() {
    with_hanging(|game| {
        let frame = game.entity(FRAME).expect("the frame's handle");
        assert_eq!(thin(game.item_frames[0].bounds()), [false, false, true]);
        assert!(game.entity_set_hanging_direction(frame, Direction::West));
        assert_eq!(game.item_frames[0].facing, 4);
        assert_eq!(thin(game.item_frames[0].bounds()), [true, false, false]);
        assert!(game.entity_set_hanging_direction(frame, Direction::Up));
        assert_eq!(game.item_frames[0].facing, 1);
        assert_eq!(thin(game.item_frames[0].bounds()), [false, true, false]);
        assert!(game.entity_set_hanging_direction(frame, Direction::Down));
        assert_eq!(game.item_frames[0].facing, 0);
        assert!(game.entity_set_hanging_direction(frame, Direction::South));
        assert_eq!(game.item_frames[0].facing, 3);
        assert_eq!(game.entity_hanging_direction(frame), Some(Direction::South));
        assert!(game.entity_set_hanging_direction(frame, Direction::Up));
        assert_eq!(game.entity_hanging_direction(frame), Some(Direction::Up));
    });
}

#[test]
#[ignore = "daily"]
fn the_facing_is_read_back_and_other_kinds_answer_none() {
    with_hanging(|game| {
        let frame = game.entity(FRAME).expect("the frame's handle");
        let painting = game.entity(PAINTING).expect("the painting's handle");
        // Both start south (data value 3 for the frame, 0 for the painting).
        assert_eq!(game.entity_hanging_direction(frame), Some(Direction::South));
        assert_eq!(
            game.entity_hanging_direction(painting),
            Some(Direction::South)
        );
        assert!(game.entity_set_hanging_direction(painting, Direction::East));
        assert_eq!(
            game.entity_hanging_direction(painting),
            Some(Direction::East)
        );
        // A stale handle answers None, as a set does.
        let stale =
            mod_api::EntityRef::new(mod_api::WorldEpoch::new(frame.epoch().get() + 1), FRAME);
        assert_eq!(game.entity_hanging_direction(stale), None);
    });
}

#[test]
#[ignore = "daily"]
fn a_painting_turns_only_to_a_horizontal_direction() {
    with_hanging(|game| {
        let painting = game.entity(PAINTING).expect("the painting's handle");
        // Its 2D data value: south 0, west 1, north 2, east 3.
        assert!(game.entity_set_hanging_direction(painting, Direction::East));
        assert_eq!(game.paintings[0].facing, 3);
        assert_eq!(thin(game.paintings[0].bounds()), [true, false, false]);
        assert!(game.entity_set_hanging_direction(painting, Direction::North));
        assert_eq!(game.paintings[0].facing, 2);
        assert!(!game.entity_set_hanging_direction(painting, Direction::Up));
        assert!(!game.entity_set_hanging_direction(painting, Direction::Down));
        assert_eq!(
            game.paintings[0].facing, 2,
            "a refused direction changes nothing"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_frames_item_turns_with_vanillas_wrap_and_other_kinds_are_refused() {
    with_hanging(|game| {
        let frame = game.entity(FRAME).expect("the frame's handle");
        let painting = game.entity(PAINTING).expect("the painting's handle");
        assert!(game.entity_set_item_frame_rotation(frame, 5));
        assert_eq!(game.item_frames[0].rotation, 5);
        // ItemFrame.setRotation keeps `rotation % 8`.
        assert!(game.entity_set_item_frame_rotation(frame, 13));
        assert_eq!(game.item_frames[0].rotation, 5);
        assert!(game.entity_set_item_frame_rotation(frame, 8));
        assert_eq!(game.item_frames[0].rotation, 0);
        // A painting has no item to turn.
        assert!(!game.entity_set_item_frame_rotation(painting, 2));
    });
}

/// `Entity.isValid`: a frame is valid while it hangs, a stale handle never is.
#[test]
#[ignore = "daily"]
fn a_hanging_entity_is_valid_until_it_is_gone() {
    with_hanging(|game| {
        let frame = game.entity(FRAME).expect("the frame's handle");
        assert!(game.entity_is_valid(frame));
        let stale = mod_api::EntityRef::new(
            mod_api::WorldEpoch::new(frame.epoch().get().wrapping_add(1)),
            FRAME,
        );
        assert!(!game.entity_is_valid(stale));
        game.item_frames.clear();
        assert!(!game.entity_is_valid(frame));
    });
}

/// The facing (`HangingEntity.DATA_DIRECTION`, entry 8) the tracker holds for entity `id`: its
/// value, or the default it sends once the value is left out (`ServerEntity.sendDirtyEntityData`).
fn tracked_facing(game: &mut super::Game<'_>, id: u32) -> Option<i32> {
    use horizon_protocol::entity_data::Value;
    let mut states = horizon_client::lan::entity::States::default();
    game.lan_object_states(&mut states, false, 0);
    let state = states
        .as_slice()
        .iter()
        .find(|e| e.id == id as i32)
        .expect("the hanging entity is tracked");
    let entry = state
        .meta
        .iter()
        .chain(&state.defaults)
        .find(|m| m.0 == 8)?;
    match entry.2 {
        Value::Id(facing) => Some(facing),
        _ => None,
    }
}

#[test]
#[ignore = "daily"]
fn a_hanging_entity_turned_back_to_south_is_sent_south() {
    super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        with_hanging_in(game);
        let frame = game.entity(FRAME).expect("the frame's handle");
        let painting = game.entity(PAINTING).expect("the painting's handle");
        for (entity, id, away) in [(frame, FRAME, 4), (painting, PAINTING, 4)] {
            assert!(game.entity_set_hanging_direction(entity, Direction::West));
            assert_eq!(tracked_facing(game, id), Some(away));
            // South is the default, left out of the entity's data: the clients still hold west
            // unless the default is sent.
            assert!(game.entity_set_hanging_direction(entity, Direction::South));
            assert_eq!(tracked_facing(game, id), Some(3));
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_client_turns_its_painting_with_the_servers_direction() {
    use horizon_protocol::entity_data::{Value, serializer};
    super::native_entity_refs::tests::with_client_game(|game| {
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "Paintings").unwrap();
        with_hanging_in(game);
        let direction = |d| [(8, serializer::DIRECTION, Value::Id(d))];
        // West (3D value 4): the painting keeps its 2D value, 1.
        game.remote_object_data(PAINTING as i32, &direction(4));
        assert_eq!(game.paintings[0].facing, 1);
        // Up is no direction a painting takes: it stays.
        game.remote_object_data(PAINTING as i32, &direction(1));
        assert_eq!(game.paintings[0].facing, 1);
        // Back to south, the default the server sends: 0.
        game.remote_object_data(PAINTING as i32, &direction(3));
        assert_eq!(game.paintings[0].facing, 0);
    });
}

/// A listener that records the dimension `hanging_break` names, and keeps the frame.
struct BreakWatcher(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for BreakWatcher {
    fn hanging_break(
        &self,
        _host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::HangingBreakEvent<'_>,
    ) -> mod_api::Flow {
        self.0.lock().unwrap().push(event.dimension.to_owned());
        mod_api::Flow::Cancel
    }
}

/// `hanging_break` names the level the frame hangs in: a frame in the Nether reports
/// `minecraft:the_nether`, not the overworld.
#[test]
#[ignore = "daily"]
fn hanging_break_names_the_nether_it_happens_in() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "break-watcher",
        Box::new(BreakWatcher(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_hanging(|game| {
            game.dim = super::Dim::Nether;
            assert!(!game.break_frame_by(0, None), "the listener kept the frame");
            assert_eq!(*seen.lock().unwrap(), vec!["minecraft:the_nether"]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn level_entities_in_lists_item_frames_and_paintings_by_box() {
    with_hanging(|game| {
        let level = game.level(game.dim.id()).expect("active level");
        let ids = |min, max| -> Vec<u32> {
            game.level_entities_in(level, min, max)
                .expect("area query")
                .into_iter()
                .map(|e| e.id())
                .collect()
        };
        let frame_only = ids([3.0, 69.0, 3.0], [5.0, 71.0, 5.0]);
        assert!(frame_only.contains(&FRAME));
        assert!(!frame_only.contains(&PAINTING));

        let painting_only = ids([3.0, 69.0, 5.5], [5.0, 71.0, 7.0]);
        assert!(!painting_only.contains(&FRAME));
        assert!(painting_only.contains(&PAINTING));

        let both = game
            .level_entities_in(level, [3.0, 69.0, 3.0], [5.0, 71.0, 7.0])
            .expect("area query");
        let frame_ref = both
            .iter()
            .copied()
            .find(|e| e.id() == FRAME)
            .expect("frame handle");
        let painting_ref = both
            .iter()
            .copied()
            .find(|e| e.id() == PAINTING)
            .expect("painting handle");
        assert_eq!(
            game.entity_hanging_direction(frame_ref),
            Some(Direction::South)
        );
        assert_eq!(
            game.entity_hanging_direction(painting_ref),
            Some(Direction::South)
        );

        let empty = ids([20.0, 70.0, 20.0], [22.0, 72.0, 22.0]);
        assert!(!empty.contains(&FRAME));
        assert!(!empty.contains(&PAINTING));
        let edge = ([4.01, 70.4, 4.0], [4.1, 70.6, 4.05]);
        assert!(!ids(edge.0, edge.1).contains(&FRAME));
        let mut map = horizon_client::items::ItemStack::new("minecraft:filled_map", 1);
        map.data_mut().map_id = Some(7);
        game.item_frames[0].set_item(Some(map));
        assert_eq!(
            level.entities_in(game, edge.0, edge.1).unwrap(),
            [frame_ref]
        );
    });
}

#[test]
#[ignore = "daily"]
fn client_entities_in_resolves_tracked_hanging_entities() {
    use horizon_protocol::{
        connection::Pipe,
        packets::play::{AddEntity, Clientbound as C},
    };
    super::native_entity_refs::tests::with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "HangingQueryTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        let registries = remote.builtin.clone();
        let kinds = registries.get("minecraft:entity_type").unwrap();
        game.title = None;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        for (id, kind, z) in [
            (FRAME, "minecraft:glow_item_frame", 4.0),
            (PAINTING, "minecraft:painting", 6.0),
        ] {
            game.handle_packet(C::AddEntity(AddEntity {
                id: id as i32,
                uuid: u128::from(id),
                kind: kinds.id(kind).unwrap(),
                position: [4.0, 70.0, z],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 3,
            }))
            .unwrap();
        }
        let level = game.level("minecraft:overworld").unwrap();
        let found = level
            .entities_in(game, [3.0, 69.0, 3.0], [5.0, 71.0, 7.0])
            .unwrap();
        assert_eq!(
            found,
            [game.entity(FRAME).unwrap(), game.entity(PAINTING).unwrap()]
        );
        assert_eq!(
            found[0].kind(game).unwrap().id(game),
            "minecraft:glow_item_frame"
        );
        assert_eq!(found[1].kind(game).unwrap().id(game), "minecraft:painting");
    });
}

/// The shared flags byte (entry 0) the tracker holds for entity `id`.
fn tracked_shared_flags(game: &mut super::Game<'_>, id: u32) -> Option<i8> {
    use horizon_protocol::entity_data::Value;
    let mut states = horizon_client::lan::entity::States::default();
    game.lan_object_states(&mut states, false, 0);
    let state = states
        .as_slice()
        .iter()
        .find(|e| e.id == id as i32)
        .expect("the hanging entity is tracked");
    let entry = state
        .meta
        .iter()
        .chain(&state.defaults)
        .find(|m| m.0 == 0)?;
    match entry.2 {
        Value::Byte(flags) => Some(flags),
        _ => None,
    }
}

#[test]
#[ignore = "daily"]
fn a_frame_is_hidden_and_shown_through_its_handle() {
    super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        with_hanging_in(game);
        let frame = game.entity(FRAME).expect("the frame's handle");
        let painting = game.entity(PAINTING).expect("the painting's handle");
        let chunk = (
            game.item_frames[0].pos[0] >> 4,
            game.item_frames[0].pos[2] >> 4,
        );
        game.world.modified.clear();

        assert_eq!(game.entity_is_invisible(frame), Some(false));
        assert!(game.entity_set_invisible(frame, true));
        assert_eq!(game.entity_is_invisible(frame), Some(true));
        assert!(game.item_frames[0].invisible);
        assert!(game.world.modified.contains(&chunk));
        assert_eq!(
            tracked_shared_flags(game, FRAME).map(|b| b & 0x20),
            Some(0x20)
        );

        game.world.modified.clear();
        assert!(game.entity_set_invisible(frame, false));
        assert_eq!(game.entity_is_invisible(frame), Some(false));
        assert!(!game.item_frames[0].invisible);
        assert!(game.world.modified.contains(&chunk));
        assert_eq!(tracked_shared_flags(game, FRAME).map(|b| b & 0x20), Some(0));

        // Paintings do not store an invisibility flag.
        assert_eq!(game.entity_is_invisible(painting), None);
        assert!(!game.entity_set_invisible(painting, true));
    });
}
