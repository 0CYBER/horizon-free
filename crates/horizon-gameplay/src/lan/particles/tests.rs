use super::*;
use horizon_client::lan::{
    Joined, Lan, NetConfig, Out, PlayerSender,
    chunks::ChunkEncoder,
    data,
    guest::Guest,
    hub::{Hub, HubConfig},
};
use horizon_client::particles::{ExplosionParticle, ParticleOptions, ParticleType};
use horizon_core::random::LegacyRandom;
use horizon_protocol::packets::play;
use std::sync::Arc;

fn test_server_load() -> horizon_world::native_load_context::LoadContext {
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
    LoadContext::new(
        DataLoadOrigin::ServerDataLoad,
        Arc::new(LoadInputs::new(Default::default(), Default::default())),
        [],
    )
}

/// A packet's count makes at most as many particles as one group keeps
/// alive (16384); a negative one makes none.
#[test]
fn a_particle_packet_makes_at_most_a_group_of_particles() {
    assert_eq!(packet_particle_count(40), 40);
    assert_eq!(packet_particle_count(16_384), 16_384);
    assert_eq!(packet_particle_count(i32::MAX), 16_384);
    assert_eq!(packet_particle_count(-7), 0);
}

#[test]
fn legacy_effect_markers_select_providers_without_a_registry_lookup() {
    for (id, ambient) in [
        (LEGACY_ENTITY_EFFECT_PARTICLE_ID, false),
        (LEGACY_AMBIENT_ENTITY_EFFECT_PARTICLE_ID, true),
    ] {
        let options = legacy_effect_options(&Particle { id, data: None }).unwrap();
        assert_eq!(options.ty, ParticleType::EntityEffect);
        assert_eq!(options.legacy_entity_effect, Some(ambient));
    }
    assert!(
        legacy_effect_options(&Particle {
            id: MOD_PARTICLE_ID,
            data: None
        })
        .is_none()
    );
    assert!(
        legacy_effect_options(&Particle {
            id: 28,
            data: Some(ParticleData::Color(-1))
        })
        .is_none()
    );
}

/// A mod particle's numbers come off the wire as sent when finite, and the particle is
/// dropped when any is NaN or infinite; the name-only entry reads as zero state.
#[test]
fn a_mod_particle_entry_refuses_non_finite_numbers() {
    let entry = |data| Particle {
        id: MOD_PARTICLE_DATA_ID,
        data: Some(ParticleData::ModData("mymod:spark".into(), data)),
    };
    let options = mod_particle_options(&entry([0.5, -2.0, 0.0, 7.0])).unwrap();
    assert_eq!(options.mod_particle.as_deref(), Some("mymod:spark"));
    assert_eq!(options.data, [0.5, -2.0, 0.0, 7.0]);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for slot in 0..4 {
            let mut data = [1.0; 4];
            data[slot] = bad;
            assert!(mod_particle_options(&entry(data)).is_none(), "{data:?}");
        }
    }
    let plain = Particle {
        id: MOD_PARTICLE_ID,
        data: Some(ParticleData::Mod("mymod:spark".into())),
    };
    assert_eq!(mod_particle_options(&plain).unwrap().data, [0.0; 4]);
}

/// Only a mod particle with numbers gets the entry that needs the capability.
#[test]
fn only_a_mod_particle_with_numbers_gets_the_data_entry() {
    let mut options = ParticleOptions::named("mymod:spark");
    assert!(mod_particle_with_data(&options).is_none());
    options.data = [0.0, 0.0, 0.5, 0.0];
    let particle = mod_particle_with_data(&options).unwrap();
    assert_eq!(particle.id, MOD_PARTICLE_DATA_ID);
    assert!(particle.horizon_only());
    let mut vanilla = ParticleOptions::simple(ParticleType::Flame);
    vanilla.data = [1.0; 4];
    assert!(mod_particle_with_data(&vanilla).is_none());
}

/// The Nether's evaporation smoke (ALTERNATIVE, dist 1, speed 0) lands
/// inside the block from its corner and stands still; DEFAULT spreads
/// both ways.
#[test]
fn alternative_particles_spread_from_the_corner_over_dist() {
    let mut r = LegacyRandom::new(1);
    let mut below = false;
    for _ in 0..200 {
        let (at, v) = spread(&mut r, 1, [3.0, 64.0, -7.0], [1.0; 3], [0.0; 3]);
        assert!((3.0..4.0).contains(&at[0]), "{at:?}");
        assert!((64.0..65.0).contains(&at[1]), "{at:?}");
        assert!((-7.0..-6.0).contains(&at[2]), "{at:?}");
        assert_eq!(v, [0.0; 3]);
        let (_, v) = spread(&mut r, 2, [0.0; 3], [0.0; 3], [0.5, 0.0, 2.0]);
        assert!((0.0..0.5).contains(&v[0]) && v[1] == 0.0 && (0.0..2.0).contains(&v[2]));
        let (at, _) = spread(&mut r, 0, [0.0; 3], [1.0; 3], [0.0; 3]);
        below |= at.iter().any(|&c| c < 0.0);
    }
    assert!(below, "DEFAULT is a Gaussian around the position");
}

/// `PowderSnowBlock.entityInside`: vertical-only movement skips the roll;
/// horizontal movement uses nextBoolean, then X and Z floats in order.
#[test]
fn powder_snow_snowflakes_use_the_vanilla_movement_gate_and_random_order() {
    let mut stationary = LegacyRandom::new(1);
    let mut untouched = LegacyRandom::new(1);
    assert_eq!(
        powder_snow_velocity(Vec3::new(0.0, 1.0, 0.0), &mut stationary),
        None
    );
    assert_eq!(stationary.next_int(), untouched.next_int());

    let seed = (0..1000)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            random.next_boolean()
        })
        .unwrap();
    let mut vanilla = LegacyRandom::new(seed);
    assert!(vanilla.next_boolean());
    let x = (vanilla.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    let z = (vanilla.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    let expected = [f64::from(x), f64::from(0.05_f32), f64::from(z)];
    let mut random = LegacyRandom::new(seed);
    assert_eq!(
        powder_snow_velocity(Vec3::new(-0.2, 0.0, 0.0), &mut random),
        Some(expected)
    );
}

/// A hub whose `minecraft:particle_type` registry holds `particle_names`
/// in registry order, plus a near guest at (5, 64, 5) and a far one at
/// (100, 64, 100).
fn test_hub(
    label: &str,
    particle_names: Vec<String>,
    supplied_sync: Option<Arc<data::SyncData>>,
) -> (
    Hub,
    std::sync::mpsc::Receiver<Out>,
    std::sync::mpsc::Receiver<Out>,
) {
    let config = NetConfig {
        announce: false,
        listen: false,
        ..NetConfig::loopback(0, label.into(), 2)
    };
    let mut sync = data::SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:particle_type".to_string(),
        horizon_protocol::registry::Ids::from_names(particle_names),
    );
    let sync = supplied_sync.unwrap_or_else(|| Arc::new(sync));
    let lan = Lan::start_with(sync.clone(), config).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
        &horizon_protocol::registry::Builtin::default(),
        &[],
        &[],
    );
    let hub_config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 10,
        simulation_distance: 10,
        dimension: "minecraft:overworld".into(),
        allow_flight: false,
        seed: 0,
        max_players: 20,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    let mut hub = Hub::new(
        lan,
        sync,
        encoder,
        hub_config,
        Arc::new(
            test_server_load()
                .loop_context(horizon_world::native_load_context::LoopSide::Server, []),
        ),
    );

    let guest = |conn, uuid, name: &str, at, tx| {
        let mut g = Guest::new(
            Joined {
                conn,
                uuid,
                name: name.into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                brand: "vanilla".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: format!("127.0.0.1:{}", 25565 + conn).parse().unwrap(),
                expected: false,
            },
            1,
            at,
            8,
        );
        g.placed = true;
        g.dimension = "minecraft:overworld".into();
        g
    };
    let (tx_near, rx_near) = std::sync::mpsc::channel();
    hub.guests
        .push(guest(1, 1, "NearPlayer", [5.0, 64.0, 5.0], tx_near));
    let (tx_far, rx_far) = std::sync::mpsc::channel();
    hub.guests
        .push(guest(2, 2, "FarPlayer", [100.0, 64.0, 100.0], tx_far));
    (hub, rx_near, rx_far)
}

/// A blast's effects reach `ClientboundExplodePacket` as given: its centre
/// particle and its weighted block particles. Its sound is the level's,
/// sent on its own, so the packet carries none.
#[test]
fn an_explosion_packet_carries_the_blasts_particles() {
    let names = vec!["minecraft:flame".into(), "minecraft:end_rod".into()];
    let (hub, _near, _far) = test_hub("ExplosionEffectsTest", names, None);
    let block_particles = [ExplosionParticle {
        options: ParticleOptions::simple(ParticleType::EndRod),
        scaling: 0.25,
        speed: 2.0,
        weight: 3,
    }];
    let flame = ParticleOptions::simple(ParticleType::Flame);
    let packet =
        explosion_packet(&hub, [1.0, 64.0, 2.0], 5.0, 7, &flame, &block_particles).unwrap();
    assert_eq!(
        (packet.center, packet.radius, packet.block_count),
        ([1.0, 64.0, 2.0], 5.0, 7)
    );
    let particle = packet.particle.as_ref().unwrap();
    assert_eq!(particle.id, 0);
    assert!(particle.data.is_none());
    let [b] = packet.block_particles.as_slice() else {
        panic!("one block particle: {:?}", packet.block_particles);
    };
    assert_eq!(
        (b.particle.id, b.scaling, b.speed, b.weight),
        (1, 0.25, 2.0, 3)
    );
    assert_eq!(packet.sound, None);
}

fn next_packet(rx: &std::sync::mpsc::Receiver<Out>) -> C {
    let body = match rx.try_recv().expect("guest should receive a packet") {
        Out::Packet(body) => body,
        _ => panic!("expected Out::Packet"),
    };
    let mut r = horizon_protocol::buf::Reader::new(&body);
    let id = r.varint().unwrap();
    C::decode(id, r.rest()).unwrap()
}

#[test]
fn a_blast_reaches_only_nearby_guests_after_their_individual_pushes() {
    let names = vec!["minecraft:gust_emitter_small".into()];
    let (mut hub, near, far) = test_hub("BlastAudienceTest", names, None);
    let center = [5.0, 64.0, 5.0];
    let pushed = [None, Some(77)].map(|vehicle| ExplosionPush {
        conn: 1,
        vehicle,
        push: [0.5, 0.0, 0.0],
    });
    send_hub_wind_burst(&hub, [-59.0, 64.0, 5.0], 1.0, 7, &pushed);
    let broken = ExplosionPush {
        push: [0.0, f64::NAN, 0.0],
        ..pushed[1]
    };
    send_hub_wind_burst(&hub, [-59.0, 64.0, 5.0], 1.0, 7, &[broken]);
    // Exactly 64 blocks away: the pushes, but no blast.
    for _ in &pushed {
        assert!(matches!(next_packet(&near), C::AddEntityMotion(_)));
    }
    assert!(near.try_recv().is_err() && far.try_recv().is_err());

    hub.guests.update(1, |g| g.position = [69.0, 64.0, 5.0]);
    send_hub_wind_burst(&hub, center, 1.0, 7, &[]);
    assert!(matches!(next_packet(&near), C::Explode(_)));
    assert!(far.try_recv().is_err(), "exactly 64 blocks is out of range");

    hub.guests.update(1, |g| g.position = [68.5, 64.0, 5.0]);
    send_hub_wind_burst(&hub, center, 1.0, 7, &pushed);
    for id in [hub.guests[0].entity_id, 77] {
        let C::AddEntityMotion(motion) = next_packet(&near) else {
            panic!("the guest's and its vehicle's push must come first");
        };
        assert_eq!(motion.id, id);
        assert!((motion.impulse[0] - 0.5).abs() < 0.001);
    }
    for rx in [&near, &far] {
        let C::Explode(blast) = next_packet(rx) else {
            panic!("both guests should now receive the blast");
        };
        assert_eq!(
            (blast.center, blast.radius, blast.block_count),
            (center, 1.0, 7)
        );
        assert!(rx.try_recv().is_err());
    }
}

/// The one `ClientboundLevelParticlesPacket` a guest receives.
fn level_particles(rx: &std::sync::mpsc::Receiver<Out>) -> play::LevelParticles {
    match next_packet(rx) {
        play::Clientbound::LevelParticles(p) => p,
        other => panic!("expected LevelParticles packet, got {other:?}"),
    }
}

/// `ShulkerBullet.hurtServer`: fifteen crit particles (spread 0.2, speed 0.0)
/// are sent to tracking players within 32 blocks.
#[test]
fn hitting_shulker_bullet_sends_15_crit_particles_to_players() {
    let (hub, rx_near, rx_far) = test_hub("ShulkerBulletTest", vec!["minecraft:crit".into()], None);

    let at = [0.0, 64.0, 0.0];
    let options = ParticleOptions::simple(ParticleType::from_name("crit").unwrap());
    send_hub_level_particles(&hub, &options, at, [0.2, 0.2, 0.2], 0.0, 15, None);

    assert!(
        rx_far.try_recv().is_err(),
        "far guest should not receive particles"
    );

    let p = level_particles(&rx_near);
    assert_eq!(p.count, 15);
    assert_eq!(p.dist, [0.2, 0.2, 0.2]);
    assert_eq!(p.max_speed, [0.0; 3]);
    assert_eq!(p.pos, at);
    assert_eq!(p.particle.id, 0);
}

/// A mod particle with numbers goes to a Horizon guest that did not negotiate
/// `horizon:mod_particle_data` as the unchanged name-only entry (the layout an older
/// Horizon build reads), and to a vanilla guest not at all.
#[test]
fn a_mod_particle_with_numbers_reaches_an_unnegotiated_guest_name_only() {
    let (mut hub, rx_near, rx_far) = test_hub("ModDataTest", vec![], None);
    let mut options = ParticleOptions::named("mymod:spark");
    options.data = [0.5, 0.0, 0.0, 0.0];
    let at = [0.0, 64.0, 0.0];
    // The test guests are vanilla clients: neither is sent a mod particle.
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);
    assert!(rx_near.try_recv().is_err() && rx_far.try_recv().is_err());
    hub.guests.update_all(|g| g.brand = "horizon".into());
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);
    let p = level_particles(&rx_near);
    assert_eq!(p.particle.id, MOD_PARTICLE_ID);
    assert_eq!(
        p.particle.data,
        Some(ParticleData::Mod("mymod:spark".into()))
    );
}

/// `VibrationSystem.Ticker.trySelectAndScheduleVibration`: the one packet
/// is at the vibration's origin, count 1, no spread or speed, and carries
/// the listener's `PositionSource` and the arrival time in ticks.
#[test]
fn vibration_particles_carry_their_listener_and_arrival_ticks() {
    // `Particle::read` reads a vibration's data from its pinned id, 59.
    let mut names = vec!["minecraft:empty".to_string(); 59];
    names.push("minecraft:vibration".to_string());
    let (hub, rx_near, rx_far) = test_hub("VibrationTest", names, None);

    let source = PositionSource::Block([3, 64, -7]);
    let at = [1.25, 64.0, 3.75];
    let options = ParticleOptions::vibration(source, [3.5, 64.5, -6.5], 14);
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);

    assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
    let p = level_particles(&rx_near);
    assert_eq!(p.count, 1, "one signal");
    assert_eq!(p.dist, [0.0; 3]);
    assert_eq!(p.max_speed, [0.0; 3]);
    assert_eq!(p.randomization, 0, "DEFAULT");
    assert_eq!(p.pos, at);
    assert_eq!(p.particle.id, 59);
    assert_eq!(
        p.particle.data,
        Some(ParticleData::Vibration {
            source: NetworkPositionSource::Block([3, 64, -7]),
            ticks: 14,
        })
    );

    // A listener entity travels as `EntityPositionSource`: its id and the
    // offset to its eyes.
    let source = PositionSource::Entity {
        id: 42,
        y_offset: 1.15,
    };
    let options = ParticleOptions::vibration(source, [0.5, 65.0, 0.5], 7);
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);
    assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
    let p = level_particles(&rx_near);
    assert_eq!(p.count, 1);
    assert_eq!(p.dist, [0.0; 3]);
    assert_eq!(p.max_speed, [0.0; 3]);
    assert_eq!(p.randomization, 0);
    assert_eq!(p.pos, at);
    assert_eq!(p.particle.id, 59);
    assert_eq!(
        p.particle.data,
        Some(ParticleData::Vibration {
            source: NetworkPositionSource::Entity {
                id: 42,
                y_offset: 1.15,
            },
            ticks: 7,
        })
    );
    assert!(
        hub.particle(&ParticleOptions::simple(ParticleType::Vibration), None)
            .is_none()
    );
}

#[test]
fn received_vibration_sources_preserve_block_coordinates_and_entity_offsets() {
    assert_eq!(
        particle_position_source(&NetworkPositionSource::Block([-12, 64, 300])),
        PositionSource::Block([-12, 64, 300]),
    );
    assert_eq!(
        particle_position_source(&NetworkPositionSource::Entity {
            id: 42,
            y_offset: 1.15,
        }),
        PositionSource::Entity {
            id: 42,
            y_offset: 1.15,
        },
    );
    assert_eq!(
        particle_position_source(&NetworkPositionSource::Entity {
            id: -1,
            y_offset: -0.25,
        }),
        PositionSource::Entity {
            id: -1,
            y_offset: -0.25,
        },
    );
}

/// `ParticleTypes.STREAM_CODEC` for `ColorParticleOption` (`flash`, with
/// `entity_effect` and `tinted_leaves`): the colour as its ARGB int.
#[test]
fn flash_particles_carry_their_colour_to_guests() {
    let (hub, rx_near, rx_far) = test_hub(
        "FlashTest",
        {
            // `Particle::read` reads a flash's colour from its pinned id, 53.
            let mut names = vec!["minecraft:empty".to_string(); 53];
            names.push("minecraft:flash".to_string());
            names
        },
        None,
    );

    let at = [0.0, 64.0, 0.0];
    let options = ParticleOptions::colored(ParticleType::Flash, [1.0, 0.0, 0.0, 1.0]);
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);

    assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
    let p = level_particles(&rx_near);
    assert_eq!(p.particle.id, 53);
    assert_eq!(
        p.particle.data,
        Some(ParticleData::Color(0xFFFF_0000u32 as i32))
    );
}

/// `EyeblossomBlock.Type.spawnTransformParticle`'s `TrailParticleOption`:
/// the one packet carries the target, the type's colour and the duration,
/// with no spread and no speed.
#[test]
fn trail_particles_carry_their_target_colour_and_duration() {
    // `Particle::read` reads a trail's data from its pinned id, 60.
    let mut names = vec!["minecraft:empty".to_string(); 60];
    names.push("minecraft:trail".to_string());
    let (hub, rx_near, rx_far) = test_hub("TrailTest", names, None);

    let at = [0.5, 64.5, 0.5];
    let target = [
        0.806_652_791_887_043_2,
        66.159_363_459_920_83,
        0.988_928_599_005_058_9,
    ];
    let options = ParticleOptions::trail(target, 16_545_810, 24);
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);

    assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
    let p = level_particles(&rx_near);
    assert_eq!(p.count, 1, "one particle");
    assert_eq!(p.dist, [0.0; 3]);
    assert_eq!(p.max_speed, [0.0; 3]);
    assert_eq!(p.randomization, 0, "DEFAULT");
    assert_eq!(p.pos, at);
    assert_eq!(p.particle.id, 60);
    assert_eq!(
        p.particle.data,
        Some(ParticleData::Trail(target, 16_545_810, 24))
    );
}

/// `ParticleTypes.ELDER_GUARDIAN` (pinned id 24, a plain type): the
/// packet carries just the id and no data, so a guest resolves the name
/// and draws the apparition.
#[test]
fn elder_guardian_particles_carry_only_their_registry_id() {
    // Plain types carry no data and are read by their pinned id: 24.
    let mut names = vec!["minecraft:empty".to_string(); 24];
    names.push("minecraft:elder_guardian".to_string());
    let (hub, rx_near, rx_far) = test_hub("ElderGuardianTest", names, None);

    let at = [0.0, 64.0, 0.0];
    let options =
        ParticleOptions::simple(ParticleType::from_name("minecraft:elder_guardian").unwrap());
    send_hub_level_particles(&hub, &options, at, [0.0; 3], 0.0, 1, None);

    assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
    let p = level_particles(&rx_near);
    assert_eq!(p.count, 1, "one apparition");
    assert_eq!(p.particle.id, 24);
    assert_eq!(p.particle.data, None);
}
