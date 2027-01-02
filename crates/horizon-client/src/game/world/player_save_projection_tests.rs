use super::*;
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig, playerdata},
    motion::PlayerMotion,
};
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn say(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

fn check(tag: &Tag, grace: i32, particles: bool, phase: &str, failures: &mut Vec<String>) {
    let expected = [
        (
            "Brain",
            Tag::compound([("memories", Tag::Compound(Default::default()))]),
        ),
        ("current_impulse_context_reset_grace_time", Tag::Int(grace)),
        (
            "spawn_extra_particles_on_fall",
            Tag::Byte(i8::from(particles)),
        ),
    ];
    for (key, value) in expected {
        if tag.get(key) != Some(&value) {
            failures.push(format!(
                "{phase}: {key}: {:?}, expected {value:?}",
                tag.get(key)
            ));
        }
    }
}

fn raw(marker: &str, grace: i32, particles: bool) -> Tag {
    Tag::compound([
        ("h157_marker", Tag::String(marker.into())),
        ("current_impulse_context_reset_grace_time", Tag::Int(grace)),
        (
            "spawn_extra_particles_on_fall",
            Tag::Byte(i8::from(particles)),
        ),
    ])
}

#[test]
#[ignore = "daily"]
fn actual_player_save_tracks_mutable_body_and_keeps_guest_context() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world_root = std::env::current_dir().unwrap().join("h157-owner");
        std::fs::create_dir_all(&game.world_root).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let mut owner = PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5)).unwrap();
        // As `spawn_player` does: a body with a real entity id (0 is never resident), bound in
        // the level, so the command paths (`/data get entity @s`) find it.
        owner.entity_id = 1;
        game.player = Some(owner);
        game.bind_local_player_residency();
        game.build_registries();
        game.set_allow_commands(true);
        game.set_mode_id(1);
        let owner_uuid = game.level.ensure_player_uuid();
        assert!(game.run_command("tick freeze"));
        assert!(game.clock.frozen());
        let clock = game.world.game_time;
        let mut failures = Vec::new();
        let initial = game.player_nbt().expect("actual owner getter");
        // `ServerPlayer.addAdditionalSaveData` always stores the tracker (#16696): the owner's own
        // getter loads it. From here on nothing (guest context, writer, store) may touch it.
        assert!(
            initial.get("warden_spawn_tracker").is_some(),
            "the owner's getter stores its tracker"
        );
        assert!(
            game.sculk.tracker_loaded,
            "the owner's getter loaded its tracker"
        );
        let tracker = (game.sculk.tracker, game.sculk.tracker_loaded);
        assert_eq!(
            initial.get("UUID"),
            Some(&Tag::IntArray(owner_uuid.to_vec()))
        );
        assert_eq!(initial.get("Health"), Some(&Tag::Float(20.0_f32.to_bits())));
        assert_eq!(initial.get("playerGameType"), Some(&Tag::Int(1)));
        check(&initial, 0, false, "new owner", &mut failures);
        game.level.player_extra = Some(raw("owner", 99, false));
        {
            let body = game.player.as_mut().unwrap();
            body.impulse.apply_grace_time(37);
            body.spawn_extra_particles_on_fall = true;
            assert_eq!(body.impulse.reset_grace_time, 37);
            assert!(body.spawn_extra_particles_on_fall);
        }
        let live = game.player_nbt().unwrap();
        check(&live, 37, true, "live nondefault beats raw", &mut failures);
        check(
            &game.level.player_tag(),
            37,
            true,
            "actual saved writer",
            &mut failures,
        );
        // The host's own sleep rides the same save projection.
        game.sleeping = Some([8, 200, 8]);
        assert_eq!(
            game.player_nbt().unwrap().get("sleeping_pos"),
            Some(&Tag::IntArray(vec![8, 200, 8]))
        );
        game.sleeping = None;
        assert_eq!(game.player_nbt().unwrap().get("sleeping_pos"), None);
        // LivingEntity.addAdditionalSaveData writes FallFlying from the
        // live glide flag, so a gliding player reads 1b in `/data get`
        // and `nbt=` selectors, and 0b again once the glide ends.
        game.player.as_mut().unwrap().fall_flying = true;
        assert_eq!(
            game.player_nbt().unwrap().get("FallFlying"),
            Some(&Tag::Byte(1))
        );
        // The same read through the command paths players use.
        let (ok, said) = say(game, "data get entity @s FallFlying");
        assert!(ok && said.ends_with(": 1b"), "gliding /data get: {said}");
        assert!(game.run_command("execute if entity @s[nbt={FallFlying:1b}]"));
        assert!(!game.run_command("execute if entity @s[nbt={FallFlying:0b}]"));
        game.player.as_mut().unwrap().fall_flying = false;
        assert_eq!(
            game.player_nbt().unwrap().get("FallFlying"),
            Some(&Tag::Byte(0))
        );
        let (ok, said) = say(game, "data get entity @s FallFlying");
        assert!(ok && said.ends_with(": 0b"), "landed /data get: {said}");
        assert!(game.run_command("execute if entity @s[nbt={FallFlying:0b}]"));
        assert!(!game.run_command("execute if entity @s[nbt={FallFlying:1b}]"));
        // Entity.saveWithoutId writes NoGravity only while set, so a mod-set
        // no-gravity flag reads 1b in `/data get` and `nbt=` selectors, and
        // vanishes again once the flag clears (rdbtCVS on #22266).
        game.player.as_mut().unwrap().no_gravity = true;
        assert_eq!(
            game.player_nbt().unwrap().get("NoGravity"),
            Some(&Tag::Byte(1))
        );
        let (ok, said) = say(game, "data get entity @s NoGravity");
        assert!(ok && said.ends_with(": 1b"), "floating /data get: {said}");
        assert!(game.run_command("execute if entity @s[nbt={NoGravity:1b}]"));
        assert!(!game.run_command("execute if entity @s[nbt={NoGravity:0b}]"));
        game.player.as_mut().unwrap().no_gravity = false;
        assert_eq!(game.player_nbt().unwrap().get("NoGravity"), None);
        let (ok, said) = say(game, "data get entity @s NoGravity");
        assert!(!ok && !said.contains("1b"), "landed /data get: {said}");
        assert!(!game.run_command("execute if entity @s[nbt={NoGravity:0b}]"));
        assert!(!game.run_command("execute if entity @s[nbt={NoGravity:1b}]"));
        assert_eq!(live.get("h157_marker"), Some(&Tag::String("owner".into())));
        {
            let body = game.player.as_mut().unwrap();
            body.impulse.reset();
            body.spawn_extra_particles_on_fall = false;
            assert_eq!(body.impulse.reset_grace_time, 0);
        }
        check(
            &game.player_nbt().unwrap(),
            0,
            false,
            "live reset",
            &mut failures,
        );
        // Without a body, the old file is retained until a real body supplies a snapshot.
        game.player = None;
        game.sync_level();
        check(
            &game.level.player_tag(),
            99,
            false,
            "no body raw retention",
            &mut failures,
        );
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5)).unwrap());
        assert_eq!(game.player.as_ref().unwrap().impulse.reset_grace_time, 0);
        assert!(!game.player.as_ref().unwrap().spawn_extra_particles_on_fall);
        check(
            &game.player_nbt().unwrap(),
            0,
            false,
            "new body replaces snapshot",
            &mut failures,
        );
        game.player.as_mut().unwrap().impulse.apply_grace_time(37);
        game.player.as_mut().unwrap().spawn_extra_particles_on_fall = true;
        check(
            &game.player_nbt().unwrap(),
            37,
            true,
            "owner before guest",
            &mut failures,
        );
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "h157-context".into(), 2)
        };
        game.lan_host(
            lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            net,
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: Dim::Overworld.id().into(),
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
                conn: 2,
                uuid: 2,
                name: "H157Guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [12.5, 200.0, 8.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.saved = Some(raw("guest", 88, true));
        let mut body = PlayerMotion::new(game.motion, Vec3::new(12.5, 200.0, 8.5)).unwrap();
        body.impulse.apply_grace_time(7);
        assert_eq!(body.impulse.reset_grace_time, 7);
        assert!(!body.spawn_extra_particles_on_fall);
        guest.motion = Some(Box::new(body));
        // `Player.addAdditionalSaveData`: `abilities.pack()`, as a mode or a mod left them, while
        // the owner's file says otherwise.
        guest.abilities.may_fly = true;
        guest.abilities.flying_speed = 0.25;
        game.level.abilities = Some(Default::default());
        game.level.fly_speed = Some(0.05);
        let abilities = |tag: &Tag| {
            let abilities = tag.get("abilities").unwrap();
            ["mayfly", "flySpeed"].map(|key| abilities.get(key).cloned().unwrap())
        };
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        let guest_tag = game
            .for_player(commands::Target::Guest(2), |g| {
                assert_eq!(g.player.as_ref().unwrap().impulse.reset_grace_time, 7);
                assert!(!g.player.as_ref().unwrap().spawn_extra_particles_on_fall);
                g.player_nbt().unwrap()
            })
            .expect("actual as_guest context");
        assert_eq!(
            guest_tag.get("UUID"),
            Some(&Tag::IntArray(vec![0, 0, 0, 2]))
        );
        assert_eq!(
            guest_tag.get("h157_marker"),
            Some(&Tag::String("guest".into()))
        );
        check(&guest_tag, 7, false, "active guest body", &mut failures);
        assert_eq!(
            abilities(&guest_tag),
            [Tag::Byte(1), Tag::Float(0.25_f32.to_bits())]
        );
        assert_eq!(game.player.as_ref().unwrap().impulse.reset_grace_time, 37);
        assert!(game.player.as_ref().unwrap().spawn_extra_particles_on_fall);
        // Read the real writer before another sync can hide a context leak.
        let restored = game.level.player_tag();
        assert_eq!(
            restored.get("h157_marker"),
            Some(&Tag::String("owner".into()))
        );
        check(
            &restored,
            37,
            true,
            "owner snapshot restored",
            &mut failures,
        );
        assert_eq!(
            abilities(&restored),
            [Tag::Byte(0), Tag::Float(0.05_f32.to_bits())]
        );
        let mut saved_guest = horizon_client::save::Level::default();
        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.motion.as_ref().unwrap().impulse.reset_grace_time, 7);
        playerdata::store(guest, &mut saved_guest, None);
        check(
            &saved_guest.player_tag(),
            7,
            false,
            "guest store reads its live body",
            &mut failures,
        );
        assert_eq!(game.world.game_time, clock);
        assert_eq!(
            (game.sculk.tracker, game.sculk.tracker_loaded),
            tracker,
            "external-owned tracker must stay untouched"
        );
        eprintln!(
            "H157 actual mutable bodies, reset/new-body, owner/guest, writer and frozen-clock admissions complete"
        );
        assert!(
            failures.is_empty(),
            "actual saved-player projection failures: {failures:#?}"
        );
    });
}

/// Entity.saveWithoutId: `putBoolean("OnGround", onGround())` writes the live flag, so a player
/// standing reads 1b in `/data get` and in its save, and 0b in the air, whatever the world was
/// loaded with (it used to keep the loaded value for good).
#[test]
#[ignore = "daily"]
fn player_on_ground_is_saved_live() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5)).unwrap());
        game.level.on_ground = false;
        game.player.as_mut().unwrap().ground.on_ground = true;
        assert_eq!(
            game.player_nbt().unwrap().get("OnGround"),
            Some(&Tag::Byte(1))
        );
        assert_eq!(game.level.player_tag().get("OnGround"), Some(&Tag::Byte(1)));
        game.player.as_mut().unwrap().ground.on_ground = false;
        assert_eq!(
            game.player_nbt().unwrap().get("OnGround"),
            Some(&Tag::Byte(0))
        );
    });
}

/// The hurt, sleep and hunger counters in `/data get` and `nbt=` selectors are the live
/// body's (`LivingEntity`, `Player` and `FoodData.addAdditionalSaveData`).
#[test]
#[ignore = "daily"]
fn player_timers_are_saved_live() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut body = PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5)).unwrap();
        body.health.hurt.hurt_time = 10;
        body.health.food.exhaustion = 2.5;
        body.health.food.timer = 30;
        game.player = Some(body);
        game.sleep_timer = 42;
        let tag = game.player_nbt().unwrap();
        assert_eq!(tag.get("HurtTime"), Some(&Tag::Short(10)));
        assert_eq!(tag.get("SleepTimer"), Some(&Tag::Short(42)));
        assert_eq!(
            tag.get("foodExhaustionLevel"),
            Some(&Tag::Float(2.5_f32.to_bits()))
        );
        assert_eq!(tag.get("foodTickTimer"), Some(&Tag::Int(30)));
    });
}
