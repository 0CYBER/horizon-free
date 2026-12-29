//! `handlePlayerPositionChange` and block entity ticks update the guest's fall.
use super::guest;
use crate::game::Game;
use horizon_client::lan::guest::InboxItem;
use horizon_client::{
    advancements::Tree,
    chunk::Chunk,
    lan::{NetConfig, hub::HubConfig},
};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::{Empty, play, play::Serverbound as S};
use std::sync::Arc;

const NAME: &str = "GuestBodyTest";
/// `fall_from_height` with no condition, then with a fall of at most 1 block, and of 5.
const CRITERIA: [&str; 3] = ["any", "short", "five"];

/// A server with one survival guest in the air at 12.5 110 12.5, over a stone floor at y 99.
fn scene(resources: &mut Option<Arc<crate::game::Resources>>, with_advancements: bool) -> Game<'_> {
    let mut g = crate::game::game_tests::tests::server_game(resources);
    g.build_registries();
    g.set_allow_commands(true);
    if with_advancements {
        install_fall_advancements(&mut g);
        // `/advancement` finds only what the registries list.
        g.build_registries();
    }
    let stone = g.pack.assets.registry.default_state("minecraft:stone");
    let mut chunk = Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 99, z, stone.unwrap().0);
        }
    }
    g.world.chunks.insert((0, 0), Arc::new(chunk));
    g.block_ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    assert!(g.run_command("forceload add 0 0"));
    assert!(g.run_command("tick freeze"));
    g.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, "guest-fall-reset".into(), 2)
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
    let mut guest = guest(1);
    guest.position = [12.5, 110.0, 12.5];
    guest.placed = true;
    guest.loaded = true;
    guest.dimension = "minecraft:overworld".into();
    guest.game_mode = 0;
    guest.on_ground = false;
    guest.load_timeout = 0;
    g.lan.as_mut().unwrap().hub.guests.push(guest);
    g.sync_tick_chunks();
    g.ticked_entities_through = g.next_entity;
    g
}

fn install_fall_advancements(g: &mut Game<'_>) {
    let scratch = std::env::current_dir().unwrap().join("guest-fall-reset");
    assert!(!scratch.exists());
    let folder = scratch.join("data/fall/advancement");
    std::fs::create_dir_all(&folder).unwrap();
    g.world_root = scratch.clone();
    for (name, distance) in CRITERIA.into_iter().zip([
        serde_json::Value::Null,
        serde_json::json!({"max": 1.0}),
        serde_json::json!({"min": 4.9, "max": 5.1}),
    ]) {
        let mut criterion = serde_json::json!({"trigger": "minecraft:fall_from_height"});
        if !distance.is_null() {
            criterion["conditions"] = serde_json::json!({"distance": {"y": distance}});
        }
        let advancement = serde_json::json!({"criteria": {name: criterion}});
        std::fs::write(folder.join(format!("{name}.json")), advancement.to_string()).unwrap();
    }
    g.adv.tree = Arc::new(Tree::load(&scratch.join("data")));
    assert_eq!(g.adv.tree.list.len(), CRITERIA.len());
}

/// Moves as sent by a client, one per client tick.
fn queue_moves(g: &mut Game<'_>, x: f64, heights: &[f64]) {
    g.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest
            .inbox
            .push_back(InboxItem::Packet(S::ClientTickEnd(Empty), None));
        for &y in heights {
            let to = play::MovePlayerPos {
                x,
                y,
                z: 12.5,
                flags: 0,
            };
            guest
                .inbox
                .push_back(InboxItem::Packet(S::MovePlayerPos(to), None));
            guest
                .inbox
                .push_back(InboxItem::Packet(S::ClientTickEnd(Empty), None));
        }
    });
}

fn tick_with_moves(g: &mut Game<'_>, heights: &[f64]) {
    queue_moves(g, 12.5, heights);
    g.tick_lan_packets();
    let guest = &g.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.moves.len(), heights.len(), "every move is accepted");
    assert_eq!(guest.position[1], *heights.last().unwrap());
    g.tick_lan(false);
}

/// The guest's fall distance, where its tracked fall began, and which criteria it has.
fn fall(g: &Game<'_>) -> (f64, Option<[f64; 3]>, [bool; 3]) {
    let host = g.lan.as_ref().unwrap();
    let guest = &host.hub.guests[0];
    let done = CRITERIA.map(|name| {
        let i = g.adv.tree.find_id(&format!("fall:{name}")).unwrap();
        guest.advancements.done(&g.adv.tree.list[i])
    });
    (
        guest.motion.as_ref().unwrap().fall_distance,
        host.play.get(&1).unwrap().marks.fall,
        done,
    )
}

#[test]
#[ignore = "daily"]
fn a_guest_move_that_goes_up_ends_its_fall() {
    let mut resources = None;
    let mut g = scene(&mut resources, true);
    // One block down: a fall of 1, tracked from where the tick left the guest.
    tick_with_moves(&mut g, &[109.0]);
    assert_eq!(fall(&g), (1.0, Some([12.5, 109.0, 12.5]), [false; 3]));
    // Half a block up: no fall left, and the fall of half a block is awarded.
    tick_with_moves(&mut g, &[109.5]);
    assert_eq!(fall(&g), (0.0, None, [true, true, false]));

    for name in ["any", "short"] {
        assert!(g.run_command(&format!("advancement revoke {NAME} only fall:{name}")));
    }
    tick_with_moves(&mut g, &[108.5]);
    assert_eq!(fall(&g), (1.0, Some([12.5, 108.5, 12.5]), [false; 3]));
    // Three moves in one server tick: down to 104, up to 104.5, down to 103.5. The move up
    // ends the fall where it is, 4 blocks below its start, not at the tick's end, 5 below.
    // The last move starts a new fall of 1.
    tick_with_moves(&mut g, &[104.0, 104.5, 103.5]);
    assert_eq!(
        fall(&g),
        (1.0, Some([12.5, 103.5, 12.5]), [true, false, false])
    );

    // A player that dies later in the tick was alive at its move up, so the fall still counts:
    // half a heart left, and a block at its head to suffocate in once it has moved.
    assert!(g.run_command(&format!("advancement revoke {NAME} only fall:any")));
    assert!(g.run_command("gamerule natural_health_regeneration false"));
    let health = g.lan.as_ref().unwrap().hub.guests[0].health;
    assert!(g.run_command(&format!("damage {NAME} {} minecraft:generic", health - 0.5)));
    // The damage clock runs out, so the next damage counts.
    for _ in 0..20 {
        g.tick_lan(false);
    }
    assert!(g.run_command("setblock 12 105 12 minecraft:stone"));
    tick_with_moves(&mut g, &[104.0]);
    let guest = &g.lan.as_ref().unwrap().hub.guests[0];
    assert!(
        guest.health <= 0.0,
        "the guest suffocated: {}",
        guest.health
    );
    // Half a block up from where the last fall began: any fall, and a short one.
    assert_eq!(fall(&g).2, [true, true, false]);
}

#[test]
#[ignore = "daily"]
fn a_geyser_caps_only_the_slow_fall_of_a_guest_in_its_column() {
    let mut resources = None;
    let mut trace = |sulfur: &str| {
        let mut g = scene(&mut resources, false);
        // Lava beneath the sulfur; four glass sides contain one water source.
        // The active column spans y=102 through y<108.
        for command in [
            "setblock 12 100 12 minecraft:lava",
            "setblock 11 102 12 minecraft:glass",
            "setblock 13 102 12 minecraft:glass",
            "setblock 12 102 11 minecraft:glass",
            "setblock 12 102 13 minecraft:glass",
            "setblock 12 102 12 minecraft:water",
        ] {
            assert!(g.run_command(command), "{command}");
        }
        assert!(g.run_command(&format!("setblock 12 101 12 {sulfur}")));
        [
            (12.5, 109.25),
            (12.5, 108.0), // touches the top without overlapping
            (12.5, 107.5), // exactly -0.5 is still too fast
            (12.5, 107.25),
            (12.5, 107.0),  // no upward packet is needed
            (10.5, 106.75), // outside the column at the same height
            (10.5, 106.0),
        ]
        .map(|(x, y)| {
            queue_moves(&mut g, x, &[y]);
            assert!(g.run_command("tick step 1"));
            g.tick_server(false).unwrap();
            let guest = &g.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(
                guest.position,
                [x, y, 12.5],
                "the server accepted this move"
            );
            let body = guest.motion.as_ref().unwrap();
            (body.fall_distance, body.velocity)
        })
    };
    let active = trace("minecraft:potent_sulfur[potent_sulfur_state=continuous]");
    let no_geyser = trace("minecraft:smooth_stone");
    assert_eq!(
        active.map(|(fall, _)| fall),
        [0.75, 2.0, 2.5, 1.0, 1.0, 1.25, 2.0]
    );
    assert_eq!(
        no_geyser.map(|(fall, _)| fall),
        [0.75, 2.0, 2.5, 2.75, 3.0, 3.25, 4.0]
    );
    assert_eq!(
        active.map(|(_, velocity)| velocity),
        no_geyser.map(|(_, velocity)| velocity),
        "the server does not add a launch impulse"
    );
}

/// A move that ends on the ground.
fn queue_landing(g: &mut Game<'_>, x: f64, y: f64) {
    g.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        let to = play::MovePlayerPos {
            x,
            y,
            z: 12.5,
            flags: 1,
        };
        guest
            .inbox
            .push_back(InboxItem::Packet(S::MovePlayerPos(to), None));
        guest
            .inbox
            .push_back(InboxItem::Packet(S::ClientTickEnd(Empty), None));
    });
}

/// The guest lands on the floor at x 10.5; the server's body tick has yet to run.
fn accept_slanted_landing(g: &mut Game<'_>) {
    queue_landing(g, 10.5, 100.0);
    g.tick_lan_packets();
    let guest = &g.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.position, [10.5, 100.0, 12.5], "the move is accepted");
}

/// `ServerPlayer.fallDamageResettingHack` (26.4.1) sweeps each downward move a client sends: the
/// guest falls 6 blocks, then 4 more on a slant through one cell in the air, and lands on dry
/// stone two blocks further on. Nothing there: floor(10 - 3) = 7 damage. The shallowest flowing
/// water zeroes the whole fall. A ladder (`#fall_damage_resetting`) forgets the first 6 blocks
/// before the last 4 are added: floor(4 - 3) = 1.
#[test]
#[ignore = "daily"]
fn a_guest_that_crosses_water_and_lands_dry_in_one_move_is_not_hurt() {
    let mut resources = None;
    let mut land = |cell: &str| {
        let mut g = scene(&mut resources, false);
        assert!(g.run_command("gamerule natural_health_regeneration false"));
        assert!(g.run_command(&format!("setblock 11 102 12 {cell}")) || cell == "minecraft:air");
        tick_with_moves(&mut g, &[104.0]);
        assert_eq!(
            g.lan.as_ref().unwrap().hub.guests[0]
                .motion
                .as_ref()
                .unwrap()
                .fall_distance,
            6.0
        );
        accept_slanted_landing(&mut g);
        g.tick_lan(false);
        g.lan.as_ref().unwrap().hub.guests[0].health
    };
    assert_eq!(land("minecraft:air"), 13.0);
    assert_eq!(land("minecraft:water[level=7]"), 20.0);
    assert_eq!(land("minecraft:ladder"), 19.0);
}

/// Vanilla checks a fall as the move arrives, so a teleport later in the same tick can't change
/// it: a dry landing after 10 blocks costs floor(10 - 3) = 7, though the same move ending at the
/// teleport's destination would have crossed water.
#[test]
#[ignore = "daily"]
fn a_teleport_beside_water_after_a_dry_landing_keeps_the_fall_damage() {
    let mut resources = None;
    let mut g = scene(&mut resources, false);
    assert!(g.run_command("gamerule natural_health_regeneration false"));
    assert!(g.run_command("setblock 5 102 5 minecraft:water[level=7]"));
    tick_with_moves(&mut g, &[104.0]);
    accept_slanted_landing(&mut g);
    // What `/tp` ends in once the chunks around are lit, which this scene's never are.
    let hub = &mut g.lan.as_mut().unwrap().hub;
    hub.teleport_command(0, [4.5, 100.0, 5.5], [false; 3]);
    let guest = &hub.guests[0];
    assert_eq!(guest.position, [4.5, 100.0, 5.5]);
    assert_eq!(guest.moves.len(), 1, "the landing still waits for its tick");
    g.tick_lan(false);
    assert_eq!(g.lan.as_ref().unwrap().hub.guests[0].health, 13.0);
}

/// Vanilla checks a landing as the move arrives and calls `ServerPlayer.onExplosionHit` when the
/// charge ticks after it: a wind charge that bursts on a player who has just landed spares them the
/// fall from the launch, 8 blocks back to where it burst, but not the landing before it. That one
/// is 1.2 blocks, the end of a jump, or 10: floor(10 - 3) = 7. A burst just above the ground does
/// so too when the landing and the rise after it come in one tick. A breeze's charge that bursts
/// after it ends the grace, so the next step on the ground forgets the launch: floor(8 - 3) = 5.
#[test]
#[ignore = "daily"]
fn a_wind_charge_bursting_at_a_landing_spares_only_the_next_fall() {
    let mut resources = None;
    let mut land = |way_down: &[f64], bursts_first: bool, then_breeze: bool| {
        let mut g = scene(&mut resources, false);
        assert!(g.run_command("gamerule natural_health_regeneration false"));
        tick_with_moves(&mut g, way_down);
        let burst = |g: &mut Game<'_>, breeze: bool| {
            let [x, _, z] = g.lan.as_ref().unwrap().hub.guests[0].position;
            let charge = crate::game::wind::Source::charge(breeze, false);
            g.wind_burst([x, 100.0, z], 1.2, 1.22, charge).unwrap();
        };
        if bursts_first {
            burst(&mut g, false);
            queue_landing(&mut g, 10.5, 100.0);
            queue_moves(&mut g, 10.5, &[101.0]);
            g.tick_lan_packets();
            let guest = &g.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.moves.len(), 2, "both moves come in one tick");
        } else {
            accept_slanted_landing(&mut g);
            burst(&mut g, false);
        }
        if then_breeze {
            burst(&mut g, true);
        }
        g.tick_lan(false);
        let landed = g.lan.as_ref().unwrap().hub.guests[0].health;
        // A step on the ground, the launch, and the fall.
        accept_slanted_landing(&mut g);
        g.tick_lan(false);
        tick_with_moves(&mut g, &[108.0]);
        accept_slanted_landing(&mut g);
        g.tick_lan(false);
        [landed, g.lan.as_ref().unwrap().hub.guests[0].health]
    };
    assert_eq!(land(&[105.0, 101.0, 101.2], false, false), [20.0, 20.0]);
    assert_eq!(land(&[104.0], false, false), [13.0, 13.0]);
    assert_eq!(land(&[105.0, 101.0, 101.2, 100.1], true, false), [20.0; 2]);
    assert_eq!(land(&[105.0, 101.0, 101.2], false, true), [20.0, 15.0]);
}

/// `FarmlandBlock.fallOn` tramples the field under a landing, and `Block.pushEntitiesUp` lifts the
/// player onto the full block of dirt: the server puts them there.
#[test]
#[ignore = "daily"]
fn a_guest_that_tramples_a_field_stands_on_the_dirt() {
    let mut resources = None;
    let mut g = scene(&mut resources, false);
    assert!(g.run_command("setblock 12 99 12 minecraft:farmland"));
    tick_with_moves(&mut g, &[104.0]);
    queue_landing(&mut g, 12.5, 99.9375);
    g.tick_lan_packets();
    g.tick_lan(false);
    assert!(g.run_command("execute if block 12 99 12 minecraft:dirt"));
    let guest = &g.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.position, [12.5, 100.0, 12.5]);
}

/// `FarmlandBlock.fallOn` pushes the player up onto dirt before a later teleport sets their
/// absolute position. The field at the destination gets neither the fall nor the lift.
#[test]
#[ignore = "daily"]
fn a_teleport_after_trampling_farmland_leaves_the_lift_at_the_landing() {
    let mut resources = None;
    let mut g = scene(&mut resources, false);
    assert!(g.run_command("setblock 12 99 12 minecraft:farmland"));
    assert!(g.run_command("setblock 4 99 5 minecraft:farmland"));
    tick_with_moves(&mut g, &[104.0]);
    queue_landing(&mut g, 12.5, 99.9375);
    g.tick_lan_packets();
    let hub = &mut g.lan.as_mut().unwrap().hub;
    assert_eq!(hub.guests[0].position, [12.5, 99.9375, 12.5]);
    let destination = [4.5, 99.9375, 5.5];
    hub.teleport_command(0, destination, [false; 3]);
    g.tick_lan(false);
    assert!(g.run_command("execute if block 12 99 12 minecraft:dirt"));
    assert!(g.run_command("execute if block 4 99 5 minecraft:farmland"));
    assert_eq!(g.lan.as_ref().unwrap().hub.guests[0].position, destination);
}

/// `TurtleEggBlock.fallOn` runs at packet handling. The body's later `stepOn` runs on the
/// block supporting the player after `TeleportCommand.performTeleport`.
#[test]
#[ignore = "daily"]
fn a_guest_lands_on_one_clutch_of_eggs_and_steps_on_another_after_teleporting() {
    use horizon_core::random::RandomSource;

    let mut resources = None;
    let mut g = scene(&mut resources, false);
    assert!(g.run_command("setblock 12 100 12 minecraft:turtle_egg[eggs=2]"));
    assert!(g.run_command("setblock 4 100 5 minecraft:turtle_egg[eggs=2]"));
    tick_with_moves(&mut g, &[104.0]);
    queue_landing(&mut g, 12.5, 100.4375);
    g.tick_lan_packets();
    let hub = &mut g.lan.as_mut().unwrap().hub;
    assert_eq!(hub.guests[0].position, [12.5, 100.4375, 12.5]);
    hub.teleport_command(0, [4.5, 100.4375, 5.5], [false; 3]);
    // Java Random(3075) gives nextInt(3) = 0, the pitch draw, then nextInt(100) = 0.
    g.world.random.set_seed(3075);
    g.guest_server_tick(1);
    assert!(g.run_command("execute if block 12 100 12 minecraft:turtle_egg[eggs=1]"));
    assert!(g.run_command("execute if block 4 100 5 minecraft:turtle_egg[eggs=1]"));
}

/// Only the last four blocks of a ten-block fall are queued. Neither the water a player
/// teleports into nor a cobweb above the destination can cushion the earlier landing.
#[test]
#[ignore = "daily"]
fn a_teleport_cannot_cushion_a_landing_on_farmland() {
    let mut resources = None;
    for (y, block) in [(100, "water"), (102, "cobweb")] {
        let mut g = scene(&mut resources, false);
        assert!(g.run_command("gamerule natural_health_regeneration false"));
        assert!(g.run_command("setblock 12 99 12 minecraft:farmland"));
        assert!(g.run_command(&format!("setblock 4 {y} 5 minecraft:{block}")));
        tick_with_moves(&mut g, &[104.0]);
        queue_landing(&mut g, 12.5, 99.9375);
        g.tick_lan_packets();
        let hub = &mut g.lan.as_mut().unwrap().hub;
        assert_eq!(hub.guests[0].position, [12.5, 99.9375, 12.5]);
        hub.teleport_command(0, [4.5, 100.0, 5.5], [false; 3]);
        g.tick_lan(false);
        assert!(
            g.run_command("execute if block 12 99 12 minecraft:dirt"),
            "{block}"
        );
        assert_eq!(
            g.lan.as_ref().unwrap().hub.guests[0].health,
            13.0,
            "{block}"
        );
    }
}
