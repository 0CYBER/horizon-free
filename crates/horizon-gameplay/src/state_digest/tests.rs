use super::dump::{be_bookkeeping, tag_json};
use super::hashing::{
    PlayerDigestEntry, RetainedDigestEntry, SeatDigestEntry, SeatSlotDigest, hash_players,
    hash_retained, hash_seats,
};
use super::tape::{
    TapeReplay, TapeSegment, lcg_steps, parse_tape, tape_divergence, tick0_unserved,
};
use horizon_client_core::who::Who;
use horizon_core::nbt::{Compound, Tag};
use horizon_core::random::{LegacyRandom, RandomSource as _};

fn advanced(seed: i64, steps: usize) -> u64 {
    let mut random = LegacyRandom::new(seed);
    for _ in 0..steps {
        random.next_int();
    }
    random.state()
}

fn segment(from: u64, to: u64, steps: u64, cum_before: u64) -> TapeSegment {
    TapeSegment {
        from: Some((from, None)),
        to: (to, None),
        steps: Some(steps),
        cum_before: Some(cum_before),
    }
}

#[test]
fn lcg_steps_counts_primitive_draws() {
    let start = LegacyRandom::new(42).state();
    assert_eq!(lcg_steps(start, start, 10), Some(0));
    assert_eq!(lcg_steps(start, advanced(42, 3), 10), Some(3));
    assert_eq!(lcg_steps(start, advanced(42, 3), 2), None);
    assert_eq!(lcg_steps(start, LegacyRandom::new(43).state(), 5), None);
}

#[test]
fn tape_divergence_names_the_first_divergent_draw() {
    let start = LegacyRandom::new(42).state();
    let seg = segment(start, advanced(42, 5), 5, 100);
    // Horizon stopped two draws early: the first missing draw is index 100 + 3.
    assert!(tape_divergence(&seg, (advanced(42, 3), None)).contains("draw index 103"));
    // Horizon drew one extra: the first extra draw is index 100 + 5.
    assert!(tape_divergence(&seg, (advanced(42, 6), None)).contains("draw index 105"));
    // Same LCG walk, only the cached gaussian differs.
    let mut seg = seg;
    seg.to = (seg.to.0, Some(7));
    assert!(tape_divergence(&seg, (seg.to.0, None)).contains("cached gaussian differs"));
}

#[test]
fn reseeded_segment_names_state_divergence_not_gaussian() {
    let start = LegacyRandom::new(42).state();
    // A reseeded segment: taped end state is 5 steps on, but its step count is unknown.
    let mut seg = segment(start, advanced(42, 5), 5, 100);
    seg.steps = None;
    // Horizon reached a different state in 3 steps: a state divergence, not a gaussian one.
    let text = tape_divergence(&seg, (advanced(42, 3), None));
    assert!(
        text.contains("horizon state after 3 primitive steps differs"),
        "{text}"
    );
    assert!(text.contains("reseeded"), "{text}");
    assert!(!text.contains("cached gaussian differs"), "{text}");
    // Same end state, only the cached gaussian differs: that is the gaussian divergence.
    seg.to = (seg.to.0, Some(7));
    let text = tape_divergence(&seg, (seg.to.0, None));
    assert!(text.contains("cached gaussian differs"), "{text}");
    assert!(!text.contains("differs from the taped end state"), "{text}");
}

#[test]
fn parse_tape_keys_segments_and_cumulates_steps() {
    let start = LegacyRandom::new(42).state();
    let mid = advanced(42, 2);
    let end = advanced(42, 5);
    let text = format!(
        "{{\"base_tick\":9,\"dimension\":\"minecraft:overworld\",\"type\":\"header\",\"version\":1}}\n\
         {{\"dimension\":\"minecraft:overworld\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"type\":\"segment\",\"version\":1}}\n\
         {{\"dimension\":\"minecraft:overworld\",\"from\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"source\":\"level\",\"steps\":2,\"tick\":1,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{mid}}},\"type\":\"segment\",\"version\":1}}\n\
         {{\"dimension\":\"minecraft:overworld\",\"from\":{{\"cached_gaussian_bits\":null,\"state\":{mid}}},\"source\":\"level\",\"steps\":3,\"tick\":2,\"to\":{{\"cached_gaussian_bits\":9,\"state\":{end}}},\"type\":\"segment\",\"version\":1}}\n"
    );
    let tape = parse_tape(&text).unwrap();
    assert_eq!(tape.dimension, "minecraft:overworld");
    assert_eq!(tape.max_tick, 2);
    assert_eq!(tape.segments[&(1, "level".to_string())].steps, Some(2));
    assert_eq!(tape.segments[&(2, "level".to_string())].cum_before, Some(2));
    assert_eq!(tape.segments[&(2, "level".to_string())].to, (end, Some(9)));
    assert!(parse_tape("{\"version\":2}\n").is_err());
    let two_dims = format!(
        "{text}{{\"dimension\":\"minecraft:the_nether\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{start}}},\"type\":\"segment\",\"version\":1}}\n"
    );
    assert!(
        parse_tape(&two_dims)
            .unwrap_err()
            .contains("one dimension per tape")
    );
    // A state above the 48-bit maximum is rejected, not masked by restore.
    let too_big = format!(
        "{{\"dimension\":\"minecraft:overworld\",\"from\":null,\"source\":\"level\",\"steps\":null,\"tick\":0,\"to\":{{\"cached_gaussian_bits\":null,\"state\":{}}},\"type\":\"segment\",\"version\":1}}\n",
        1u64 << 48
    );
    assert!(
        parse_tape(&too_big).unwrap_err().contains("48-bit"),
        "{}",
        parse_tape(&too_big).unwrap_err()
    );
}

#[test]
fn tick0_unserved_names_sources_the_load_did_not_restore() {
    let start = LegacyRandom::new(42).state();
    let mut tape = TapeReplay {
        dimension: "minecraft:overworld".to_string(),
        base: 0,
        segments: [
            ((0, "level".to_string()), segment(start, start, 0, 0)),
            ((0, "entity:a".to_string()), segment(start, start, 0, 0)),
            ((0, "entity:b".to_string()), segment(start, start, 0, 0)),
            ((0, "entity:c".to_string()), segment(start, start, 0, 0)),
            ((1, "entity:d".to_string()), segment(start, start, 0, 0)),
        ]
        .into_iter()
        .collect(),
        sources: Default::default(),
        max_tick: 1,
        last_processed: 0,
        exhausted_recorded: false,
        missing_uuid_recorded: false,
        mismatches: Vec::new(),
        unavailable: Vec::new(),
        unavailable_recorded: Default::default(),
    };
    tape.sources = tape.segments.keys().map(|(_, s)| s.clone()).collect();
    let restored: std::collections::HashSet<String> = ["level".to_string(), "entity:a".to_string()]
        .into_iter()
        .collect();
    let no_random: std::collections::HashSet<String> =
        ["entity:b".to_string()].into_iter().collect();
    let unserved = tick0_unserved(&tape, &restored, &no_random);
    // entity:b keeps no own random and entity:c is not held; the tick-1 source is not tick 0's.
    assert_eq!(unserved.len(), 2, "{unserved:?}");
    assert!(unserved[0].1.contains("source=entity:b"), "{unserved:?}");
    assert!(unserved[0].1.contains("no own random"), "{unserved:?}");
    assert!(unserved[1].1.contains("source=entity:c"), "{unserved:?}");
    assert!(
        unserved[1].1.contains("holds no such source"),
        "{unserved:?}"
    );
}

fn sample_player(uuid: u128, name: &str, vehicle: Option<u32>) -> PlayerDigestEntry {
    PlayerDigestEntry {
        sort_key: (1, uuid, uuid as i32, 1),
        label: format!("guest:{uuid:032x}"),
        name: name.to_owned(),
        entity_id: uuid as i32,
        placed: true,
        dead: false,
        death_time: 0,
        game_mode: 0,
        ticks: 10,
        pos: [1.0, 64.0, 2.0],
        vel: [0.0, 0.0, 0.0],
        rot: [90.0, 0.0, 90.0],
        on_ground: true,
        is_passenger: vehicle.is_some(),
        flags: 0,
        fire_ticks: -20,
        air: 300,
        fall_distance: 0.0,
        health: 20.0,
        absorption: 0.0,
        food: 20,
        saturation: 5.0,
        xp_level: 0,
        xp_total: 0,
        score: 0,
        vehicle,
        vehicle_order: 1,
        random: Some((42, None)),
    }
}

#[test]
fn players_digest_is_order_independent_and_localizes_changes() {
    let mut a = vec![
        sample_player(2, "Bob0", None),
        sample_player(1, "Alice0", Some(10)),
    ];
    let mut b = vec![
        sample_player(1, "Alice0", Some(10)),
        sample_player(2, "Bob0", None),
    ];
    let (mut det_a, mut det_b) = (String::new(), String::new());
    assert_eq!(
        hash_players(&mut a, true, &mut det_a),
        hash_players(&mut b, true, &mut det_b)
    );
    assert_eq!(det_a, det_b);
    assert!(det_a.contains("  p guest:00000000000000000000000000000001 "));

    // Changing one player's ticks changes the hash and only that player's detail line.
    b[1].ticks = 11;
    let mut det_changed = String::new();
    let before = hash_players(&mut a, false, &mut String::new());
    let after = hash_players(&mut b, true, &mut det_changed);
    assert_ne!(before, after);
    let lines_a: Vec<&str> = det_a.lines().collect();
    let lines_c: Vec<&str> = det_changed.lines().collect();
    assert_eq!(lines_a[0], lines_c[0]);
    assert_ne!(lines_a[1], lines_c[1]);
    assert!(lines_c[1].contains("ticks=11"));
}

#[test]
fn seats_digest_is_order_independent_and_localizes_seat_and_owner_changes() {
    let make = |owner_vehicle: Option<u32>, seat_order: i64| {
        vec![
            SeatDigestEntry::ProjectileOwner {
                id: 50,
                owner: Some(Who::Player),
                owner_vehicle,
                owner_uuid: None,
                guest: Some(1),
            },
            SeatDigestEntry::PlayerSeat {
                player: "guest:00000000000000000000000000000001".to_owned(),
                vehicle: 20,
                order: seat_order,
            },
            SeatDigestEntry::PassengerSlots {
                vehicle: 20,
                slots: vec![SeatSlotDigest::Live(30), SeatSlotDigest::Saved(0x1234)],
            },
            SeatDigestEntry::MobSeat {
                id: 30,
                mount: Some(20),
                order: 1,
                rider: None,
            },
            SeatDigestEntry::MobOwner {
                id: 30,
                owner: [1, 2, 3, 4],
            },
        ]
    };
    let mut a = make(Some(20), 2);
    let mut b = make(Some(20), 2);
    b.reverse();
    let (mut det_a, mut det_b) = (String::new(), String::new());
    assert_eq!(
        hash_seats(&mut a, true, &mut det_a),
        hash_seats(&mut b, true, &mut det_b)
    );
    assert_eq!(det_a, det_b);

    let mut changed_order = make(Some(20), 1);
    assert_ne!(
        hash_seats(&mut a, false, &mut String::new()),
        hash_seats(&mut changed_order, false, &mut String::new())
    );
    let mut changed_owner = make(Some(21), 2);
    let mut det_owner = String::new();
    assert_ne!(
        hash_seats(&mut a, false, &mut String::new()),
        hash_seats(&mut changed_owner, true, &mut det_owner)
    );
    assert!(det_owner.contains("s proj_owner:50"));
    assert!(det_owner.contains("owner_vehicle=Some(21)"));

    // A retained/live mob owner change (the MobOwner entry the collector
    // builds from `mobs` and from `persist.off_level`) must also diverge.
    let mut changed_mob_owner = make(Some(20), 2);
    for entry in changed_mob_owner.iter_mut() {
        if let SeatDigestEntry::MobOwner { owner, .. } = entry {
            *owner = [5, 6, 7, 8];
        }
    }
    let mut det_mob_owner = String::new();
    assert_ne!(
        hash_seats(&mut a, false, &mut String::new()),
        hash_seats(&mut changed_mob_owner, true, &mut det_mob_owner)
    );
    assert!(det_mob_owner.contains("s mob_owner:30"));
}

#[test]
fn retained_digest_is_order_independent_and_detects_off_level_changes() {
    let make = |removed: bool| {
        vec![
            RetainedDigestEntry::PendingRemoval("Mob(9)".to_owned()),
            RetainedDigestEntry::RemovedVehicle {
                id: 7,
                kind: "boat",
                native_type: "minecraft:oak_boat".to_owned(),
                pos: [3.0, 64.0, 4.0],
                vel: [0.0; 3],
                rot: [0.0; 2],
            },
            RetainedDigestEntry::OffLevel {
                id: 8,
                kind: "mob",
                native_type: "minecraft:zombie".to_owned(),
                pos: [3.0, 64.5, 4.0],
                vel: [0.0; 3],
                rot: [0.0; 2],
                health_bits: Some(u64::from(20.0f32.to_bits())),
                removed,
                mount: Some(7),
                vehicle_order: 1,
                random: Some((99, None)),
            },
        ]
    };
    let mut a = make(false);
    let mut b = make(false);
    b.reverse();
    let (mut det_a, mut det_b) = (String::new(), String::new());
    assert_eq!(
        hash_retained(&mut a, true, &mut det_a),
        hash_retained(&mut b, true, &mut det_b)
    );
    assert_eq!(det_a, det_b);

    let mut changed = make(true);
    let mut det_c = String::new();
    assert_ne!(
        hash_retained(&mut a, false, &mut String::new()),
        hash_retained(&mut changed, true, &mut det_c)
    );
    assert!(det_c.contains("r off_level:8"));
    assert!(det_c.contains("removed=true"));
}

#[test]
fn tag_json_keeps_each_numeric_type() {
    let tag = Tag::Compound(Compound::from_iter([
        ("b".into(), Tag::Byte(-2)),
        ("s".into(), Tag::Short(300)),
        ("i".into(), Tag::Int(-70000)),
        ("l".into(), Tag::Long(5_000_000_000)),
        ("f".into(), Tag::Float(1.5f32.to_bits())),
        ("d".into(), Tag::Double(2.5f64.to_bits())),
        ("nan".into(), Tag::Double(f64::NAN.to_bits())),
        ("text".into(), Tag::String("stone".into())),
        ("list".into(), Tag::List(vec![Tag::Int(1), Tag::Int(2)])),
        ("bytes".into(), Tag::ByteArray(vec![1, 0xff])),
        ("ints".into(), Tag::IntArray(vec![3])),
        ("longs".into(), Tag::LongArray(vec![4])),
    ]));
    assert_eq!(
        serde_json::to_string(&tag_json(&tag)).unwrap(),
        "{\"$c\":{\"b\":{\"$b\":-2},\"bytes\":{\"$ba\":[1,-1]},\"d\":{\"$d\":2.5},\"f\":{\"$f\":1.5},\
         \"i\":{\"$i\":-70000},\"ints\":{\"$ia\":[3]},\"l\":{\"$l\":5000000000},\"list\":{\"$list\":[{\"$i\":1},{\"$i\":2}]},\
         \"longs\":{\"$la\":[4]},\"nan\":{\"$d\":null},\"s\":{\"$s\":300},\"text\":{\"$str\":\"stone\"}}}"
    );
}

#[test]
fn block_entity_bookkeeping_is_stripped() {
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:chest".into())),
        ("x", Tag::Int(1)),
        ("y", Tag::Int(2)),
        ("z", Tag::Int(3)),
        ("keepPacked", Tag::Byte(0)),
        ("Items", Tag::List(vec![])),
    ]);
    let (id, data) = be_bookkeeping(&tag);
    assert_eq!(id, "minecraft:chest");
    assert_eq!(
        serde_json::to_string(&data).unwrap(),
        "{\"$c\":{\"Items\":{\"$list\":[]}}}"
    );
}
