//! A glide's landing as the server sees it (`Guest::glide_support`): a ground claim its collision
//! supports opens the prediction replay's landing window, whether the move came down onto the
//! floor exactly or was cut short, and a move that only turns after it keeps it.
use super::pending_move_tests::{InboxItem, standing, tick_end};
use super::*;

#[test]
#[ignore = "daily"]
fn a_glide_that_lands_on_a_flat_floor_opens_the_landing_window() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("cached-collision.nbt").exists() {
        return; // CI has no vanilla data.
    }
    let assets = crate::assets::Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let collision = crate::collisions::load(&root, registry).unwrap();
    let air = registry.default_state("minecraft:air").unwrap();
    let stone = registry.default_state("minecraft:stone").unwrap();
    // A stone floor at y = 63 under x and z 0 to 3; air beyond.
    let mut world = World::new(air, 0);
    let mut chunk = crate::chunk::Chunk::empty(0, 0);
    chunk.lit = true;
    world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
    for x in 0..4 {
        for z in 0..4 {
            world.set(x, 63, z, stone).unwrap();
        }
    }
    let border = crate::worldborder::WorldBorder::default();
    let mut next_entity = 2;
    let mut ctx = TickCtx {
        sea_level: 63,
        world: &mut world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: Some(&collision),
        border: &border,
        streaming: None,
    };
    // A guest gliding a block over (x, z) comes down onto y = 64 saying it is on the ground, with a
    // move that only turns after it or not; then the server ends the glide. Its landing window.
    let mut landed = |x: f64, turns: bool| {
        let mut hub = standing(false, vec![]);
        hub.guests.update(0, |g| {
            g.position = [x, 65.0, x];
            g.first_good = g.position;
            g.last_reported = (g.position, [0.0, 0.0]);
            g.sent_chunks.insert((0, 0));
            g.fall_flying = true;
        });
        let mut ticks = vec![vec![S::MovePlayerPos(play::MovePlayerPos {
            x,
            y: 64.0,
            z: x,
            flags: 1,
        })]];
        if turns {
            ticks.push(vec![S::MovePlayerRot(play::MovePlayerRot {
                yaw: 90.0,
                pitch: 0.0,
                flags: 1,
            })]);
        }
        for mut sent in ticks {
            hub.ticks += 1;
            sent.push(tick_end());
            hub.guests.update(0, |g| {
                g.inbox.extend(sent.into_iter().map(InboxItem::uncredited))
            });
            hub.drain_packets(&mut ctx);
        }
        assert_eq!(hub.guests[0].position, [x, 64.0, x], "turns {turns}");
        hub.guests.update(0, |g| g.end_glide());
        hub.guests[0].glide_landing
    };
    // On the floor: the move came down onto it exactly, the server's collision cut nothing short.
    assert_eq!(landed(1.5, false), 20);
    assert_eq!(landed(1.5, true), 20);
    // Over air, the client's claim alone is no landing.
    assert_eq!(landed(8.5, false), 0);
    assert_eq!(landed(8.5, true), 0);
}
