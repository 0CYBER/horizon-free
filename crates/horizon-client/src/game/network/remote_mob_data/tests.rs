use super::*;
use horizon_client::{
    lan::{
        data::SyncData,
        entity::{Entities, EntityState, Riding, Tracker, Viewer},
    },
    mobs::MobTypes,
};
use horizon_protocol::entity_data::serializer as s;
use horizon_protocol::{buf::Reader, packets::play::Clientbound};
use std::{fs, sync::Arc};

pub(super) fn fixture_mob(kind: &str) -> Mob {
    use horizon_client::mobs::{Anim, Brain, Flags, MobType, Part};
    let species = match kind {
        "minecraft:cow" => Species::Cow,
        "minecraft:axolotl" => Species::Axolotl,
        "minecraft:dolphin" => Species::Dolphin,
        "minecraft:cod" => Species::Cod,
        "minecraft:pillager" => Species::Pillager,
        "minecraft:piglin" => Species::Piglin,
        "minecraft:vindicator" => Species::Vindicator,
        "minecraft:evoker" => Species::Evoker,
        "minecraft:illusioner" => Species::Illusioner,
        "minecraft:witch" => Species::Witch,
        "minecraft:ravager" => Species::Ravager,
        "minecraft:zombie" => Species::Zombie,
        "minecraft:villager" => Species::Villager,
        "minecraft:zombie_villager" => Species::ZombieVillager,
        "minecraft:enderman" => Species::Enderman,
        "minecraft:wolf" => Species::Wolf,
        "minecraft:cat" => Species::Cat,
        "minecraft:parrot" => Species::Parrot,
        "minecraft:nautilus" => Species::Nautilus,
        "minecraft:zombie_nautilus" => Species::ZombieNautilus,
        "minecraft:mannequin" => Species::Mannequin,
        // As `player_mob_type` makes it.
        "minecraft:player" => Species::Zombie,
        _ => panic!("unknown fixture species"),
    };
    // Metadata needs no AI or model. Avoid the resource loader, which also
    // initializes process-wide item tags used by unrelated mob tests.
    let kind = Arc::new(MobType {
        shadow: None,
        id: kind.into(),
        species,
        width: 0.6,
        height: 1.95,
        eye_height: 1.5,
        category: "monster".into(),
        max_health: 20.0,
        speed: 0.25,
        flying_speed: 0.0,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Arc::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Flags::default(),
        model: Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Zombie,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    });
    Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
}

/// `LivingEntity.die` ends in `setPose(DYING)`: a mob at no health syncs
/// pose 7, not its species' standing pose.
#[test]
fn a_dead_mob_syncs_the_dying_pose() {
    let mut mob = fixture_mob("minecraft:cow");
    assert_eq!(horizon_client::mobs::sync::pose_id(&mob), 0);
    mob.health = 0.0;
    assert_eq!(horizon_client::mobs::sync::pose_id(&mob), 7);
}

/// 26.4 put Zombie.DATA_FROSTBITE_CONVERSION_ID at 19, so ZombieVillager
/// reads converting at 20 and villager data at 21 (26.3 was 19/20).
#[test]
fn zombie_villager_data_uses_26_4_indexes() {
    use crate::game::villager_client::server_meta_sync;
    use horizon_client::mobs::villager::ResolvedProfessions;
    use horizon_protocol::registry::Ids;

    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:villager_type".into(),
        Ids::from_names(vec!["minecraft:plains".into()]),
    );
    sync.builtin.registries.insert(
        "minecraft:villager_profession".into(),
        Ids::from_names(vec!["minecraft:none".into()]),
    );
    let professions = ResolvedProfessions::vanilla();
    let mut mob = fixture_mob("minecraft:zombie_villager");
    // The fixture wire registry only assigns an id to none.
    mob.extra.profession = Default::default();

    let meta_of = |mob: &Mob| {
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        server_meta_sync(
            mob,
            &sync,
            Vec::new(),
            (None, 0),
            &mut meta,
            &mut defaults,
            &professions,
        );
        (meta, defaults)
    };

    let (meta, defaults) = meta_of(&mob);
    assert!(
        meta.iter().any(|(index, kind, value)| {
            *index == 21 && *kind == s::VILLAGER_DATA && matches!(value, Value::Ids(_))
        }),
        "villager data at 21: {meta:?}"
    );
    assert!(
        !meta
            .iter()
            .any(|(index, kind, _)| *index == 20 && *kind == s::VILLAGER_DATA),
        "no villager data at 20: {meta:?}"
    );
    assert!(
        defaults.iter().any(|(index, kind, value)| {
            *index == 20 && *kind == s::BOOLEAN && matches!(value, Value::Bool(false))
        }),
        "converting default at 20: {defaults:?}"
    );

    zombie_villager::set_converting(&mut mob, true);
    let (meta, _) = meta_of(&mob);
    assert!(
        meta.iter().any(|(index, kind, value)| {
            *index == 20 && *kind == s::BOOLEAN && matches!(value, Value::Bool(true))
        }),
        "converting at 20: {meta:?}"
    );
}

#[test]
fn named_villager_outfits_are_tracked_only_for_horizon_clients() {
    use crate::game::villager_client::{receive, server_meta_sync};
    use horizon_client::mobs::{
        villager::ResolvedProfessions,
        villager_types::{set_type, type_id},
    };
    use horizon_protocol::{entity_data::HORIZON_VILLAGER_TYPE, registry::Ids};

    let mut sync = SyncData::empty();
    sync.builtin.registries.insert(
        "minecraft:villager_type".into(),
        Ids::from_names(vec!["minecraft:desert".into(), "minecraft:plains".into()]),
    );
    sync.builtin.registries.insert(
        "minecraft:villager_profession".into(),
        Ids::from_names(vec!["minecraft:none".into()]),
    );
    let professions = ResolvedProfessions::vanilla();
    let chunks = [(0, 0)].into_iter().collect();
    for (kind, index) in [
        ("minecraft:villager", 19),
        ("minecraft:zombie_villager", 21),
    ] {
        let (mut server, mut client) = (fixture_mob(kind), fixture_mob(kind));
        // Zombie villagers roll a random profession at construction; the
        // fixture's wire registry only assigns an id to none.
        server.extra.profession = Default::default();
        let mut entities = Entities::default();
        let mut trackers = [Tracker::default(), Tracker::default()];
        let mut state = EntityState::default();
        // Pairing, a level change that keeps the outfit, a rename with the
        // same vanilla projection, removal of the override, and vanilla.
        for (name, level, wire_type, extension) in [
            ("test:marsh", 1, Some(1), Some("test:marsh")),
            ("test:marsh", 2, Some(1), None),
            ("test:ridge", 2, None, Some("test:ridge")),
            ("minecraft:plains", 2, None, Some("")),
            ("minecraft:desert", 2, Some(0), None),
        ] {
            set_type(&mut server, name);
            server.extra.villager_level = level;
            state.reset(1, 1, kind);
            server_meta_sync(
                &server,
                &sync,
                Vec::new(),
                (None, 0),
                &mut state.meta,
                &mut state.defaults,
                &professions,
            );
            let mut out = [Vec::new(), Vec::new()];
            let mut viewers: Vec<_> = trackers
                .iter_mut()
                .zip(&mut out)
                .enumerate()
                .map(|(i, (tracker, out))| Viewer {
                    entity_id: 10 + i as i32,
                    spectator: false,
                    permission: 0,
                    horizon: i == 0,
                    head_sync: false,
                    general_entity: false,
                    moved: false,
                    position: [0.0; 3],
                    view_distance: 10,
                    chunks: &chunks,
                    sources: None,
                    tracker,
                    out,
                    gone: None,
                })
                .collect();
            entities.tick(&[&state], &Riding::default(), &mut viewers, |_| Some(100));
            drop(viewers);
            for (peer, bodies) in out.into_iter().enumerate() {
                let mut metadata = Vec::new();
                for body in bodies.iter().flat_map(horizon_client::lan::Body::packets) {
                    let mut reader = Reader::new(body);
                    let id = reader.varint().unwrap();
                    let packet = Clientbound::decode(id, reader.rest()).unwrap();
                    if let Clientbound::SetEntityData(packet) = packet {
                        if peer == 0 {
                            receive(&mut client, &packet.values, &sync.builtin, 10, &professions);
                        }
                        metadata.extend(packet.values);
                    }
                }
                assert_eq!(
                    metadata
                        .iter()
                        .find(|(_, kind, _)| *kind == s::VILLAGER_DATA),
                    wire_type
                        .map(|id| (index, s::VILLAGER_DATA, Value::Ids(vec![id, 0, level])))
                        .as_ref()
                );
                assert_eq!(
                    metadata
                        .iter()
                        .find(|(field, _, _)| *field == HORIZON_VILLAGER_TYPE),
                    extension
                        .filter(|_| peer == 0)
                        .map(|name| {
                            let name = (!name.is_empty()).then(|| name.into());
                            (HORIZON_VILLAGER_TYPE, s::STRING, Value::VillagerType(name))
                        })
                        .as_ref()
                );
            }
            assert_eq!(type_id(&client), name);
            assert_eq!(client.extra.villager_level, level);
        }
    }
}

#[test]
fn enderman_stare_metadata_requests_one_local_sound_with_cooldown() {
    let mut mob = fixture_mob("minecraft:enderman");
    let builtin = Builtin::default();
    let apply =
        |mob: &mut Mob, values: &[(u8, i32, Value)]| super::apply(mob, values, &builtin, 99);
    assert_eq!(
        apply(&mut mob, &[(18, s::BOOLEAN, Value::Bool(true))]),
        None
    );
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
        Some([0.0, 1.5, 0.0])
    );
    mob.age = 399;
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(false))]),
        None
    );
    mob.age = 400;
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
        Some([0.0, 1.5, 0.0])
    );
    mob.age = 800;
    mob.silent = true;
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(false))]),
        None
    );
    mob.silent = false;
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
        None
    );
    mob.age = 1200;
    // Entries are assigned in packet order: a clear of creepy still sees
    // the previous stared-at flag before the following clear of index 18.
    assert!(
        apply(
            &mut mob,
            &[
                (17, s::BOOLEAN, Value::Bool(false)),
                (18, s::BOOLEAN, Value::Bool(false)),
            ]
        )
        .is_some()
    );
    assert_eq!(
        apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
        None
    );
}

#[test]
fn air_and_frozen_metadata_reach_the_client() {
    for kind in ["cow", "cod", "dolphin", "axolotl"] {
        let mut mob = fixture_mob(&format!("minecraft:{kind}"));
        super::client_defaults(&mut mob);
        let max = match kind {
            "axolotl" => 6000,
            "dolphin" => 4800,
            _ => 300,
        };
        assert_eq!(mob.air, max, "initial air: {kind}");
        for (air, frozen) in [(100, -3), (-20, 140), (max, 0)] {
            let _ = super::apply(
                &mut mob,
                &[
                    (1, s::INT, Value::Int(air)),
                    (7, s::INT, Value::Int(frozen)),
                ],
                &Builtin::default(),
                99,
            );
            assert_eq!((mob.air, mob.ticks_frozen), (air, frozen), "{kind}");
        }
    }
}

#[test]
fn no_gravity_metadata_reach_the_client() {
    let mut mob = fixture_mob("minecraft:cow");
    super::client_defaults(&mut mob);
    assert!(!mob.no_gravity, "a spawn starts under gravity");
    for no_gravity in [true, false] {
        let _ = super::apply(
            &mut mob,
            &[(5, s::BOOLEAN, Value::Bool(no_gravity))],
            &Builtin::default(),
            99,
        );
        assert_eq!(mob.no_gravity, no_gravity);
    }
}

fn air_trace(kind: &str, sequence: &[(i32, i32)]) -> Vec<String> {
    let name = format!("minecraft:{kind}");
    let mut server = fixture_mob(&name);
    let mut client = fixture_mob(&name);
    super::client_defaults(&mut client);
    let mut level = Entities::default();
    let mut tracker = Tracker::default();
    let chunks = [(0, 0)].into_iter().collect();
    let mut state = EntityState {
        id: 1,
        uuid: 1,
        kind: name,
        needs_sync: true,
        ..Default::default()
    };
    let mut trace = Vec::new();
    for &(air, frozen) in sequence {
        server.air = air;
        server.ticks_frozen = frozen;
        state.meta.clear();
        state.defaults.clear();
        super::super::lan::mob_freeze_meta(&server, &mut state.meta, &mut state.defaults);
        let mut packets = Vec::new();
        level.tick(
            &[&state],
            &Riding::default(),
            &mut [Viewer {
                entity_id: 99,
                spectator: false,
                permission: 0,
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: true,
                position: [0.0; 3],
                view_distance: 10,
                chunks: &chunks,
                sources: None,
                tracker: &mut tracker,
                out: &mut packets,
                gone: None,
            }],
            |_| Some(100),
        );
        let mut sent = Vec::new();
        for body in horizon_client::lan::Body::flatten(&packets) {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(Clientbound::SetEntityData(data)) = Clientbound::decode(id, reader.rest()) {
                for (index, serializer, value) in &data.values {
                    if matches!(*index, 1 | 7) {
                        assert_eq!(*serializer, s::INT);
                        let Value::Int(value) = value else {
                            panic!("integer metadata");
                        };
                        sent.push((*index, *value));
                    }
                }
                let _ = super::apply(&mut client, &data.values, &Builtin::default(), 99);
            }
        }
        sent.sort_unstable_by_key(|v| v.0);
        let sent = if sent.is_empty() {
            "-".into()
        } else {
            sent.iter()
                .map(|(index, value)| format!("{index}={value}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        trace.push(format!("{sent}:{},{}", client.air, client.ticks_frozen));
    }
    trace
}

#[test]
fn air_and_frozen_cross_the_tracker_and_wire() {
    for (kind, max) in [
        ("cow", 300),
        ("cod", 300),
        ("dolphin", 4800),
        ("axolotl", 6000),
    ] {
        let sequence = [(max, 0), (100, -3), (100, -3), (max, 0), (max, 0)];
        assert_eq!(
            air_trace(kind, &sequence),
            vec![
                format!("-:{max},0"),
                "1=100,7=-3:100,-3".into(),
                "-:100,-3".into(),
                format!("1={max},7=0:{max},0"),
                format!("-:{max},0")
            ],
            "{kind}"
        );
        assert_eq!(
            air_trace(kind, &[(100, -3)]),
            vec!["1=100,7=-3:100,-3"],
            "joining while changed: {kind}"
        );
    }
}

#[test]
#[ignore = "run by tools/test_mob_air_parity.py"]
fn mob_air_parity_fixture() {
    use std::io::Write;
    let input = std::fs::read_to_string(std::env::var("HORIZON_MOB_AIR_INPUT").unwrap()).unwrap();
    let mut output =
        std::fs::File::create(std::env::var("HORIZON_MOB_AIR_OUTPUT").unwrap()).unwrap();
    for line in input.lines() {
        let mut fields = line.split_whitespace();
        let kind = fields.next().unwrap();
        let sequence: Vec<_> = fields
            .map(|pair| {
                let (air, frozen) = pair.split_once(',').unwrap();
                (air.parse().unwrap(), frozen.parse().unwrap())
            })
            .collect();
        writeln!(output, "{}", air_trace(kind, &sequence).join(" ")).unwrap();
    }
}

#[test]
fn raider_celebration_follows_metadata_and_clears() {
    for kind in [
        "pillager",
        "vindicator",
        "evoker",
        "illusioner",
        "witch",
        "ravager",
    ] {
        let mut m = fixture_mob(&format!("minecraft:{kind}"));
        for on in [true, false, true, false] {
            let _ = super::apply(
                &mut m,
                &[(16, s::BOOLEAN, Value::Bool(on))],
                &Builtin::default(),
                99,
            );
            assert_eq!(
                raider::state(&m).is_some_and(|state| state.celebrating),
                on,
                "{kind}"
            );
        }
    }
    for kind in ["zombie", "cow"] {
        let mut m = fixture_mob(&format!("minecraft:{kind}"));
        let _ = super::apply(
            &mut m,
            &[(16, s::BOOLEAN, Value::Bool(true))],
            &Builtin::default(),
            99,
        );
        assert!(raider::state(&m).is_none(), "{kind} is not a raider");
    }
}

fn celebration_trace(kind: &str, sequence: &[bool]) -> Vec<(Vec<bool>, bool)> {
    let name = format!("minecraft:{kind}");
    let mut server = fixture_mob(&name);
    let mut client = fixture_mob(&name);
    let mut level = Entities::default();
    let mut tracker = Tracker::default();
    let chunks = [(0, 0)].into_iter().collect();
    let mut state = EntityState {
        id: 1,
        uuid: 1,
        kind: name,
        needs_sync: true,
        ..Default::default()
    };
    let mut trace = Vec::new();
    for &on in sequence {
        raider::state_mut(&mut server).celebrating = on;
        state.meta.clear();
        state.defaults.clear();
        super::super::lan::mob_raider_meta(&server, &mut state.meta, &mut state.defaults);
        let mut packets = Vec::new();
        level.tick(
            &[&state],
            &Riding::default(),
            &mut [Viewer {
                entity_id: 99,
                spectator: false,
                permission: 0,
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: true,
                position: [0.0; 3],
                view_distance: 10,
                chunks: &chunks,
                sources: None,
                tracker: &mut tracker,
                out: &mut packets,
                gone: None,
            }],
            |_| Some(100),
        );
        let mut sent = Vec::new();
        for body in horizon_client::lan::Body::flatten(&packets) {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(Clientbound::SetEntityData(data)) = Clientbound::decode(id, reader.rest()) {
                for (index, serializer, value) in &data.values {
                    if *index == 16 {
                        assert_eq!(*serializer, s::BOOLEAN);
                        let Value::Bool(on) = value else {
                            panic!("boolean metadata");
                        };
                        sent.push(*on);
                    }
                }
                let _ = super::apply(&mut client, &data.values, &Builtin::default(), 99);
            }
        }
        trace.push((
            sent,
            raider::state(&client).is_some_and(|state| state.celebrating),
        ));
    }
    trace
}

#[test]
fn celebration_crosses_the_tracker_and_wire_without_sticking_or_repeating() {
    let sequence = [false, true, true, false, false, true, false];
    let expected = vec![
        (vec![], false),
        (vec![true], true),
        (vec![], true),
        (vec![false], false),
        (vec![], false),
        (vec![true], true),
        (vec![false], false),
    ];
    for kind in [
        "pillager",
        "vindicator",
        "evoker",
        "illusioner",
        "witch",
        "ravager",
    ] {
        assert_eq!(celebration_trace(kind, &sequence), expected, "{kind}");
        assert_eq!(
            celebration_trace(kind, &[true]),
            vec![(vec![true], true)],
            "joining mid-celebration: {kind}"
        );
    }
}

/// `Piglin.DATA_IS_CHARGING_CROSSBOW` (18) reaches the client, which
/// poses the piglin by it, and leaves it again when the charge ends.
#[test]
fn a_piglin_loading_its_crossbow_is_posed_by_its_client() {
    use horizon_client::lan::data::SyncData;
    use horizon_client::mobs::piglin::{PiglinPose, piglin_arm_pose};
    let sync = SyncData::empty();
    let mut server = fixture_mob("minecraft:piglin");
    let mut client = fixture_mob("minecraft:piglin");
    let mut sent = |charging: bool| {
        server.extra.flag = charging;
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::super::lan::mob_meta_sync(
            &server,
            &sync,
            Vec::new(),
            None,
            0,
            &mut meta,
            &mut defaults,
        );
        (meta, defaults)
    };

    let (meta, _) = sent(true);
    assert!(
        meta.contains(&(18, s::BOOLEAN, Value::Bool(true))),
        "{meta:?}"
    );
    let _ = super::apply(&mut client, &meta, &Builtin::default(), 99);
    assert_eq!(piglin_arm_pose(&client), PiglinPose::CrossbowCharge);

    // Tracking sends the listed default when the entry reverts.
    let (meta, defaults) = sent(false);
    assert!(meta.iter().all(|(index, _, _)| *index != 18), "{meta:?}");
    let clear: Vec<_> = defaults
        .into_iter()
        .filter(|(index, _, _)| *index == 18)
        .collect();
    assert_eq!(clear, vec![(18, s::BOOLEAN, Value::Bool(false))]);
    let _ = super::apply(&mut client, &clear, &Builtin::default(), 99);
    assert_eq!(piglin_arm_pose(&client), PiglinPose::Default);
}

/// `Witch.DATA_USING_ITEM` (17, after `Raider.IS_CELEBRATING` at 16):
/// a drinking witch (her `using_item` countdown running, as
/// `witch::drink` leaves it) sends no `LivingEntity` item use at 8, her
/// own entry carries the drink, and the client applies it to her
/// drinking flag alone -- `using_item` stays 0 there. Ending the drink
/// lists the entry's false default, which clears her again.
#[test]
fn a_drinking_witch_sends_her_own_slot_and_no_living_item_use() {
    let sync = SyncData::empty();
    let meta_of = |server: &Mob| {
        let (mut meta, mut defaults) = (Vec::new(), Vec::new());
        super::super::lan::mob_meta_sync(
            server,
            &sync,
            Vec::new(),
            None,
            0,
            &mut meta,
            &mut defaults,
        );
        (meta, defaults)
    };
    let mut server = fixture_mob("minecraft:witch");
    let mut client = fixture_mob("minecraft:witch");

    server.extra.flag = true;
    server.extra.using_item = 32;
    let (meta, defaults) = meta_of(&server);
    assert!(
        meta.iter()
            .all(|(index, _, value)| *index != 8 || *value == Value::Byte(0)),
        "no living item use for a drinking witch: {meta:?}"
    );
    assert!(
        meta.contains(&(17, s::BOOLEAN, Value::Bool(true))),
        "{meta:?}"
    );
    assert!(defaults.contains(&(8, s::BYTE, Value::Byte(0))));
    assert!(defaults.contains(&(17, s::BOOLEAN, Value::Bool(false))));
    let _ = super::apply(&mut client, &meta, &Builtin::default(), 99);
    assert!(witch::is_drinking(&client), "the drink reached the client");
    assert_eq!(
        client.extra.using_item, 0,
        "her drink never starts a generic item use"
    );

    server.extra.flag = false;
    server.extra.using_item = 0;
    let (meta, defaults) = meta_of(&server);
    assert!(
        meta.iter().all(|(index, _, value)| {
            (*index != 8 || *value == Value::Byte(0))
                && (*index != 17 || *value == Value::Bool(false))
        }),
        "nothing drinking is sent once she stops: {meta:?}"
    );
    // Tracking sends the listed default when the entry reverts.
    let clear: Vec<_> = defaults
        .iter()
        .filter(|(index, _, _)| *index == 17)
        .cloned()
        .collect();
    assert_eq!(clear, vec![(17, s::BOOLEAN, Value::Bool(false))]);
    let _ = super::apply(&mut client, &clear, &Builtin::default(), 99);
    assert!(
        !witch::is_drinking(&client),
        "the drink ended on the client"
    );
    assert_eq!(client.extra.using_item, 0);
}

#[test]
#[ignore = "run by tools/test_raider_celebration_parity.py"]
fn raider_celebration_parity_fixture() {
    use std::io::Write;
    let input =
        std::fs::read_to_string(std::env::var("HORIZON_RAIDER_SYNC_INPUT").unwrap()).unwrap();
    let mut output =
        std::fs::File::create(std::env::var("HORIZON_RAIDER_SYNC_OUTPUT").unwrap()).unwrap();
    for line in input.lines() {
        let mut fields = line.split_whitespace();
        let kind = fields.next().unwrap();
        let sequence: Vec<_> = fields
            .map(|value| match value {
                "0" => false,
                "1" => true,
                _ => panic!("invalid celebration flag"),
            })
            .collect();
        let trace = celebration_trace(kind, &sequence);
        let mut parts = Vec::new();
        for (sent, state) in trace {
            let sent = if sent.is_empty() {
                "-".into()
            } else {
                sent.into_iter()
                    .map(|on| i32::from(on).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            parts.push(format!("{sent}:{}", i32::from(state)));
        }
        writeln!(output, "{}", parts.join(" ")).unwrap();
    }
}

/// A mob of the prepared resources' type `kind`, as a client spawns it
/// (None without the resources).
fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION)
}

/// The prepared resources' built-in registries (empty without them).
fn builtin() -> Builtin {
    Builtin::load(&root().join("registries.json")).unwrap_or_default()
}

fn apply(m: &mut Mob, values: &[(u8, i32, Value)]) {
    let _ = super::apply(m, values, &builtin(), 99);
}

fn mob(kind: &str) -> Option<Mob> {
    let types = horizon_client::mobs::MobTypes::load(&root()).ok()?;
    let t = std::sync::Arc::new(types.types.get(kind)?.clone());
    let mut m = Mob::new(1, t, horizon_core::geometry::Vec3::ZERO, 0.0);
    client_defaults(&mut m);
    Some(m)
}

#[test]
fn received_invisible_illusioner_hides_body() {
    let Some(mut m) = mob("minecraft:illusioner") else {
        return;
    };
    apply(&mut m, &[(0, s::BYTE, Value::Byte(32))]);
    assert!(
        m.is_invisible(),
        "a received shared flag must hide the illusioner's body"
    );
    apply(&mut m, &[(0, s::BYTE, Value::Byte(0))]);
    assert!(!m.is_invisible());
}

/// arismoko/horizon#2920: a server's horse is moved by its rider's client, which jumps
/// it by the type's jump strength (`createBaseHorseAttributes`,
/// `createBaseChestedHorseAttributes`) until the server syncs its own.
#[test]
fn a_servers_horse_jumps_its_types_strength() {
    for (kind, strength) in [("horse", 0.7), ("donkey", 0.5), ("mule", 0.5)] {
        let Some(m) = mob(&format!("minecraft:{kind}")) else {
            return;
        };
        assert!(
            (m.extra.vector[0] - strength).abs() < 1e-6,
            "{kind}: {}",
            m.extra.vector[0]
        );
    }
}

#[test]
fn guardian_charge_follows_target_updates_and_caps_at_its_duration() {
    use horizon_client::mobs::guardian::{beam, client_tick};
    for (kind, duration) in [("guardian", 80), ("elder_guardian", 60)] {
        let Some(mut m) = mob(&format!("minecraft:{kind}")) else {
            return;
        };
        assert!(beam(&m, 0.0).is_none());
        apply(
            &mut m,
            &[
                (16, s::BOOLEAN, Value::Bool(true)),
                (17, s::INT, Value::Int(99)),
            ],
        );
        assert!(m.extra.flag2);
        assert_eq!(m.ai.target, Some(Who::Player));
        assert_eq!(beam(&m, 0.0), Some((0.0, 0.0)));
        for _ in 0..duration + 10 {
            client_tick(&mut m);
        }
        assert_eq!(beam(&m, 0.0), Some((duration as f32, 1.0)));
        // Another player or a mob retains its network entity id.
        apply(&mut m, &[(17, s::INT, Value::Int(42))]);
        assert_eq!(m.ai.target, Some(Who::Mob(42)));
        assert_eq!(m.extra.counter2, 0);
        client_tick(&mut m);
        assert_eq!(m.extra.counter2, 1);
        apply(
            &mut m,
            &[
                (16, s::BOOLEAN, Value::Bool(false)),
                (17, s::INT, Value::Int(0)),
            ],
        );
        client_tick(&mut m);
        assert!(!m.extra.flag2);
        assert_eq!(m.ai.target, None);
        assert_eq!(m.extra.counter2, 0);
        assert!(beam(&m, 0.0).is_none());
    }
}

#[test]
fn a_mooshroom_takes_its_type_after_the_age_lock() {
    let Some(mut m) = mob("minecraft:mooshroom") else {
        return;
    };
    // AgeableMob.AGE_LOCKED (17) is not the colour.
    apply(&mut m, &[(17, s::BOOLEAN, Value::Bool(true))]);
    assert_eq!(m.extra.variant, 0);
    // MushroomCow.DATA_TYPE (18): what MushroomCow.thunderHit changes.
    apply(&mut m, &[(18, s::INT, Value::Int(1))]);
    assert_eq!(m.extra.variant, 1);
    apply(&mut m, &[(18, s::INT, Value::Int(0))]);
    assert_eq!(m.extra.variant, 0);
}

#[test]
fn a_sheep_takes_its_wool_and_a_calf_its_size() {
    let Some(mut m) = mob("minecraft:sheep") else {
        return;
    };
    apply(&mut m, &[(18, s::BYTE, Value::Byte(14 | 16))]);
    assert_eq!((m.extra.color, m.extra.sheared), (14, true));
    apply(&mut m, &[(18, s::BYTE, Value::Byte(0))]);
    assert_eq!((m.extra.color, m.extra.sheared), (0, false));
    let mut calf = mob("minecraft:cow").unwrap();
    apply(&mut calf, &[(16, s::BOOLEAN, Value::Bool(true))]);
    assert!(calf.is_baby());
    apply(&mut calf, &[(16, s::BOOLEAN, Value::Bool(false))]);
    assert!(!calf.is_baby());
}

/// #6133: a server's baby happy ghast (a hatched dried ghast) and baby
/// nautilus come with AgeableMob.DATA_BABY_ID (16) like any other animal;
/// a parrot never is one (`Parrot.canBeABaby`).
#[test]
fn a_happy_ghast_and_a_nautilus_take_their_babyhood() {
    let root = std::env::temp_dir().join(format!("horizon-baby-flag-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("entity-types.json"),
        r#"{"minecraft:happy_ghast": {}, "minecraft:nautilus": {}, "minecraft:parrot": {}}"#,
    )
    .unwrap();
    fs::write(
        root.join("entity-models.json"),
        r#"{"minecraft:happy_ghast#main": {}, "minecraft:nautilus#main": {},
                "minecraft:parrot#main": {}}"#,
    )
    .unwrap();
    fs::write(
        root.join("attributes.json"),
        format!(
            r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
            horizon_core::version::DATA_VERSION
        ),
    )
    .unwrap();
    let mut types = MobTypes::load(&root).unwrap();
    fs::remove_dir_all(root).unwrap();
    for kind in ["minecraft:happy_ghast", "minecraft:nautilus"] {
        let t = Arc::new(types.types.remove(kind).unwrap());
        let mut m = Mob::new(1, t, horizon_core::geometry::Vec3::ZERO, 0.0);
        client_defaults(&mut m);
        assert!(!m.is_baby(), "{kind}");
        apply(&mut m, &[(16, s::BOOLEAN, Value::Bool(true))]);
        assert!(m.is_baby(), "{kind}");
        apply(&mut m, &[(16, s::BOOLEAN, Value::Bool(false))]);
        assert!(!m.is_baby(), "{kind}");
    }
    let t = Arc::new(types.types.remove("minecraft:parrot").unwrap());
    let mut parrot = Mob::new(1, t, horizon_core::geometry::Vec3::ZERO, 0.0);
    client_defaults(&mut parrot);
    apply(&mut parrot, &[(16, s::BOOLEAN, Value::Bool(true))]);
    assert!(!parrot.is_baby());
}

#[test]
fn cube_mobs_receive_size_from_metadata() {
    for kind in ["slime", "magma_cube", "sulfur_cube"] {
        let Some(mut m) = mob(&format!("minecraft:{kind}")) else {
            return;
        };
        assert_eq!(m.extra.size, 1);
        apply(&mut m, &[(18, s::INT, Value::Int(2))]);
        assert_eq!(m.extra.size, 2);
        if kind == "sulfur_cube" {
            assert!(!m.is_baby());
        }
    }
}

#[test]
fn bat_flags_select_continuous_client_clocks_without_changing_motion() {
    use horizon_client::mobs::{anim, keyframes::Animation};
    use horizon_core::geometry::Vec3;
    use serde_json::json;
    use std::collections::HashMap;

    // Original minimal resources keep this regression runnable without vanilla data.
    let root = std::env::temp_dir().join(format!("horizon-bat-animation-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("entity-types.json"), r#"{"minecraft:bat": {}}"#).unwrap();
    fs::write(
        root.join("entity-models.json"),
        r#"{"minecraft:bat#main": {"children": {"right_wing": {}, "head": {}}}}"#,
    )
    .unwrap();
    fs::write(
        root.join("attributes.json"),
        format!(
            r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
            horizon_core::version::DATA_VERSION
        ),
    )
    .unwrap();
    let mut types = MobTypes::load(&root).unwrap();
    fs::remove_dir_all(root).unwrap();
    let position = Vec3::new(1.0, 2.25, 3.0);
    let velocity = Vec3::new(0.2, 0.3, 0.4);
    let mut m = Mob::new(
        1,
        Arc::new(types.types.remove("minecraft:bat").unwrap()),
        position,
        0.0,
    );
    assert!(bat::resting(&m));
    client_defaults(&mut m);
    assert!(!bat::resting(&m));
    m.velocity = velocity;
    m.age = 1;
    bat::setup_animation_states(&mut m);
    m.age = 4;
    apply(&mut m, &[(16, s::BYTE, Value::Byte(2))]);
    let mut meta = Vec::new();
    super::super::lan::mob_meta_sync(
        &m,
        &horizon_client::lan::data::SyncData::empty(),
        Vec::new(),
        None,
        0,
        &mut meta,
        &mut Vec::new(),
    );
    assert!(meta.contains(&(16, s::BYTE, Value::Byte(2))));
    bat::setup_animation_states(&mut m);
    assert_eq!(m.anim.states[0].started, Some(1.0));

    let curve = Animation::parse(&json!({"length": 1, "looping": true,
        "bones": {"right_wing": [{"target": "rotation", "keyframes":
            [[0,[0,0,0],[0,0,0],"linear"],[1,[0,1,0],[0,1,0],"linear"]]}]}}));
    let animations = HashMap::from([("BatAnimation.BAT_FLYING".into(), curve)]);
    let wing = |partial| {
        let mut poses = anim::Poses::new(&m.kind.model);
        anim::setup(&m, &anim::state(&m, partial), &mut poses, &animations);
        poses.get("right_wing")[4]
    };
    assert!(wing(0.5) > wing(0.0));

    m.age = 5;
    apply(&mut m, &[(16, s::BYTE, Value::Byte(3))]);
    bat::setup_animation_states(&mut m);
    assert!(bat::resting(&m));
    assert_eq!(m.anim.states[0].started, None);
    assert_eq!(m.anim.states[1].started, Some(5.0));
    m.age = 7;
    apply(&mut m, &[(16, s::BYTE, Value::Byte(0))]);
    bat::setup_animation_states(&mut m);
    assert_eq!(m.anim.states[0].started, Some(7.0));
    assert_eq!(m.anim.states[1].started, None);
    assert_eq!((m.position, m.velocity), (position, velocity));
}

#[test]
fn a_wolf_takes_its_owner_flags_and_collar() {
    let Some(mut m) = mob("minecraft:wolf") else {
        return;
    };
    assert_eq!(m.extra.color, tame::RED);
    apply(
        &mut m,
        &[
            (18, s::BYTE, Value::Byte(4 | 1)),
            (21, s::INT, Value::Int(11)),
        ],
    );
    assert!(m.extra.tame && m.extra.sitting_pose);
    assert_eq!(m.extra.color, 11);
}

#[test]
fn tame_owner_metadata_sets_and_clears_the_client_owner() {
    let uuid = 0x0000_0001_0000_0002_0000_0003_0000_0004;
    let expected = Some(horizon_client::lan::playerdata::uuid_ints(uuid));
    for kind in [
        "minecraft:wolf",
        "minecraft:cat",
        "minecraft:parrot",
        "minecraft:nautilus",
        "minecraft:zombie_nautilus",
    ] {
        let mut mob = fixture_mob(kind);
        // TamableAnimal.DATA_FLAGS_ID at 18 comes with the owner:
        // in the sitting pose 1, tame 4.
        apply(&mut mob, &[(18, s::BYTE, Value::Byte(4 | 1))]);
        assert!(
            mob.extra.tame && mob.extra.sitting_pose,
            "{kind} receives its tame flags"
        );
        apply(
            &mut mob,
            &[(
                19,
                s::OPTIONAL_LIVING_ENTITY_REFERENCE,
                Value::OptUuid(Some(uuid)),
            )],
        );
        assert_eq!(mob.extra.owner, expected, "{kind} receives its owner");

        apply(
            &mut mob,
            &[(
                19,
                s::OPTIONAL_LIVING_ENTITY_REFERENCE,
                Value::OptUuid(None),
            )],
        );
        assert_eq!(mob.extra.owner, None, "{kind} clears a removed owner");
    }
}

/// Wolf.DATA_INTERESTED_ID: the begging flag reaches the client, whose
/// own `Wolf.tick` eases `interestedAngle` toward it (0.4 of the way a
/// tick), and `getHeadRollAngle` tilts the head by it.
#[test]
fn a_wolf_tilts_its_head_while_the_server_says_it_begs() {
    use horizon_client::mobs::sync::client_tick;
    let Some(mut m) = mob("minecraft:wolf") else {
        return;
    };
    apply(&mut m, &[(20, s::BOOLEAN, Value::Bool(true))]);
    client_tick(&mut m, 0, &mut Vec::new());
    assert!((m.anim.v[tame::INTEREST] - 0.4).abs() < 1e-6);
    assert_eq!(m.anim.vo[tame::INTEREST], 0.0);
    client_tick(&mut m, 0, &mut Vec::new());
    assert!((m.anim.v[tame::INTEREST] - 0.64).abs() < 1e-6);
    assert!((m.anim.lerp(tame::INTEREST, 0.5) - 0.52).abs() < 1e-6);
    for _ in 0..30 {
        client_tick(&mut m, 0, &mut Vec::new());
    }
    assert!(m.anim.v[tame::INTEREST] > 0.999);
    apply(&mut m, &[(20, s::BOOLEAN, Value::Bool(false))]);
    client_tick(&mut m, 0, &mut Vec::new());
    assert!(m.anim.v[tame::INTEREST] < 0.61);
    for _ in 0..30 {
        client_tick(&mut m, 0, &mut Vec::new());
    }
    assert!(m.anim.v[tame::INTEREST] < 0.001);
}

#[test]
fn fire_health_and_size_follow_the_server() {
    let Some(mut m) = mob("minecraft:slime") else {
        return;
    };
    apply(
        &mut m,
        &[
            (0, s::BYTE, Value::Byte(1)),
            (9, s::FLOAT, Value::Float(12.5)),
            (18, s::INT, Value::Int(4)),
        ],
    );
    assert_eq!((m.fire_ticks, m.health, m.extra.size), (1, 12.5, 4));
    apply(&mut m, &[(0, s::BYTE, Value::Byte(0))]);
    assert_eq!(m.fire_ticks, 0);
}

#[test]
fn mob_flags_turn_aggression_on_and_off() {
    let Some(mut m) = mob("minecraft:vindicator") else {
        return;
    };
    apply(&mut m, &[(15, s::BYTE, Value::Byte(4 | 2))]);
    assert!(m.ai.aggressive && m.extra.left_handed && !m.no_ai);
    assert!(horizon_client::mobs::illager::shows_item(&m));
    apply(&mut m, &[(15, s::BYTE, Value::Byte(0))]);
    assert!(!m.ai.aggressive && !m.extra.left_handed);
    assert!(!horizon_client::mobs::illager::shows_item(&m));
}

#[test]
fn a_villager_takes_its_type_profession_and_level() {
    let Some(mut m) = mob("minecraft:villager") else {
        return;
    };
    let registries = builtin();
    let id = |registry: &str, name: &str| registries.get(registry)?.id(name);
    let (Some(desert), Some(farmer), Some(librarian)) = (
        id("minecraft:villager_type", "minecraft:desert"),
        id("minecraft:villager_profession", "minecraft:farmer"),
        id("minecraft:villager_profession", "minecraft:librarian"),
    ) else {
        return;
    };
    let name = |m: &Mob| {
        (
            VILLAGER_TYPES[m.extra.variant as usize],
            horizon_client::mobs::villager::profession_table().entries()
                [m.extra.profession.index().unwrap_or(0) as usize]
                .id
                .as_str(),
            m.extra.villager_level,
        )
    };
    apply(
        &mut m,
        &[(19, s::VILLAGER_DATA, Value::Ids(vec![desert, farmer, 2]))],
    );
    assert_eq!(name(&m), ("desert", "farmer", 2));
    // A job taken later: only the profession and the level change.
    apply(
        &mut m,
        &[(19, s::VILLAGER_DATA, Value::Ids(vec![desert, librarian, 5]))],
    );
    assert_eq!(name(&m), ("desert", "librarian", 5));
    apply(
        &mut m,
        &[(
            19,
            s::VILLAGER_DATA,
            Value::Ids(vec![desert, librarian, 123456]),
        )],
    );
    assert_eq!(name(&m), ("desert", "librarian", 123456));
    // A zombie villager's data comes after Zombie's four entries.
    let mut z = mob("minecraft:zombie_villager").unwrap();
    apply(
        &mut z,
        &[(21, s::VILLAGER_DATA, Value::Ids(vec![desert, farmer, 3]))],
    );
    assert_eq!(name(&z), ("desert", "farmer", 3));
}

#[test]
fn the_mob_flags_drive_the_aggressive_poses() {
    let Some(mut m) = mob("minecraft:skeleton") else {
        return;
    };
    apply(&mut m, &[(15, s::BYTE, Value::Byte(2 | 4))]);
    assert!(m.ai.aggressive && m.extra.left_handed && !m.no_ai);
    apply(&mut m, &[(15, s::BYTE, Value::Byte(0))]);
    assert!(!m.ai.aggressive && !m.extra.left_handed);
}

#[test]
fn the_living_flags_start_and_stop_a_mob_using_an_item() {
    let Some(mut m) = mob("minecraft:skeleton") else {
        return;
    };
    apply(&mut m, &[(8, s::BYTE, Value::Byte(1))]);
    assert_eq!(m.extra.using_item, 1);
    assert!(!m.extra.using_off_hand);
    // Using in the off hand: bit 0 for the use, bit 1 for the hand.
    apply(&mut m, &[(8, s::BYTE, Value::Byte(3))]);
    assert_eq!(m.extra.using_item, 1);
    assert!(m.extra.using_off_hand);
    // LivingEntity.stopUsingItem clears bit 0 only, so the stop of an
    // off-hand use arrives as 2.
    apply(&mut m, &[(8, s::BYTE, Value::Byte(2))]);
    assert_eq!(m.extra.using_item, 0);
    assert!(m.extra.using_off_hand);
    apply(&mut m, &[(8, s::BYTE, Value::Byte(0))]);
    assert_eq!(m.extra.using_item, 0);
}

/// LivingEntity.DATA_ARROW_COUNT_ID and DATA_STINGER_COUNT_ID of another
/// player, which ArrowLayer and BeeStingerLayer draw, and of a mob.
#[test]
fn stuck_arrows_and_stingers_are_kept() {
    for kind in ["minecraft:player", "minecraft:zombie"] {
        let Some(mut m) = mob(kind) else {
            return;
        };
        apply(&mut m, &[(12, s::INT, Value::Int(4))]);
        apply(&mut m, &[(13, s::INT, Value::Int(2))]);
        assert_eq!((m.extra.stuck.arrows, m.extra.stuck.stingers), (4, 2));
        apply(&mut m, &[(12, s::INT, Value::Int(0))]);
        assert_eq!((m.extra.stuck.arrows, m.extra.stuck.stingers), (0, 2));
    }
}

#[test]
fn a_pillager_charges_and_a_spellcaster_casts() {
    let Some(mut p) = mob("minecraft:pillager") else {
        return;
    };
    apply(&mut p, &[(17, s::BOOLEAN, Value::Bool(true))]);
    assert!(p.extra.flag);
    let mut e = mob("minecraft:evoker").unwrap();
    apply(&mut e, &[(17, s::BYTE, Value::Byte(2))]);
    assert_eq!(e.extra.variant2, 2);
}

#[test]
fn a_mannequin_exists_and_takes_its_profile() {
    let Some(mut m) = mob("minecraft:mannequin") else {
        return;
    };
    assert_eq!(&*m.kind.id, "minecraft:mannequin");
    let profile = horizon_protocol::entity_data::Profile {
        name: Some("Gommunity".into()),
        uuid: Some(1),
        ..Default::default()
    };
    apply(
        &mut m,
        &[(
            17,
            s::RESOLVABLE_PROFILE,
            Value::Profile(Box::new(profile.clone())),
        )],
    );
    assert_eq!(m.profile, Some(profile));
}

/// `Ocelot.DATA_TRUSTING` (after AgeableMob's two).
#[test]
fn an_ocelot_takes_its_trusting_flag() {
    let Some(mut m) = mob("minecraft:ocelot") else {
        return;
    };
    assert!(!m.extra.trusting);
    apply(&mut m, &[(18, s::BOOLEAN, Value::Bool(true))]);
    assert!(m.extra.trusting);
    apply(&mut m, &[(18, s::BOOLEAN, Value::Bool(false))]);
    assert!(!m.extra.trusting);
}

/// `Mannequin.DATA_IMMOVABLE` and `DATA_DESCRIPTION`: the default component is the default
/// description, an empty one hides it, any other is the server's own.
#[test]
fn a_mannequin_takes_its_immovable_flag_and_description() {
    use horizon_client::mobs::MannequinDescription as D;
    let Some(mut m) = mob("minecraft:mannequin") else {
        return;
    };
    assert_eq!(
        (m.extra.immovable, m.extra.description.clone()),
        (false, D::Default)
    );
    let own = horizon_protocol::text::literal("Guard");
    apply(
        &mut m,
        &[
            (18, s::BOOLEAN, Value::Bool(true)),
            (19, s::OPTIONAL_COMPONENT, Value::OptText(Some(own.clone()))),
        ],
    );
    assert_eq!(
        (m.extra.immovable, m.extra.description.clone()),
        (true, D::Custom(own))
    );
    apply(&mut m, &[(19, s::OPTIONAL_COMPONENT, Value::OptText(None))]);
    assert_eq!(m.extra.description, D::Hidden);
    let default = D::Default.component();
    apply(
        &mut m,
        &[(19, s::OPTIONAL_COMPONENT, Value::OptText(default))],
    );
    assert_eq!(m.extra.description, D::Default);
}

/// `LivingEntity.getDimensions`: the pose's box times `minecraft:scale` —
/// a lobby's giant fake player is clickable on its visible body, not only
/// on the unscaled box at its feet.
#[test]
fn a_scaled_fake_player_gets_a_scaled_box() {
    for kind in ["minecraft:player", "minecraft:mannequin"] {
        let Some(mut m) = mob(kind) else {
            continue;
        };
        let (w, h, e) = m.dims();
        assert!(
            (w - 0.6).abs() < 1e-6 && (h - 1.8).abs() < 1e-6 && (e - 1.62).abs() < 1e-5,
            "{kind}: {w}x{h}x{e}"
        );
        m.extra.model_scale = 4.0;
        let (w, h, e) = m.dims();
        assert!(
            (w - 2.4).abs() < 1e-6 && (h - 7.2).abs() < 1e-6 && (e - 6.48).abs() < 1e-5,
            "{kind} scaled: {w}x{h}x{e}"
        );
    }
}

/// #4548: SulfurCube.MAX_FUSE (19, after AbstractCubeMob.ID_SIZE) copies into
/// the fuse the client ticks for swell; its default, -1, is not primed
/// (`isPrimed`: fuse >= 0). FROM_BUCKET is 20 (#13721).
#[test]
fn sulfur_cube_max_fuse_sets_the_client_fuse() {
    use horizon_client::mobs::sulfur_cube::{fuse, primed};
    let Some(mut m) = mob("minecraft:sulfur_cube") else {
        return;
    };
    assert_eq!(m.extra.counter2, 0);
    apply(&mut m, &[(19, s::INT, Value::Int(40))]);
    assert_eq!(fuse(&m), 40);
    assert!(primed(&m));
    apply(&mut m, &[(19, s::INT, Value::Int(0))]);
    // Last fuse tick: still primed at 0 until the server removes it.
    assert_eq!(fuse(&m), 0);
    apply(&mut m, &[(19, s::INT, Value::Int(-1))]);
    assert!(!primed(&m));
    // `onSyncedDataUpdated` copies MAX_FUSE verbatim, below -1 included.
    apply(&mut m, &[(19, s::INT, Value::Int(-50))]);
    assert_eq!(fuse(&m), -50);
    assert!(!primed(&m));
    apply(&mut m, &[(20, s::BOOLEAN, Value::Bool(true))]);
    assert!(!primed(&m));
}

/// `Pig.onSyncedDataUpdated` and `Strider.onSyncedDataUpdated`: a synced
/// `DATA_BOOST_TIME` (index 18, after AgeableMob's two) calls
/// `ItemBasedSteering.onSynced`. Boosting starts, `boostTime` is 0, and
/// the total is the int (`boost()`'s minimum is 140). The next
/// `tickBoost` then `boostFactor` is `1 + 1.15 * sin(boostTime / total * PI)`.
#[test]
fn a_synced_boost_starts_the_client_timer() {
    use horizon_core::geometry::trig::Mth;
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};

    let root = std::env::temp_dir().join(format!("horizon-boost-sync-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("entity-types.json"),
        r#"{"minecraft:pig": {}, "minecraft:strider": {}}"#,
    )
    .unwrap();
    fs::write(
        root.join("entity-models.json"),
        r#"{"minecraft:pig#main": {}, "minecraft:strider#main": {}}"#,
    )
    .unwrap();
    fs::write(
        root.join("attributes.json"),
        format!(
            r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
            horizon_core::version::DATA_VERSION
        ),
    )
    .unwrap();
    let mut types = MobTypes::load(&root).unwrap();
    fs::remove_dir_all(root).unwrap();

    let context = LoadContext::new(
        DataLoadOrigin::ClientPreload,
        Arc::new(LoadInputs::new(Default::default(), Default::default())),
        [],
    )
    .loop_context(LoopSide::Client, []);

    // ItemBasedSteering: 140 is the shortest boost, and 1.15 in boostFactor.
    const TOTAL: i32 = 140;
    const FACTOR: f32 = 1.15;
    for (kind, steer) in [
        ("minecraft:pig", 0.225_f64),
        ("minecraft:strider", 0.55_f64),
    ] {
        let t = Arc::new(types.types.remove(kind).unwrap());
        let mut m = Mob::new(1, t, horizon_core::geometry::Vec3::ZERO, 0.0);
        m.attrs.speed = 0.25;
        m.extra.set_saddled(true);
        m.extra.counter = 5;
        m.extra.counter2 = 3;
        // The next entry (pig variant, strider suffocating) is not the boost.
        apply(&mut m, &[(19, s::INT, Value::Int(TOTAL))]);
        assert_eq!((m.extra.counter, m.extra.counter2), (5, 3), "{kind}");
        apply(&mut m, &[(18, s::INT, Value::Int(TOTAL))]);
        assert_eq!(m.extra.counter, 0, "{kind}: onSynced sets boostTime to 0");
        assert_eq!(m.extra.counter2, TOTAL, "{kind}: the synced total");
        m.rider = Some(equine::Rider {
            steer: true,
            ..Default::default()
        });
        equine::ridden_step(&mut m, &context, None);
        // tickBoost post-increments, then boostFactor reads boostTime 1.
        let boost = 1.0 + FACTOR * (1.0_f32 / TOTAL as f32 * std::f32::consts::PI).msin();
        let expected = (0.25_f64 * steer) as f32 * boost;
        assert_eq!(m.extra.counter, 1, "{kind}");
        assert!(
            (m.ai.speed - expected).abs() < 1.0e-5,
            "{kind}: {} != {expected}",
            m.ai.speed
        );
    }
}
