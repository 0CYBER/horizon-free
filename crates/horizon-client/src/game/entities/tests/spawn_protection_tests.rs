//! Spawn protection is the world spawn's, in the spawn's own dimension
//! (`DedicatedServer.isUnderSpawnProtection` compares `level.dimension()` with
//! `ServerLevel.getRespawnData()`, `LevelData.RespawnData`'s `GlobalPos`), and
//! it holds a player's attack off the decorations too
//! (`BlockAttachedEntity.skipAttackInteraction`,
//! `ArmorStand.skipAttackInteraction`: `!level.mayInteract(player, pos)`).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_client::motion::MotionWorld;
use horizon_core::position::{BlockPos, ChunkPos};
use horizon_core::random::RandomSource;
use horizon_protocol::packets::{
    configuration::ClientInformation,
    play::{self, Serverbound},
};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const CONN: u32 = 2;
const GUEST_UUID: u128 = 424;
/// The guest's entity id: clear of the decorations' (`summon_with_nbt` numbers
/// from one) and of `CONN`.
const GUEST_ENTITY: i32 = 700;
/// The world spawn, inside the radius of every decoration below.
const SPAWN: [i32; 3] = [8, 200, 8];
/// `spawn-protection` in server.properties: the radius the server holds a
/// non-operator back in.
const RADIUS: i32 = 16;

fn attack(id: i32) -> Serverbound {
    Serverbound::Attack(play::Attack { id })
}

/// A dedicated server with a stone floor, a wall along z = 7 and a creative
/// guest that `spawn-protection` holds back.
fn server<'a>(resources: &'a mut Option<Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    // `DedicatedServer.isUnderSpawnProtection` is the dedicated server's:
    // `server_game` is an integrated server, which never protects the spawn.
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    // The decorations hang on this wall.
    assert!(game.run_command("fill 5 200 7 11 201 7 stone"));
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "spawn-protection-test".into(), 2)
        },
        HubConfig {
            default_game_mode: 1,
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
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: CONN,
            uuid: GUEST_UUID,
            name: "SpawnGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        GUEST_ENTITY,
        [8.5, 200.0, 10.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    // A creative guest: one hit breaks a painting, a frame or a stand.
    guest.game_mode = 1;
    let host = game.lan.as_mut().unwrap();
    host.hub.guests.push(guest);
    // Someone else is an operator, so `PlayerList.getOps()` is not empty and
    // the radius holds; the guest is not one.
    host.hub.ops.insert(900, 4);
    host.hub.spawn_protection = RADIUS;
    game
}

/// Lands the guest on the block at `pos` from the guest's own turn, as
/// `guest_server_tick`'s moves do (`checkFallDamage` -> `Block.fallOn`).
/// The level random is seeded so the turtle egg's roll breaks it wherever
/// the landing is allowed (level seed 0 first draws 0 for the egg, as
/// `a_mob_landing_on_turtle_eggs_rolls_the_level_random` pins); the
/// farmland roll (`nextFloat < 2.0 - 0.5`) tramples at any draw.
fn land_as_guest(game: &mut Game<'_>, pos: [i32; 3]) {
    game.as_guest(CONN, |game| {
        game.world.random.set_seed(0);
        let state = game.world.block(pos[0], pos[1], pos[2]);
        let player = game.player.as_mut().expect("the guest's body");
        let mut w = MotionWorld {
            entities: &[],
            player,
            scene: &mut game.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
            tag_items: Some(game.res.items()),
            loop_context: &game.loop_context,
            damage_hooks: &game.damage_hooks,
            block_registries: Some(&game.pack.block_registries),
        };
        horizon_world::fall_damage::FallDamageWorld::fall_on(
            &mut w,
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            2.0,
        )
        .expect("the landing runs");
    })
    .expect("the guest joins");
}

/// Puts the guest at `at` and has it punch entity `id`.
fn punch(game: &mut Game<'_>, at: [f64; 3], id: i32) {
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.position = at;
        guest.previous_position = at;
    });
    game.lan_guest_packet(CONN, attack(id));
}

/// `/setworldspawn` stores `RespawnData.of(level.dimension(), pos, yaw, pitch)`
/// with the block, and `DedicatedServer.isUnderSpawnProtection` compares the
/// level it is asked about with that dimension: a spawn set in the Nether
/// protects the Nether's blocks at those coordinates, not the Overworld's.
#[test]
#[ignore = "daily"]
fn the_protected_area_follows_the_world_spawns_dimension() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("setworldspawn 8 200 8"));
    assert!(
        game.spawn_protects(RADIUS, "minecraft:overworld", SPAWN),
        "the Overworld block at the spawn is protected"
    );
    assert!(
        !game.spawn_protects(RADIUS, "minecraft:the_nether", SPAWN),
        "an Overworld spawn protects nothing in the Nether"
    );
    // The spawn moved into the Nether: `RespawnData` carries the dimension,
    // so the same coordinates are protected there and nowhere else.
    assert!(
        game.run_command("execute in minecraft:the_nether run setworldspawn 8 200 8"),
        "setworldspawn runs in the Nether"
    );
    assert!(
        game.spawn_protects(RADIUS, "minecraft:the_nether", SPAWN),
        "a Nether spawn protects the Nether"
    );
    assert!(
        !game.spawn_protects(RADIUS, "minecraft:overworld", SPAWN),
        "and no longer the Overworld's block at those coordinates"
    );
    // `spawn.dimension` is in level.dat (`GlobalPos.MAP_CODEC`): the level
    // that comes back from the file protects the Nether too.
    let dir = std::env::temp_dir().join(format!("horizon-spawn-dimension-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    game.level.write(&dir).unwrap();
    game.level = crate::save::Level::read(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        game.spawn_protects(RADIUS, "minecraft:the_nether", SPAWN),
        "the saved spawn keeps its dimension"
    );
    assert!(
        !game.spawn_protects(RADIUS, "minecraft:overworld", SPAWN),
        "and the Overworld has none at those coordinates"
    );
}

/// A painting, an item frame and an armour stand inside the spawn protection
/// radius survive a guest's punch, and go when the radius is off: the
/// decorations ask `mayInteract` first.
#[test]
#[ignore = "daily"]
fn a_guest_cannot_knock_a_decoration_off_inside_spawn_protection() {
    let mut resources = None;
    let mut game = server(&mut resources);
    game.level.world_spawn = Some(SPAWN);
    assert!(
        game.summon_with_nbt(
            "minecraft:painting",
            [6.5, 200.5, 8.5],
            "{variant:\"minecraft:kebab\",facing:0b}",
        )
        .unwrap()
        .is_some(),
        "the painting joins"
    );
    assert!(
        game.summon_with_nbt("minecraft:item_frame", [8.5, 200.5, 8.5], "{Facing:3b}")
            .unwrap()
            .is_some(),
        "the frame joins"
    );
    assert!(
        game.summon_with_nbt("minecraft:armor_stand", [10.5, 200.0, 9.5], "{}")
            .unwrap()
            .is_some(),
        "the stand joins"
    );
    let punches = [
        // Where the guest stands to punch the painting, the frame and the
        // stand: two blocks from each.
        ([6.5, 200.0, 10.5], game.paintings[0].id as i32),
        ([8.5, 200.0, 10.5], game.item_frames[0].id as i32),
        ([10.5, 200.0, 11.5], game.armor_stands[0].id as i32),
    ];

    // Inside the radius: `mayInteract` refuses the hit, so nothing is knocked
    // off and nothing drops.
    for (at, id) in punches {
        punch(&mut game, at, id);
    }
    assert_eq!(game.paintings.len(), 1, "the painting stays on the wall");
    assert_eq!(game.item_frames.len(), 1, "the frame stays on the wall");
    assert_eq!(game.armor_stands.len(), 1, "the stand stays put");
    assert!(game.dropped.is_empty(), "nothing was knocked off");

    // `spawn-protection=0`: the same punches knock all three off.
    game.lan.as_mut().unwrap().hub.spawn_protection = 0;
    for (at, id) in punches {
        punch(&mut game, at, id);
    }
    assert!(game.paintings.is_empty(), "the painting breaks unprotected");
    assert!(game.item_frames.is_empty(), "the frame breaks unprotected");
    assert!(
        game.armor_stands.is_empty(),
        "the creative guest breaks the stand unprotected"
    );
}

/// A cushion refuses a guest's punch where vanilla does (#20792):
/// `BlockAttachedEntity.skipAttackInteraction` skips the attack where
/// `mayInteract` refuses (spawn protection, the world border), whoever punches,
/// and `BlockAttachedEntity.hurtServer` refuses one saved `Invulnerable`
/// (`isInvulnerableToBase`) unless the attacker is in creative
/// (`isCreativePlayer`).
#[test]
#[ignore = "daily"]
fn a_cushion_refuses_a_punch_under_spawn_protection_past_the_border_or_invulnerable() {
    let mut resources = None;
    let mut game = server(&mut resources);
    game.level.world_spawn = Some(SPAWN);
    let set_mode = |game: &mut Game<'_>, mode: i32| {
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.game_mode = mode;
        });
    };
    let at = [8.5, 200.0, 10.5];
    let from = [8.5, 200.0, 12.5];
    let summon = |game: &mut Game<'_>, nbt: &str| {
        assert!(
            game.summon_with_nbt("minecraft:cushion", at, nbt)
                .unwrap()
                .is_some(),
            "the cushion {nbt} joins"
        );
        game.cushions[0].id as i32
    };

    // Inside the spawn protection radius the creative guest's punch is skipped.
    let id = summon(&mut game, "{}");
    punch(&mut game, from, id);
    assert_eq!(game.cushions.len(), 1, "the protected cushion stays");
    game.lan.as_mut().unwrap().hub.spawn_protection = 0;
    punch(&mut game, from, id);
    assert!(game.cushions.is_empty(), "it breaks unprotected");

    // Saved `Invulnerable`: a survival punch leaves it, a creative one breaks it.
    let id = summon(&mut game, "{Invulnerable:1b}");
    set_mode(&mut game, 0);
    punch(&mut game, from, id);
    assert_eq!(
        game.cushions.len(),
        1,
        "a survival punch leaves the invulnerable cushion"
    );
    assert!(game.dropped.is_empty(), "and drops nothing");
    set_mode(&mut game, 1);
    punch(&mut game, from, id);
    assert!(game.cushions.is_empty(), "a creative punch breaks it");

    // Outside the border, as `/worldborder center 1000 1000` and
    // `/worldborder set 100` leave the cushion: even creative may not touch it.
    let id = summon(&mut game, "{}");
    let (centre, size) = (game.border.center(), game.border.size());
    game.border.set_center([1000.0, 1000.0]);
    game.border.set_size(100.0);
    punch(&mut game, from, id);
    assert_eq!(game.cushions.len(), 1, "the cushion past the border stays");
    game.border.set_center(centre);
    game.border.set_size(size);
    punch(&mut game, from, id);
    assert!(game.cushions.is_empty(), "inside the border it breaks");
}

/// `FarmlandBlock.fallOn` and `TurtleEggBlock.canDestroyEgg` hold a player
/// back inside spawn protection (`DedicatedServer.isUnderSpawnProtection`:
/// a non-operator on a dedicated server, inside the radius in the spawn's
/// dimension) and let an operator, and anyone outside, land as usual. A
/// mob landing in the same square is never held back: its gate is mob
/// griefing, not spawn protection.
#[test]
#[ignore = "daily"]
fn a_guest_landing_inside_spawn_protection_neither_tramples_farmland_nor_breaks_turtle_eggs() {
    let mut resources = None;
    let mut game = server(&mut resources);
    game.level.world_spawn = Some(SPAWN);
    let registry = &game.pack.assets.registry;
    let farmland = registry.default_state("minecraft:farmland").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    let egg = registry.default_state("minecraft:turtle_egg").unwrap();
    let farm_at = [8, 200, 8];
    let egg_at = [9, 200, 8];
    let place = |game: &mut Game<'_>| {
        game.world
            .set(farm_at[0], farm_at[1], farm_at[2], farmland)
            .unwrap();
        game.world
            .set(egg_at[0], egg_at[1], egg_at[2], egg)
            .unwrap();
    };
    let block = |game: &Game<'_>, at: [i32; 3]| game.world.block(at[0], at[1], at[2]);

    // The non-operator guest inside the radius (`server`'s guest, with
    // another operator holding the radius on): neither landing changes
    // its block.
    place(&mut game);
    land_as_guest(&mut game, farm_at);
    assert_eq!(
        block(&game, farm_at),
        farmland,
        "the farmland is not trampled"
    );
    land_as_guest(&mut game, egg_at);
    assert_eq!(block(&game, egg_at), egg, "no egg breaks");

    // The same guest as an operator: `isUnderSpawnProtection` exempts ops,
    // so both landings take effect.
    game.lan.as_mut().unwrap().hub.ops.insert(GUEST_UUID, 4);
    land_as_guest(&mut game, farm_at);
    assert_eq!(block(&game, farm_at), dirt, "the operator tramples");
    land_as_guest(&mut game, egg_at);
    assert_ne!(block(&game, egg_at), egg, "the operator breaks an egg");
    game.lan.as_mut().unwrap().hub.ops.remove(&GUEST_UUID);

    // The spawn moved away: the same blocks are outside the square, and
    // the non-operator's landings take effect again.
    place(&mut game);
    game.level.world_spawn = Some([100, 200, 100]);
    land_as_guest(&mut game, farm_at);
    assert_eq!(
        block(&game, farm_at),
        dirt,
        "outside, the farmland tramples"
    );
    land_as_guest(&mut game, egg_at);
    assert_ne!(block(&game, egg_at), egg, "outside, an egg breaks");
    game.level.world_spawn = Some(SPAWN);

    // A mob dropped onto farmland in the square tramples it: spawn
    // protection gates players only.
    for x in 5..=12 {
        for z in 8..=12 {
            game.world.set(x, 200, z, farmland).unwrap();
        }
    }
    assert!(
        game.summon_with_nbt("minecraft:pig", [8.5, 210.0, 9.5], "{}")
            .unwrap()
            .is_some(),
        "the pig joins"
    );
    let mut trampled = false;
    for _ in 0..80 {
        game.tick_mobs().unwrap();
        trampled = (5..=12).any(|x| (8..=12).any(|z| block(&game, [x, 200, z]) == dirt));
        if trampled {
            break;
        }
    }
    assert!(
        trampled,
        "the pig tramples farmland inside the spawn square"
    );
}
