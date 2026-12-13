//! Vanilla's floating kick (`tick_floating`) for a client that can't fall: one whose last move
//! before a teleport or a respawn hovered, and one on its loading screen or in a chunk it wasn't
//! sent yet, for a while the server sets.
use super::ground_claim_tests::air_only;
use super::pending_move_tests::{InboxItem, standing, tick_end, with_input_context};
use super::*;
use horizon_protocol::packets::Empty;
use horizon_world::{
    block_collision::BlockCollisionRegistry, collision::CachedCollisionRegistry,
    registry::BlockStateId,
};
use std::sync::Arc;

/// Guest 0 hovers until it is kicked or `ticks` pass: whether it was kicked.
fn kicked_after(hub: &mut Hub, ticks: u32) -> bool {
    let mut events = Vec::new();
    for _ in 0..ticks {
        hub.tick_floating(0, &mut events);
    }
    !events.is_empty()
}

#[test]
fn a_teleport_or_a_respawn_ends_the_floating_of_the_move_before() {
    // `/rtp` (a command's teleport), a plugin's, an End gateway's and a respawn, each taken after
    // 79 ticks of hovering: the moves until the client confirms are dropped, so the floating of
    // the last one went on into the 81st tick.
    let teleports: [fn(&mut Hub); 4] = [
        |hub| hub.teleport_command(0, [1000.5, 64.0, 1000.5], [false; 3]),
        |hub| hub.teleport(0, Some([1000.5, 64.0, 1000.5])),
        |hub| hub.teleport_keeping_motion(0, [1000.5, 64.0, 1000.5]),
        |hub| with_input_context(|ctx| hub.respawn(0, [0.5, 64.0, 0.5], None, ctx)),
    ];
    for (k, teleport) in teleports.into_iter().enumerate() {
        let (mut hub, _rx) = hub_with_a_guest();
        hub.guests.update(0, |g| {
            g.client_is_floating = true;
            g.above_ground_ticks = 79;
        });
        teleport(&mut hub);
        assert!(!hub.guests[0].client_is_floating, "teleport {k}");
        assert!(!kicked_after(&mut hub, 100), "teleport {k}");
    }
    // A teleport sent again (a refused move) is no `teleportTo`: the flying ticks go on.
    let (mut hub, _rx) = hub_with_a_guest();
    hub.guests.update(0, |g| {
        g.client_is_floating = true;
        g.above_ground_ticks = 79;
    });
    hub.resend_teleport(0, None);
    assert!(kicked_after(&mut hub, 2));
}

/// `run` with a level of air, the chunks at (0, 0) and (2, 2) held by the server.
fn in_air<T>(run: impl FnOnce(&mut TickCtx<'_>) -> T) -> T {
    in_air_among(&[], run)
}

/// `in_air` with these entities in the level.
fn in_air_among<T>(entities: &[EntityState], run: impl FnOnce(&mut TickCtx<'_>) -> T) -> T {
    let (registry, table) = air_only();
    let cached = CachedCollisionRegistry::from_nbt(&table, &registry).unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let mut world = World::new(BlockStateId(0), 0);
    for (x, z) in [(0, 0), (2, 2)] {
        world
            .chunks
            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
    }
    let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
    run(&mut TickCtx {
        sea_level: 63,
        world: &mut world,
        entities,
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
    })
}

/// Guest 0's client for `ticks` server ticks, through its inbox: each tick `packets`, then its tick
/// end. The tick it was kicked for floating on, if it was.
fn play(hub: &mut Hub, ctx: &mut TickCtx, ticks: u32, packets: fn(&Hub) -> Vec<S>) -> Option<u64> {
    for _ in 0..ticks {
        hub.ticks += 1;
        let mut sent = packets(hub);
        sent.push(tick_end());
        hub.guests.update(0, |g| {
            g.inbox.extend(sent.into_iter().map(InboxItem::uncredited))
        });
        let events = hub.drain_packets(ctx);
        if events
            .iter()
            .any(|e| matches!(e, HostEvent::Warn(w) if w.contains("floating")))
        {
            return Some(hub.ticks);
        }
    }
    None
}

/// `ticks` server ticks in which guest 0's client sends nothing, not even its tick end. The tick
/// it was kicked for floating on, if it was.
fn silent(hub: &mut Hub, ctx: &mut TickCtx, ticks: u32) -> Option<u64> {
    for _ in 0..ticks {
        hub.ticks += 1;
        let events = hub.drain_packets(ctx);
        if events
            .iter()
            .any(|e| matches!(e, HostEvent::Warn(w) if w.contains("floating")))
        {
            return Some(hub.ticks);
        }
    }
    None
}

/// A move where the guest is, over air.
fn hover(hub: &Hub) -> Vec<S> {
    let [x, y, z] = hub.guests[0].position;
    vec![S::MovePlayerPos(play::MovePlayerPos { x, y, z, flags: 0 })]
}

/// The client confirms the server's teleport.
fn confirm(hub: &Hub) -> Vec<S> {
    let (id, [x, y, z]) = hub.guests[0].awaiting_teleport.expect("a teleport waits");
    vec![S::AcceptTeleportation(play::AcceptTeleportation {
        id,
        x,
        y,
        z,
        yaw: 0.0,
        pitch: 0.0,
    })]
}

/// A guest that respawned in the chunk at (0, 0), which it was sent, and whose loading the server
/// stopped waiting for (`load_timeout`): the respawn's tick.
fn respawned(hub: &mut Hub, ctx: &mut TickCtx) -> u64 {
    hub.respawn(0, [0.5, 64.0, 0.5], None, ctx);
    hub.guests.update(0, |g| {
        g.load_timeout = 0;
        g.sent_chunks.insert((0, 0));
    });
    let at = hub.ticks;
    assert_eq!(play(hub, ctx, 1, confirm), None);
    at
}

#[test]
fn a_client_that_never_says_it_loaded_is_kicked_once_its_loading_grace_ends() {
    in_air(|ctx| {
        let mut hub = standing(false, vec![]);
        let at = respawned(&mut hub, ctx);
        let kicked = play(&mut hub, ctx, 600, hover).expect("kicked for floating");
        assert!(
            kicked - at > 200,
            "hovered on its loading screen first: {kicked}"
        );
    });
}

#[test]
fn a_joined_client_that_never_says_it_loaded_is_kicked_once_its_loading_grace_ends() {
    in_air(|ctx| {
        // In the middle of the chunk at (0, 0), its box clear of the chunks the server doesn't hold.
        let mut hub = standing(false, vec![]);
        hub.guests.update(0, |g| {
            g.placed = false;
            g.position = [0.5, 64.0, 0.5];
            g.first_good = g.position;
            g.last_reported = (g.position, [0.0, 0.0]);
        });
        let conn = hub.guests[0].conn;
        hub.place_new_player(conn, ctx);
        let at = hub.ticks;
        hub.guests.update(0, |g| {
            g.load_timeout = 0;
            g.sent_chunks.insert((0, 0));
        });
        assert_eq!(play(&mut hub, ctx, 1, confirm), None);
        let kicked = play(&mut hub, ctx, 600, hover).expect("kicked for floating");
        assert!(
            kicked - at > 200,
            "hovered on its loading screen first: {kicked}"
        );
    });
}

#[test]
fn a_client_that_loads_slowly_where_it_stands_is_not_kicked() {
    in_air(|ctx| {
        let mut hub = standing(false, vec![]);
        respawned(&mut hub, ctx);
        // Twelve seconds on its loading screen, then loaded. Its hover was excused only while it
        // loaded: from there it falls, and a client that hovered on would float.
        assert_eq!(play(&mut hub, ctx, 240, hover), None);
        assert_eq!(
            play(&mut hub, ctx, 1, |_| vec![S::PlayerLoaded(Empty)]),
            None
        );
        assert!(!hub.guests[0].loading);
        // Loaded, it falls.
        let fall = |hub: &Hub| {
            let [x, y, z] = hub.guests[0].position;
            vec![S::MovePlayerPos(play::MovePlayerPos {
                x,
                y: y - 0.08,
                z,
                flags: 0,
            })]
        };
        assert_eq!(play(&mut hub, ctx, 1, fall), None);
        assert_eq!(silent(&mut hub, ctx, 300), None);
    });
}

#[test]
fn a_hover_in_a_chunk_never_sent_is_kicked_once_the_arrival_window_ends() {
    // Sent the chunk it stood in, or no chunk at all.
    for sent in [vec![(0, 0)], Vec::new()] {
        in_air(|ctx| {
            let mut hub = standing(false, vec![]);
            hub.guests.update(0, |g| {
                g.loading = false;
                g.loaded = true;
                g.sent_chunks.extend(sent.iter().copied());
            });
            // To the chunk at (2, 2), which the server holds and never sends.
            hub.teleport(0, Some([40.5, 64.0, 40.5]));
            let at = hub.ticks;
            assert_eq!(play(&mut hub, ctx, 1, confirm), None);
            let kicked = play(&mut hub, ctx, 600, hover).expect("kicked for floating");
            assert!(kicked - at > 100, "hovered while its chunks came: {kicked}");
            assert!(!hub.guests[0].sent_chunks.contains(&(2, 2)));
        });
    }
}

#[test]
fn a_client_that_cant_fall_yet_is_not_floating() {
    // A survival guest that respawned, standing still in the air at (0.5, 64, 0.5), `after` ticks
    // later: on its loading screen, in a chunk it wasn't sent, and, once neither or long after the
    // respawn, floating.
    for (loading, sent, after, floating) in [
        (true, true, 0, false),
        (true, true, 400, true),
        (false, false, 0, false),
        (false, false, 400, true),
        (false, true, 0, true),
    ] {
        in_air(|ctx| {
            let (mut hub, _rx) = hub_with_a_guest();
            hub.respawn(0, [0.5, 64.0, 0.5], None, ctx);
            hub.ticks += after;
            hub.guests.update(0, |g| {
                g.position = [0.5, 64.0, 0.5];
                g.loading = loading;
                if sent {
                    g.sent_chunks.insert((0, 0));
                }
            });
            let mut events = Vec::new();
            let at = [0.5, 64.0, 0.5];
            hub.position_change(
                0,
                at,
                (0.0, 0.0),
                0,
                (true, true),
                Hearing::Heard,
                ctx,
                &mut events,
            );
            let g = &hub.guests[0];
            assert_eq!(
                g.client_is_floating, floating,
                "loading {loading}, sent {sent}, {after} ticks after"
            );
        });
    }
}

#[test]
fn an_excused_hover_floats_once_its_deadline_passes_with_no_new_move() {
    // One hover on its loading screen after a respawn, or in a chunk it wasn't sent after a
    // teleport; then the client sends nothing, not even its tick ends. The server's tick judges it
    // all the same.
    let silent = |hub: &mut Hub, ctx: &mut TickCtx| {
        assert_eq!(play(hub, ctx, 1, hover), None);
        silent(hub, ctx, 600).expect("kicked for floating")
    };
    in_air(|ctx| {
        let mut hub = standing(false, vec![]);
        let at = respawned(&mut hub, ctx);
        let kicked = silent(&mut hub, ctx);
        assert!(kicked - at > 200, "on its loading screen first: {kicked}");
    });
    in_air(|ctx| {
        let mut hub = standing(false, vec![]);
        hub.guests.update(0, |g| {
            g.loading = false;
            g.loaded = true;
            g.sent_chunks.insert((0, 0));
        });
        hub.teleport(0, Some([40.5, 64.0, 40.5]));
        let at = hub.ticks;
        assert_eq!(play(&mut hub, ctx, 1, confirm), None);
        let kicked = silent(&mut hub, ctx);
        assert!(kicked - at > 100, "while its chunks came: {kicked}");
    });
}

#[test]
fn standing_on_a_shulker_is_not_floating_with_or_without_lenient_floating() {
    // A survival guest whose feet rest on the top of a living shulker (at y 64, one block tall)
    // over air: `Shulker.canBeCollidedWith` is support in vanilla, so the guest does not
    // float either way; `[anticheat] lenient_floating` only widens the reach.
    let shulker = EntityState {
        kind: "minecraft:shulker".into(),
        position: [0.5, 64.0, 0.5],
        ..Default::default()
    };
    for lenient in [false, true] {
        in_air_among(std::slice::from_ref(&shulker), |ctx| {
            let (mut hub, _rx) = hub_with_a_guest();
            hub.set_anticheat(horizon_anticheat::Config {
                lenient_floating: lenient,
                ..Default::default()
            });
            let at = [0.5, 65.0, 0.5];
            hub.respawn(0, at, None, ctx);
            hub.guests.update(0, |g| {
                g.position = at;
                g.loading = false;
                g.sent_chunks.insert((0, 0));
            });
            let mut events = Vec::new();
            hub.position_change(
                0,
                at,
                (0.0, 0.0),
                0,
                (true, true),
                Hearing::Heard,
                ctx,
                &mut events,
            );
            assert!(
                !hub.guests[0].client_is_floating,
                "lenient_floating {lenient}"
            );
        });
    }
}

/// Guest 0 loaded and sent its chunk, standing still at `at` over air.
fn on_top_of(hub: &mut Hub, at: [f64; 3]) {
    hub.guests.update(0, |g| {
        g.loading = false;
        g.loaded = true;
        g.sent_chunks.insert((0, 0));
        g.position = at;
        g.first_good = at;
        g.last_reported = (at, [0.0, 0.0]);
    });
}

#[test]
fn standing_on_a_happy_ghast_for_more_than_eighty_ticks_is_not_kicked() {
    // An adult happy ghast at y 64 (four blocks tall) held still in mid-air, a survival guest
    // standing on its top at y 68 sending a level move a tick: vanilla's server tick drops
    // the player onto the ghast (`HappyGhast.canBeCollidedWith` while held still), so there
    // is no floating kick however long the guest stands there.
    let ghast = EntityState {
        kind: "minecraft:happy_ghast".into(),
        position: [0.5, 64.0, 0.5],
        ..Default::default()
    };
    in_air_among(std::slice::from_ref(&ghast), |ctx| {
        let mut hub = standing(false, vec![]);
        on_top_of(&mut hub, [0.5, 68.0, 0.5]);
        assert_eq!(play(&mut hub, ctx, 200, hover), None);
        assert!(!hub.guests[0].client_is_floating);
    });
}

#[test]
fn standing_on_a_baby_happy_ghast_is_kicked_for_floating() {
    // The same spot on a baby happy ghast: `HappyGhast.canBeCollidedWith` is false for a
    // baby, so nothing holds the guest up and vanilla's floating kick still comes.
    let baby = EntityState {
        kind: "minecraft:happy_ghast".into(),
        position: [0.5, 64.0, 0.5],
        meta: vec![(
            16,
            horizon_protocol::entity_data::serializer::BOOLEAN,
            horizon_protocol::entity_data::Value::Bool(true),
        )],
        ..Default::default()
    };
    in_air_among(std::slice::from_ref(&baby), |ctx| {
        let mut hub = standing(false, vec![]);
        on_top_of(&mut hub, [0.5, 68.0, 0.5]);
        assert_eq!(play(&mut hub, ctx, 1, hover), None);
        assert!(hub.guests[0].client_is_floating);
        assert!(play(&mut hub, ctx, 200, hover).is_some());
    });
}
