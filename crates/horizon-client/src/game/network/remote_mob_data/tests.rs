use horizon_client::{
    lan::entity::{Entities, EntityState, Riding, Tracker, Viewer},
    mobs::{Mob, Species, raider},
};
use horizon_protocol::{
    buf::Reader,
    entity_data::{Value, serializer as s},
    packets::play::Clientbound,
    registry::Builtin,
};
use std::sync::Arc;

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
