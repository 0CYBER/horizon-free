use super::*;
use std::cell::Cell;
const ID: u32 = 1_900_000_001;
const AT: Vec3 = Vec3::new(3.5, 80.0, 3.5);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    Falling,
    Projectile,
    Trident,
    RemoteRocket,
    OwnRocket,
}
type Spawn = fn(&mut Game<'_>, u32);
thread_local! { static PENDING: Cell<Option<(Point, Spawn)>> = const { Cell::new(None) }; }
pub(super) fn after_lift(game: &mut Game<'_>, point: Point) {
    if let Some((expected, spawn)) = PENDING.get()
        && point == expected
    {
        PENDING.set(None);
        spawn(game, ID);
    }
}
fn with_spawn(point: Point, spawn: Spawn, action: impl FnOnce()) {
    assert!(PENDING.replace(Some((point, spawn))).is_none());
    action();
    assert!(PENDING.take().is_none(), "requested lift was not exercised");
}
fn spawn(game: &mut Game<'_>, kind: &str, data: i32, id: u32) {
    assert!(game.spawn_remote_projectile(
        kind,
        &horizon_protocol::packets::play::AddEntity {
            id: id as i32,
            uuid: u128::from(id),
            kind: 0,
            position: [AT.x, AT.y, AT.z],
            velocity: [1.0, 0.0, 0.0],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data
        },
        (0.0, 0.0),
    ));
}
fn falling(game: &mut Game<'_>, id: u32) {
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    spawn(game, "minecraft:falling_block", sand.0 as i32, id);
}
fn projectile(game: &mut Game<'_>, id: u32) {
    spawn(game, "minecraft:shulker_bullet", 0, id);
}
fn trident(game: &mut Game<'_>, id: u32) {
    spawn(game, "minecraft:trident", 0, id);
}
fn rocket(game: &mut Game<'_>, id: u32) {
    spawn(game, "minecraft:firework_rocket", 0, id);
}
fn own_rocket(game: &mut Game<'_>, id: u32) {
    rocket(game, id);
    let me = game.remote.as_ref().unwrap().entity_id as u32;
    game.rockets.for_each_mut(|r| {
        if r.id == id {
            r.attached_to = Some(me);
        }
    });
}
fn identities(
    game: &mut Game<'_>,
    point: Point,
    remove: bool,
) -> Vec<(u32, horizon_client::join_seq::JoinSeq)> {
    macro_rules! rows {
        ($list:expr) => {{
            if remove {
                let _ = $list.remove(1);
            }
            $list.iter().map(|e| (e.id, e.join)).collect()
        }};
    }
    match point {
        Point::Falling => rows!(game.falling),
        Point::Projectile => rows!(game.creatures.projectiles),
        Point::Trident => rows!(game.tridents),
        Point::RemoteRocket | Point::OwnRocket => rows!(game.rockets),
    }
}
struct Case {
    point: Point,
    spawn: Spawn,
    position: fn(&Game<'_>) -> Vec3,
}
#[test]
#[ignore = "daily"]
fn remote_lift_restores_each_nested_spawn_without_ticking_it_early() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        for case in [
            Case {
                point: Point::Falling,
                spawn: falling,
                position: |g| g.falling.iter().find(|e| e.id == ID).unwrap().position,
            },
            Case {
                point: Point::Projectile,
                spawn: projectile,
                position: |g| {
                    g.creatures
                        .projectiles
                        .iter()
                        .find(|e| e.id == ID)
                        .unwrap()
                        .position
                },
            },
            Case {
                point: Point::Trident,
                spawn: trident,
                position: |g| g.tridents.iter().find(|e| e.id == ID).unwrap().position,
            },
            Case {
                point: Point::RemoteRocket,
                spawn: rocket,
                position: |g| g.rockets.iter().find(|e| e.id == ID).unwrap().position,
            },
        ] {
            game.clear_remote_projectiles();
            for id in [71, 72, 73] {
                (case.spawn)(game, id);
            }
            let mut expected = identities(game, case.point, true);
            with_spawn(case.point, case.spawn, || {
                game.tick_remote_projectiles(|_, at| at)
            });
            assert_eq!(
                (case.position)(game),
                AT,
                "{:?} ticked during its spawn pass",
                case.point
            );
            let actual = identities(game, case.point, false);
            expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
            assert_eq!(
                actual, expected,
                "{:?} whole-list identity/order",
                case.point
            );
            game.tick_remote_projectiles(|_, at| at);
            assert!(
                (case.position)(game).x > AT.x,
                "{:?} missed the next pass",
                case.point
            );
        }
    });
}
#[test]
#[ignore = "daily"]
fn own_rocket_lift_keeps_a_new_attachment_until_the_next_pass() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "NestedRocket").unwrap();
        game.remote.as_mut().unwrap().entity_id = 99;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(20.0, 80.0, 20.0))
                .unwrap(),
        );
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        for id in [7, 8, 9] {
            own_rocket(game, id);
        }
        let mut expected = identities(game, Point::OwnRocket, true);
        with_spawn(Point::OwnRocket, own_rocket, || game.tick_own_rockets());
        assert_eq!(
            game.rockets.iter().find(|r| r.id == ID).unwrap().position,
            AT
        );
        let actual = identities(game, Point::OwnRocket, false);
        expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
        assert_eq!(actual, expected);
        game.tick_own_rockets();
        assert_ne!(
            game.rockets.iter().find(|r| r.id == ID).unwrap().position,
            AT
        );
    });
}
