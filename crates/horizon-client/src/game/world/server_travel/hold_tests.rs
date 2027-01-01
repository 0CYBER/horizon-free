//! A `tp` inside a level to chunks not lit yet holds the player (their client's moves are ignored,
//! `Guest::landing`) until the chunks are lit; however the hold ends, the moves are heard again (#15727).
use crate::game::{Game, lan::LanHost, lan::LanSettings};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

pub(super) const CONN: u32 = 7;
const FAR: f64 = 96_000.5;

fn light(game: &mut Game<'_>, around: i32) {
    for x in around - 2..=around + 2 {
        for z in around - 2..=around + 2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
}

/// A server with one guest standing on lit land at the origin.
pub(super) fn server<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
) -> (Game<'a>, mpsc::Receiver<Out>) {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    light(&mut game, 0);
    game.lan_host(
        LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, String::new(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: CONN,
            uuid: 77,
            name: "Alice".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:7".parse().unwrap(),
            expected: false,
        },
        CONN as i32,
        [0.5, 100.0, 0.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.health = 20.0;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    (game, rx)
}

fn landing(host: &LanHost) -> bool {
    host.hub.guests[0].landing
}

#[test]
#[ignore = "daily"]
fn a_hold_ignores_the_clients_moves_until_a_tp_to_lit_land_replaces_it() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [FAR, 150.0, FAR]);
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    game.tick_server_travel();
    assert!(
        landing(game.lan.as_ref().unwrap()),
        "held while the far chunks are not lit"
    );
    // A second `tp`, to land that is lit, ends the wait: the moves are heard again.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [0.5, 100.0, 0.5]);
    game.hold_for_chunks(CONN, Vec3::new(0.5, 100.0, 0.5));
    game.tick_server_travel();
    assert!(!game.on_server_trip(CONN));
    assert!(
        !landing(game.lan.as_ref().unwrap()),
        "no hold left, so no moves ignored"
    );
}

#[test]
#[ignore = "daily"]
fn a_hold_ended_by_a_trip_elsewhere_hears_the_client_again() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [FAR, 150.0, FAR]);
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    game.tick_server_travel();
    assert!(landing(game.lan.as_ref().unwrap()));
    // What a death, a respawn or a `tp` to another level does to the trip waiting for the player.
    game.server_trips.retain(|t| !t.is(CONN));
    game.tick_server_travel();
    assert!(!landing(game.lan.as_ref().unwrap()));
}

#[test]
#[ignore = "daily"]
fn a_lit_command_destination_finishes_the_staged_credits_return() {
    use horizon_protocol::packets::play::Clientbound as C;
    let mut resources = None;
    let (mut game, rx) = server(&mut resources);
    let far = [FAR, 150.0, FAR];
    game.lan.as_mut().unwrap().hub.begin_credits_respawn(0, far);
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    game.tick_server_travel();
    assert!(game.on_server_trip(CONN));
    let at = [2.5, 108.0, 3.5];
    game.as_guest(CONN, |g| {
        g.teleport_to(
            crate::game::commands::Target::Player,
            at,
            None,
            false,
            false,
        )
    })
    .unwrap();
    game.tick_server_travel();
    assert!(!game.on_server_trip(CONN));
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert!(!guest.credits_pending && !guest.landing);
    assert_eq!(guest.position, at);
    let mut packets = rx.try_iter().filter_map(|out| {
        let Out::Packet(body) = out else {
            return None;
        };
        let mut r = horizon_protocol::buf::Reader::new(&body);
        match C::decode(r.varint().unwrap(), r.rest()).ok()? {
            p @ (C::Respawn(_) | C::PlayerPosition(_)) => Some(p),
            _ => None,
        }
    });
    assert!(matches!(packets.next(), Some(C::Respawn(p)) if p.keep == 1));
    let Some(C::PlayerPosition(p)) = packets.next() else {
        panic!("the respawn must position the player");
    };
    assert_eq!((p.position, p.relatives), (at, 0));
    assert!(packets.next().is_none());
}

#[test]
#[ignore = "daily"]
fn a_hold_places_the_player_once_the_chunks_are_lit() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [FAR, 150.0, FAR]);
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    game.tick_server_travel();
    assert!(landing(game.lan.as_ref().unwrap()));
    light(&mut game, (FAR as i32) >> 4);
    game.tick_server_travel();
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert!(!game.on_server_trip(CONN));
    assert!(!guest.landing);
    assert_eq!(guest.position, [FAR, 150.0, FAR]);
    // A `tp` inside a level sets no portal cooldown.
    assert_eq!(
        game.lan
            .as_mut()
            .unwrap()
            .play
            .entry(CONN)
            .or_default()
            .portal
            .cooldown,
        0
    );
}

#[test]
#[ignore = "daily"]
fn a_hold_follows_the_destination_a_mod_chose() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [FAR, 150.0, FAR]);
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    // A mod redirected the move to another unlit place: the hub put the player there, and the wait is for it.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [-FAR, 150.0, 0.5]);
    game.tick_server_travel();
    let trips: Vec<_> = game.server_trips.iter().filter(|t| t.is(CONN)).collect();
    assert_eq!(trips.len(), 1);
    assert_eq!(trips[0].target, Vec3::new(-FAR, 150.0, 0.5));
    // A mod canceled it: the player stays on lit land, so there is nothing to wait for.
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.position = [0.5, 100.0, 0.5]);
    game.tick_server_travel();
    game.tick_server_travel();
    assert!(!game.on_server_trip(CONN));
    assert!(!landing(game.lan.as_ref().unwrap()));
}

/// The hub reads the packets the guests queued, as the network tick does.
fn drain_packets(game: &mut Game<'_>) {
    let mut host = game.lan.take().unwrap();
    host.hub.drain_packets(&mut game.server_ctx());
    game.lan = Some(host);
}

#[test]
#[ignore = "daily"]
fn a_command_arrival_holds_movement_until_lit_then_ticks_damage_again() {
    use super::LevelTeleport;
    use horizon_client::lan::guest::InboxItem;
    use horizon_protocol::packets::play::{self, Serverbound as S};

    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    let at = [FAR, 150.0, FAR];
    let chunk = (FAR as i32) >> 4;
    // The client can already stand and move here, but the arrival's full 5x5 is not lit.
    for x in chunk - 1..=chunk + 1 {
        for z in chunk - 1..=chunk + 1 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    // Exercise the queued command arrival without opening a second saved level.
    game.level_teleports.push(LevelTeleport {
        conn: CONN,
        dim: game.dim,
        from: None,
        at,
        rotation: None,
        vehicle: None,
        hurt: None,
    });
    game.run_level_teleports();
    game.tick_server_travel();
    assert!(game.on_server_trip(CONN));
    let id = game.lan.as_ref().unwrap().hub.guests[0].teleport_counter;
    let step = play::MovePlayerPos {
        x: at[0] + 1.0,
        y: at[1],
        z: at[2],
        flags: 0,
    };
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.inbox.push_back(InboxItem::Packet(
            S::AcceptTeleportation(play::AcceptTeleportation {
                id,
                x: at[0],
                y: at[1],
                z: at[2],
                yaw: 0.0,
                pitch: 0.0,
            }),
            None,
        ));
        g.inbox
            .push_back(InboxItem::Packet(S::MovePlayerPos(step.clone()), None));
    });
    drain_packets(&mut game);
    assert_eq!(
        game.lan.as_ref().unwrap().hub.guests[0].position,
        at,
        "a pending arrival cannot be left behind"
    );
    assert!(landing(game.lan.as_ref().unwrap()));

    light(&mut game, chunk);
    game.tick_server_travel();
    assert!(!game.on_server_trip(CONN));
    assert!(!landing(game.lan.as_ref().unwrap()));
    // End the preceding client tick's position-packet budget before the next move.
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.inbox.push_back(InboxItem::Packet(
            S::ClientTickEnd(horizon_protocol::packets::Empty),
            None,
        ));
        g.inbox
            .push_back(InboxItem::Packet(S::MovePlayerPos(step), None));
    });
    drain_packets(&mut game);
    assert_eq!(
        game.lan.as_ref().unwrap().hub.guests[0].position,
        [at[0] + 1.0, at[1], at[2]]
    );

    let hit = |game: &mut Game<'_>| game.mob_hits_player(6.0, at, "minecraft:player_attack");
    assert_eq!(game.as_guest(CONN, hit), Some(true));
    let health = game.lan.as_ref().unwrap().hub.guests[0].health;
    for _ in 0..20 {
        game.tick_guests();
    }
    assert_eq!(game.as_guest(CONN, hit), Some(true));
    assert!(
        game.lan.as_ref().unwrap().hub.guests[0].health < health,
        "the same melee hit hurts again after its cooldown"
    );
}

#[test]
#[ignore = "daily"]
fn a_cross_level_tp_stops_the_item_in_use() {
    use super::LevelTeleport;
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    // A use in progress (`LivingEntity.useItem`): the guest is eating.
    assert_eq!(
        game.as_guest(CONN, |g| {
            g.using = Some((0, 0));
            g.using.is_some()
        }),
        Some(true)
    );
    // A command that sends them into another level: `ServerPlayer.teleport`'s
    // cross-dimension branch, after `triggerDimensionChangeTriggers`.
    game.level_teleports.push(LevelTeleport {
        conn: CONN,
        dim: crate::game::Dim::Nether,
        from: None,
        at: [8.5, 64.0, 8.5],
        rotation: None,
        vehicle: None,
        hurt: None,
    });
    game.run_level_teleports();
    assert!(
        game.as_guest(CONN, |g| g.using.is_none()).unwrap_or(false),
        "the use ends with the dimension change"
    );
}

#[test]
#[ignore = "daily"]
fn a_cross_level_tp_wakes_the_sleeper_it_moves() {
    use super::LevelTeleport;
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    // Asleep in a bed: `ServerPlayer.teleportTo`'s `stopSleepInBed(true, true)`.
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.bed = Some([4, 100, 4]);
        g.sleeping = true;
        g.sleep_timer = 100;
    });
    game.level_teleports.push(LevelTeleport {
        conn: CONN,
        dim: crate::game::Dim::Nether,
        from: None,
        at: [8.5, 64.0, 8.5],
        rotation: None,
        vehicle: None,
        hurt: None,
    });
    game.run_level_teleports();
    let g = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(g.bed, None, "the sleeper is out of bed");
    assert!(!g.sleeping, "and not asleep any more");
    assert_eq!(g.sleep_timer, 0, "a forceful wake-up leaves no fade");
}

#[test]
#[ignore = "daily"]
fn respawn_arrivals_hold_movement_then_resume_damage_and_pickups() {
    use horizon_client::items::ItemStack;
    use horizon_client::lan::guest::InboxItem;
    use horizon_protocol::packets::play::{self, Serverbound as S};

    for personal in [false, true] {
        let mut resources = None;
        let (mut game, _rx) = server(&mut resources);
        let pos = [FAR as i32, 150, FAR as i32];
        let chunk = pos[0] >> 4;
        game.level.world_spawn = Some(pos);
        assert!(game.ui.rules.set_string("respawn_radius", "0"));
        let elsewhere = personal.then(|| (game.dim.id().into(), pos, 93.0, 12.0, true));
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.dead = true;
            guest.health = 0.0;
            if let Some(elsewhere) = elsewhere {
                guest.respawn_elsewhere = Some(elsewhere);
            }
        });
        // The client can render its immediate surroundings before all 5x5 arrival chunks are lit.
        for x in chunk - 1..=chunk + 1 {
            for z in chunk - 1..=chunk + 1 {
                game.streaming
                    .insert_remote(&mut game.world, Chunk::empty(x, z));
            }
        }
        game.guest_respawn(CONN);
        game.tick_server_travel();
        assert!(game.on_server_trip(CONN));
        assert!(
            landing(game.lan.as_ref().unwrap()),
            "respawn must hold movement while loading"
        );
        let at = game.lan.as_ref().unwrap().hub.guests[0].position;
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inbox.push_back(InboxItem::Packet(
                S::PlayerLoaded(horizon_protocol::packets::Empty),
                None,
            ));
            guest.inbox.push_back(InboxItem::Packet(
                S::AcceptTeleportation(play::AcceptTeleportation {
                    id: guest.teleport_counter,
                    x: at[0],
                    y: at[1],
                    z: at[2],
                    yaw: guest.yaw,
                    pitch: guest.pitch,
                }),
                None,
            ));
            guest.inbox.push_back(InboxItem::Packet(
                S::MovePlayerPos(play::MovePlayerPos {
                    x: at[0] + 1.0,
                    y: at[1],
                    z: at[2],
                    flags: 0,
                }),
                None,
            ));
        });
        drain_packets(&mut game);
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].position,
            at,
            "cannot abandon the respawn destination"
        );
        // A second pass must preserve the respawn search, even if its eventual stand-up spot
        // differs from the original target; it must not turn into an ordinary teleport hold.
        game.tick_server_travel();
        assert!(landing(game.lan.as_ref().unwrap()));
        light(&mut game, chunk);
        game.tick_server_travel();
        assert!(!game.on_server_trip(CONN));
        assert!(!landing(game.lan.as_ref().unwrap()));
        if personal {
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.position, [FAR, 150.1, FAR]);
            assert_eq!([guest.yaw, guest.pitch], [93.0, 12.0]);
        }
        let at = game.lan.as_ref().unwrap().hub.guests[0].position;
        let hit = |game: &mut Game<'_>| game.mob_hits_player(6.0, at, "minecraft:player_attack");
        assert_eq!(game.as_guest(CONN, hit), Some(true));
        let health = game.lan.as_ref().unwrap().hub.guests[0].health;
        game.add_item_entity(ItemStack::new("minecraft:stick", 1), at, Some([0.0; 3]), 0);
        for _ in 0..20 {
            game.tick_guests();
        }
        assert!(game.dropped.is_empty(), "pickups resume after arrival");
        assert!(
            game.lan.as_ref().unwrap().hub.guests[0]
                .inventory
                .iter()
                .flatten()
                .any(|s| &*s.item == "minecraft:stick" && s.count == 1)
        );
        assert_eq!(game.as_guest(CONN, hit), Some(true));
        assert!(
            game.lan.as_ref().unwrap().hub.guests[0].health < health,
            "the damage cooldown must expire"
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_world_spawn_search_keeps_movement_held_between_candidate_chunks() {
    use horizon_client::world_spawn::PlayerSpawnFinder;

    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = Some([0, 100, 0]);
    game.world_spawn_trip(CONN, None);
    // A deterministic search starts at (-64, -64), outside the lit 5x5. This is the
    // same search state a previous arrival pass keeps when a candidate is missing.
    game.server_trips[0].finder = Some(PlayerSpawnFinder::new([0, 100, 0], 64, |_| 0));
    for _ in 0..2 {
        game.tick_server_travel();
        assert!(game.on_server_trip(CONN));
        assert!(
            landing(game.lan.as_ref().unwrap()),
            "waiting for another candidate must not release movement"
        );
    }
    // No column has a floor, so after loading the search area it falls back to the
    // original suggestion. The pending search must complete and release movement.
    for x in -4..=4 {
        for z in -4..=4 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    game.tick_server_travel();
    assert!(!game.on_server_trip(CONN));
    assert!(!landing(game.lan.as_ref().unwrap()));
}

/// The wake and the level opening run mod listeners, and one may remove a fake
/// player (`player.remove_fake`): the guest a command moves is found again
/// after them, so the teleport moves the sleeper and not whoever took its
/// index, and a connection that left is skipped instead of read.
#[test]
#[ignore = "daily"]
fn a_cross_level_tp_finds_the_sleeper_again_after_a_listener_removes_a_fake() {
    use super::LevelTeleport;
    use mod_api::{Hooks, ModEntry, PlayerBedLeaveEvent, PlayerRef, ServerHost};
    use std::sync::{Arc, Mutex};

    /// The fake the listener removes, once the test has made it.
    struct Removes(Arc<Mutex<Option<PlayerRef>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Removes {
        fn player_bed_leave(
            &self,
            host: &mut dyn ServerHost,
            _event: &mut PlayerBedLeaveEvent<'_>,
        ) {
            if let Some(fake) = *self.0.lock().unwrap() {
                fake.remove_fake(host);
            }
        }
    }
    let fake = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods =
        vec![ModEntry::new("removes", Box::new(Removes(fake.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let (mut game, _rx) = server(&mut resources);
        // A fake player standing before the sleeper in the guest list, so that
        // removing it moves the sleeper's index.
        let level = game.level(game.dim.id()).unwrap();
        let made = game.fake_player(level, 1234, "machine").unwrap();
        game.lan.as_mut().unwrap().hub.guests.swap(0, 1);
        *fake.lock().unwrap() = Some(made);
        game.lan.as_mut().unwrap().hub.guests.update(1, |g| {
            g.bed = Some([4, 100, 4]);
            g.sleeping = true;
            g.sleep_timer = 100;
        });
        game.level_teleports.push(LevelTeleport {
            conn: CONN,
            dim: crate::game::Dim::Nether,
            from: None,
            at: [8.5, 64.0, 8.5],
            rotation: None,
            vehicle: None,
            hurt: None,
        });
        game.run_level_teleports();
        let guests = &game.lan.as_ref().unwrap().hub.guests;
        assert!(
            guests.iter().all(|g| g.uuid != 1234),
            "the listener's fake is gone"
        );
        let sleeper = guests
            .iter()
            .find(|g| g.conn == CONN)
            .expect("the sleeper is still a guest");
        assert_eq!(
            sleeper.dimension,
            crate::game::Dim::Nether.id(),
            "the sleeper is the one the command moved"
        );
        assert_eq!(sleeper.position, [8.5, 64.0, 8.5]);
    });
}

/// A death with no respawn block, no world spawn and no spawn of its own lands at the one
/// shared fallback (`fallback_spawn`, the End exit's helper), not a second default:
/// the origin column at sea level.
#[test]
#[ignore = "daily"]
fn a_respawn_with_nothing_set_lands_at_the_shared_fallback() {
    use super::RespawnConfig;
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = None;
    game.spawn = None;
    let missing = RespawnConfig {
        dim: crate::game::Dim::Overworld,
        pos: [0, 0, 0],
        yaw: 0.0,
        pitch: 0.0,
        forced: false,
    };
    game.respawn_at_world_spawn(CONN, Some(missing));
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.position, [0.5, 64.0, 0.5]);
}

/// A level with no Nether portal, End portal or End gateway state in any palette passes its idle guests by without a
/// look, and a portal block written in it is seen at the next tick, when the guests are looked at again; the guest's
/// portal state is the same either way.
#[test]
#[ignore = "daily"]
fn a_level_without_portal_blocks_passes_idle_guests_by_and_sees_a_portal_written() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    let state = |game: &Game<'_>| {
        let host = game.lan.as_ref().unwrap();
        (
            host.play
                .get(&CONN)
                .map(|p| (p.portal.cooldown, p.portal.process.is_some())),
            game.on_server_trip(CONN),
        )
    };
    super::TRAVEL_SKIPPED.set(0);
    game.tick_server_travel();
    assert_eq!(
        super::TRAVEL_SKIPPED.get(),
        1,
        "an idle guest in a level with no portal is passed by"
    );
    assert_eq!(
        state(&game),
        (Some((0, false)), false),
        "and nothing happens to it"
    );
    // A portal block where the guest stands: its palette holds a portal state now, so the guest is looked at again.
    let portal = game
        .pack
        .assets
        .registry
        .default_state("minecraft:nether_portal")
        .unwrap();
    game.world.set(0, 100, 0, portal).unwrap();
    super::TRAVEL_SKIPPED.set(0);
    game.tick_server_travel();
    assert_eq!(
        super::TRAVEL_SKIPPED.get(),
        0,
        "a portal state in a palette: the guest is looked at"
    );
}

/// An End gateway with no exit yet searches for one in the outer End, and the
/// player is put at the tentative destination (the gateway's direction x 1024,
/// y=75) while it searches: that spot may be empty void, so the jump holds the
/// player there and none of their falling moves is heard until the exit lands
/// them. Vanilla resolves the exit before the teleport, so the entity never
/// waits unheld in the void.
#[test]
#[ignore = "daily"]
fn a_gateway_jump_holds_the_player_until_its_exit_is_found() {
    use horizon_client::lan::guest::InboxItem;
    use horizon_protocol::packets::play::{self, Serverbound as S};

    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.dim = crate::game::Dim::End;
    // The hub's own dimension too (`server()` hosts the Overworld): packet
    // draining only hears guests placed in the hub's dimension, so without
    // this the End guest's packets would never be read at all.
    game.lan.as_mut().unwrap().hub.config.dimension = "minecraft:the_end".into();
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.dimension = "minecraft:the_end".into();
    });
    let len = 3f64.hypot(5.0);
    let want = [3.0 / len * 1024.0, 75.0, 5.0 / len * 1024.0];
    // The chunks the falling step below lands in are loaded, so normal
    // movement validation accepts the step itself.
    let (cx, cz) = ((want[0] as i32) >> 4, (want[2] as i32) >> 4);
    for x in cx - 2..=cx + 2 {
        for z in cz - 2..=cz + 2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    game.start_gateway_trip(CONN, [3, 64, 5]);
    game.tick_server_travel();
    assert!(game.on_server_trip(CONN), "the jump waits for its exit");
    assert!(
        landing(game.lan.as_ref().unwrap()),
        "the jump holds the player while the search waits"
    );
    let at = game.lan.as_ref().unwrap().hub.guests[0].position;
    assert!(
        (0..3).all(|k| (at[k] - want[k]).abs() < 1e-6),
        "the player waits at the tentative destination {want:?}, at {at:?}"
    );
    // A one-block falling step while held is not heard: the player cannot
    // fall out of the world from a spot with no ground under it yet. Accept
    // the jump's teleport first, so the move is not merely ignored as one
    // sent before the client accepted it.
    let step = [at[0], at[1] - 1.0, at[2]];
    let falling = |guest: &mut Guest| {
        guest.inbox.push_back(InboxItem::Packet(
            S::MovePlayerPos(play::MovePlayerPos {
                x: step[0],
                y: step[1],
                z: step[2],
                flags: 0,
            }),
            None,
        ));
    };
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.inbox.push_back(InboxItem::Packet(
            S::AcceptTeleportation(play::AcceptTeleportation {
                id: guest.teleport_counter,
                x: at[0],
                y: at[1],
                z: at[2],
                yaw: guest.yaw,
                pitch: guest.pitch,
            }),
            None,
        ));
        falling(guest);
    });
    drain_packets(&mut game);
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert!(
        guest.awaiting_teleport.is_none(),
        "the accept was processed: the hub is hearing this guest"
    );
    assert_eq!(
        guest.position, at,
        "the held player's move is ignored until the exit lands them"
    );
    // Control: the same step, unheld, is accepted — so the rejection above
    // is the hold, not speed validation or an unread inbox.
    game.server_trips.retain(|t| !t.is(CONN));
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.landing = false;
        guest.tp_held = false;
        guest.inbox.push_back(InboxItem::Packet(
            S::ClientTickEnd(horizon_protocol::packets::Empty),
            None,
        ));
        falling(guest);
    });
    drain_packets(&mut game);
    assert_eq!(
        game.lan.as_ref().unwrap().hub.guests[0].position,
        step,
        "unheld, the same falling step is accepted"
    );
}

#[test]
#[ignore = "daily"]
fn orphaned_landing_without_a_trip_is_released_on_the_next_travel_tick() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.landing = true;
        g.tp_held = false;
    });
    assert!(game.server_trips.is_empty());
    game.tick_server_travel();
    assert!(
        !landing(game.lan.as_ref().unwrap()),
        "an orphaned g.landing with no active server trip must be cleared"
    );
}

/// What a player does with their hands while a `tp` holds them for the chunks counts, as it does in vanilla,
/// which has no such wait: the client never says it again.
#[test]
#[ignore = "daily"]
fn a_held_player_lets_go_shoots_and_drops_as_a_standing_one_does() {
    use horizon_client::{items::ItemStack, lan::guest::InboxItem};
    use horizon_protocol::packets::play::{self, Serverbound as S};
    let action = |action| {
        S::PlayerAction(play::PlayerAction {
            action,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        })
    };
    let send = |game: &mut Game<'_>, packet: S| {
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::Packet(packet, None));
        });
        game.level_pass.packets_drained = false;
        game.tick_lan_packets();
    };
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.offhand = Some(ItemStack::new("minecraft:shield", 1));
        g.inventory[0] = Some(ItemStack::new("minecraft:bow", 1));
        g.inventory[1] = Some(ItemStack::new("minecraft:dirt", 1));
        g.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
        g.selected = 0;
        g.position = [FAR, 150.0, FAR];
    });
    game.hold_for_chunks(CONN, Vec3::new(FAR, 150.0, FAR));
    game.tick_server_travel();
    assert!(landing(game.lan.as_ref().unwrap()));

    // The shield, let go.
    game.as_guest(CONN, |g| g.using = Some((40, 3))).unwrap();
    send(&mut game, action(6));
    assert_eq!(game.as_guest(CONN, |g| g.using), Some(None));

    // A drawn bow shoots, a dropped stack falls: neither is lost where no chunk is yet.
    game.as_guest(CONN, |g| {
        g.use_duration = 72_000;
        g.using = Some((0, 40));
    })
    .unwrap();
    send(&mut game, action(6));
    assert_eq!(game.as_guest(CONN, |g| g.using), Some(None));
    send(
        &mut game,
        S::SetCarriedItem(play::SetCarriedItem { slot: 1 }),
    );
    send(&mut game, action(4));
    assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].inventory[1], None);
    let there = |game: &Game<'_>| (game.creatures.projectiles.len(), game.dropped.len());
    assert_eq!(there(&game), (1, 1));
    for _ in 0..5 {
        game.tick_server_travel();
        game.tick_projectiles_now().unwrap();
    }
    light(&mut game, (FAR as i32) >> 4);
    game.tick_server_travel();
    assert!(!landing(game.lan.as_ref().unwrap()));
    assert_eq!(there(&game), (1, 1));
}
