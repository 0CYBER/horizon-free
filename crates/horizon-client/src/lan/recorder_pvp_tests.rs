use super::*;
use std::time::Duration;

#[test]
fn v12_combat_events_and_combatants_roundtrip_and_reconstruct_fight() {
    use horizon_world::registry::BlockStateId as S;
    use std::sync::Arc;
    let dim = "minecraft:overworld";
    let (send, recv) = std::sync::mpsc::sync_channel(16);
    let mut cfg = config();
    cfg.before_seconds = 10;
    cfg.after_seconds = 2;
    cfg.record_pvp_deaths = true;
    let mut r = Recorder::with_sender(cfg, send);
    let mut world = crate::world::World::new(S(0), 0);
    for cx in -1..=1 {
        for cz in -1..=1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    r.heard_blocks(dim, &mut world);

    // Register two players (conn 1 = Alice, conn 2 = Bob) with keyframes and turns.
    let mut r1 = Ring::new(0xAAAA, "Alice", dim);
    r1.entity_id = 101;
    r1.keyframe(
        Keyframe {
            seq: r.seq,
            ..keyframe(0, 10)
        },
        false,
    );
    let mut r2 = Ring::new(0xBBBB, "Bob", dim);
    r2.entity_id = 202;
    r2.keyframe(
        Keyframe {
            seq: r.seq,
            ..keyframe(0, 10)
        },
        false,
    );
    r.rings.insert(1, r1);
    r.rings.insert(2, r2);

    // Baseline vitals + equipment (offhand totem for Bob).
    r.vitals(1, 0, 20.0, 0.0);
    r.vitals(2, 0, 20.0, 4.0);
    r.equip(
        2,
        0,
        [
            Some(("minecraft:netherite_helmet", 1)),
            Some(("minecraft:netherite_chestplate", 1)),
            Some(("minecraft:netherite_leggings", 1)),
            Some(("minecraft:netherite_boots", 1)),
            Some(("minecraft:totem_of_undying", 1)),
        ],
        EquipSwapCause::Other,
    );

    let push_turn = |r: &mut Recorder, conn: u32, tick: u64, pos: [f64; 3]| {
        let step = Step {
            seq: r.seq,
            tick,
            ops: Vec::new(),
            turn: crate::lan::prediction::turn::Turn {
                held: false,
                waiting: false,
                position: pos,
                tolerance: 0.03,
                blatant_speed: 0.25,
            },
            sync: Sync::default(),
            mod_boxes: Vec::new(),
            server: None,
            over: None,
            turned: crate::lan::prediction::turn::Turned {
                fresh: false,
                plays: 0,
            },
            played: Vec::new(),
            excuse: None,
        };
        let mut w = window::codec::W::default();
        window::put_step(&mut w, &step);
        let seq = r.seq;
        r.rings
            .get_mut(&conn)
            .unwrap()
            .push(seq, tick, [pos; 2], &w.0);
        r.seq += 1;
    };

    let bob_part = Participant {
        uuid: 0xBBBB,
        name: "Bob".into(),
        entity_id: 202,
    };
    let alice_part = Participant {
        uuid: 0xAAAA,
        name: "Alice".into(),
        entity_id: 101,
    };

    // Tick 10: Alice places obsidian at [5, 70, 5] (covered by COMBAT_ACROSS = 5) and places an end crystal on it.
    push_turn(&mut r, 1, 10, [0.5, 70.0, 0.5]);
    push_turn(&mut r, 2, 10, [3.5, 70.0, 3.5]);
    world.set(5, 70, 5, S(49)).unwrap();
    r.heard_blocks(dim, &mut world);
    r.combat_event(
        1,
        10,
        CombatEventKind::CrystalPlace {
            crystal_id: 9001,
            pos: [5.5, 71.0, 5.5],
            support: [5, 70, 5],
            placer_uuid: Some(0xAAAA),
            placer_entity: Some(101),
        },
        Some([5, 70, 5]),
        None,
    );
    r.combat_event(
        2,
        10,
        CombatEventKind::CrystalPlace {
            crystal_id: 9001,
            pos: [5.5, 71.0, 5.5],
            support: [5, 70, 5],
            placer_uuid: Some(0xAAAA),
            placer_entity: Some(101),
        },
        Some([5, 70, 5]),
        Some(alice_part.clone()),
    );
    r.combatants(
        1,
        10,
        vec![CombatantState {
            entity_id: 202,
            uuid: 0xBBBB,
            pos: [3.5, 70.0, 3.5],
            vel: [0.0, 0.0, 0.0],
            yaw: 90.0,
            pitch: 5.0,
            health: 20.0,
            absorption: 4.0,
            state_bits: 0b10010,
        }],
        vec![CrystalState {
            entity_id: 9001,
            pos: [5.5, 71.0, 5.5],
        }],
    );

    // Tick 12: Alice attacks the crystal with yaw/pitch, crystal detonates, Bob takes damage,
    // pops offhand totem, health changes, and swaps in a new offhand totem.
    push_turn(&mut r, 1, 12, [0.5, 70.0, 0.5]);
    push_turn(&mut r, 2, 12, [3.5, 70.0, 3.5]);
    r.combat_event(
        1,
        12,
        CombatEventKind::Attack {
            target_id: 9001,
            target_uuid: None,
            target_kind: "minecraft:end_crystal".into(),
            target_pos: Some([5.5, 71.0, 5.5]),
            attacker_pos: [0.5, 70.0, 0.5],
            yaw: -45.0,
            pitch: 12.5,
            jab: false,
        },
        Some([5, 71, 5]),
        None,
    );
    for (conn, other) in [(1, None), (2, Some(alice_part.clone()))] {
        r.combat_event(
            conn,
            12,
            CombatEventKind::CrystalDetonate {
                crystal_id: 9001,
                pos: [5.5, 71.0, 5.5],
                direct_blast: true,
                actor_uuid: Some(0xAAAA),
                actor_entity: Some(101),
            },
            Some([5, 71, 5]),
            other,
        );
    }
    r.combat_event(
        2,
        12,
        CombatEventKind::Damage {
            source: "player_explosion".into(),
            amount: 28.0,
            attacker_id: Some(101),
            attacker_uuid: Some(0xAAAA),
            direct_id: Some(9001),
            victim_pos: [3.5, 70.0, 3.5],
        },
        Some([3, 70, 3]),
        Some(alice_part.clone()),
    );
    r.note_combatant(1, 12, bob_part.clone());
    r.combat_event(
        2,
        12,
        CombatEventKind::TotemPop {
            pos: [3.5, 70.0, 3.5],
            hand: 1,
            client_tick: 120,
        },
        Some([3, 70, 3]),
        None,
    );
    r.vitals(2, 12, 1.0, 4.0);
    r.equip(
        2,
        12,
        [
            Some(("minecraft:netherite_helmet", 1)),
            Some(("minecraft:netherite_chestplate", 1)),
            Some(("minecraft:netherite_leggings", 1)),
            Some(("minecraft:netherite_boots", 1)),
            None,
        ],
        EquipSwapCause::TotemConsume,
    );
    r.equip(
        2,
        13,
        [
            Some(("minecraft:netherite_helmet", 1)),
            Some(("minecraft:netherite_chestplate", 1)),
            Some(("minecraft:netherite_leggings", 1)),
            Some(("minecraft:netherite_boots", 1)),
            Some(("minecraft:totem_of_undying", 1)),
        ],
        EquipSwapCause::SwapOffhand,
    );

    // Tick 15: Bob dies to Alice's second blast; both Alice and Bob's windows trigger with one fight_id.
    push_turn(&mut r, 1, 15, [0.5, 70.0, 0.5]);
    push_turn(&mut r, 2, 15, [3.5, 70.0, 3.5]);
    assert!(r.has_recent_pvp(2, 15));
    r.pvp_death(PvpDeath {
        victim_conn: 2,
        tick: 15,
        pos: [3.5, 70.0, 3.5],
        killer_uuid: Some(0xAAAA),
        killer_entity: Some(101),
        damage_type: "player_explosion",
        nearby_conns: &[1],
    });

    // Overlapping anticheat flag on Alice at tick 20 extends her existing window instead of creating a duplicate.
    r.flag(1, "combat_reach", 2.0, 5.0, false, false, 20, true);

    // Advance past both windows' `until` (tick 15+40=55, 20+40=60), draining one per tick.
    let levels = [Level { dim, world: &world }];
    let name = |s: u32| Some((format!("minecraft:b{s}"), Vec::new()));
    for tick in 55..=65 {
        r.tick_end(tick, &levels, |_| true, name);
    }

    let mut windows: Vec<Window> = recv.try_iter().collect();
    assert_eq!(windows.len(), 2, "both Alice and Bob persisted");
    windows.sort_by(|a, b| a.name.cmp(&b.name));
    let (alice_w, bob_w) = (&windows[0], &windows[1]);
    assert_eq!(alice_w.name, "Alice");
    assert_eq!(bob_w.name, "Bob");
    assert!(alice_w.fight_id.is_some());
    assert_eq!(
        alice_w.fight_id, bob_w.fight_id,
        "shared fight_id across participants"
    );
    assert_eq!(alice_w.participants.len(), 2);
    assert_eq!(bob_w.participants.len(), 2);
    assert_eq!(
        alice_w.flags.len(),
        1,
        "overlapping flag merged into open PvP window"
    );

    let template_attrs = if let Some(v) = crate::test_fixtures::vanilla() {
        PlayerMotion::new(&v.motion, horizon_core::geometry::Vec3::ZERO)
            .unwrap()
            .attributes
    } else {
        let bits = |n: f64| format!("{:016x}", n.to_bits());
        let catalog = std::sync::Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    { "id": "minecraft:max_health", "default": bits(20.0), "min": bits(1.0), "max": bits(1024.0), "syncable": true }
                ],
                "entities": {
                    "minecraft:player": { "minecraft:max_health": bits(20.0) }
                }
            }))
            .unwrap(),
        );
        let next: Box<dyn horizon_world::attributes::live::Identities> = Box::new(|| 1);
        horizon_world::attributes::live::LiveAttributes::new(
            catalog,
            "minecraft:player",
            &[0],
            next,
        )
        .unwrap()
    };
    // Verify wire round-trip and full timeline reconstruction on both windows.
    for w in &windows {
        let bytes = w.to_bytes().unwrap();
        let decoded = Window::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.fight_id, w.fight_id);
        assert_eq!(decoded.participants, w.participants);
        // Existing steps() API remains intact alongside timeline().
        assert_eq!(decoded.steps(&template_attrs).unwrap().len(), 3);
    }

    let alice_tl = Window::from_bytes(&alice_w.to_bytes().unwrap())
        .unwrap()
        .timeline(&template_attrs)
        .unwrap();
    assert_eq!(alice_tl.combatants.len(), 1);
    assert_eq!(alice_tl.combatants[0].crystals[0].entity_id, 9001);
    assert!(alice_tl.combat_events.iter().any(|e| matches!(
        &e.kind,
        CombatEventKind::CrystalPlace {
            crystal_id: 9001,
            ..
        }
    )));
    assert!(alice_tl.combat_events.iter().any(|e| matches!(
        &e.kind,
        CombatEventKind::Attack {
            target_id: 9001,
            yaw,
            pitch,
            ..
        } if (*yaw - (-45.0)).abs() < 1e-4 && (*pitch - 12.5).abs() < 1e-4
    )));
    // Obsidian block change at [5, 70, 5] is captured via COMBAT_ACROSS expansion.
    assert!(
        alice_w.blocks.changes.iter().any(|c| c.1 == [5, 70, 5]),
        "crystal support obsidian change captured in window blocks"
    );

    let bob_tl = Window::from_bytes(&bob_w.to_bytes().unwrap())
        .unwrap()
        .timeline(&template_attrs)
        .unwrap();
    let kinds: Vec<&str> = bob_tl
        .combat_events
        .iter()
        .map(|e| match &e.kind {
            CombatEventKind::CrystalPlace { .. } => "place",
            CombatEventKind::CrystalDetonate { .. } => "detonate",
            CombatEventKind::Attack { .. } => "attack",
            CombatEventKind::Damage { .. } => "damage",
            CombatEventKind::HealthChange { .. } => "health",
            CombatEventKind::EquipSwap { .. } => "equip",
            CombatEventKind::TotemPop { .. } => "totem",
            CombatEventKind::PvpDeath { .. } => "death",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "place", "detonate", "damage", "totem", "health", "equip", "equip", "death"
        ]
    );
}

#[test]
fn store_evicts_oldest_windows_to_respect_max_total_mb() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config();
    cfg.min_free_gb = 0.0;
    cfg.max_mb_per_day = 100.0;
    cfg.max_total_mb = 0.0005; // 500 bytes cap
    let mut store = Store::new(dir.path(), &cfg);
    let now = UNIX_EPOCH + Duration::from_secs(10 * 86_400);

    let p1 = store
        .save("a.acw", &[1u8; 200], now, |_| Some(1 << 30))
        .unwrap();
    let _ = filetime_minus(&p1, Duration::from_secs(120));
    let p2 = store
        .save("b.acw", &[2u8; 200], now, |_| Some(1 << 30))
        .unwrap();
    let _ = filetime_minus(&p2, Duration::from_secs(60));
    assert!(p1.exists() && p2.exists());

    // Saving a 250-byte file exceeds 500 bytes (200+200+250=650), so oldest (`a.acw`) is evicted.
    let p3 = store
        .save("c.acw", &[3u8; 250], now, |_| Some(1 << 30))
        .unwrap();
    assert!(!p1.exists(), "oldest file evicted");
    assert!(p2.exists() && p3.exists(), "newer files kept within cap");

    // A single file larger than max_total is refused cleanly without deleting everything.
    let err = store.save("huge.acw", &[4u8; 600], now, |_| Some(1 << 30));
    assert_eq!(err, Err(Refused::Quota));
    assert!(p2.exists() && p3.exists());
}

fn filetime_minus(path: &Path, ago: Duration) -> std::io::Result<()> {
    let target = SystemTime::now().checked_sub(ago).unwrap_or(UNIX_EPOCH);
    let file = std::fs::File::options().write(true).open(path)?;
    file.set_modified(target)
}

#[test]
fn v12_pvp_overhead_and_storage_measurement() {
    use horizon_world::registry::BlockStateId as S;
    use std::sync::Arc;
    let dim = "minecraft:overworld";
    let (send, recv) = std::sync::mpsc::sync_channel(16);
    let mut cfg = config();
    cfg.before_seconds = 30;
    cfg.after_seconds = 10;
    cfg.max_seconds = 40;
    let mut r = Recorder::with_sender(cfg, send);
    let mut world = crate::world::World::new(S(0), 0);
    for cx in -2..=2 {
        for cz in -2..=2 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    r.heard_blocks(dim, &mut world);
    for conn in 1..=2u32 {
        let mut ring = Ring::new(u128::from(conn), &format!("P{conn}"), dim);
        ring.entity_id = conn as i32;
        ring.keyframe(
            Keyframe {
                seq: r.seq,
                ..keyframe(0, 10)
            },
            false,
        );
        r.rings.insert(conn, ring);
    }

    // Simulate a 40-second (800-tick) intense 1v1 crystal fight: 2 crystals/sec, 4 attacks/sec,
    // 20 Hz combatant snapshots, vitals/equip swaps every second.
    let started = Instant::now();
    for tick in 0..800u64 {
        for conn in 1..=2u32 {
            let x = (conn as f64) * 3.0 + ((tick % 20) as f64) * 0.1;
            let pos = [x, 70.0, 4.0];
            let step = Step {
                seq: r.seq,
                tick,
                ops: Vec::new(),
                turn: crate::lan::prediction::turn::Turn {
                    held: false,
                    waiting: false,
                    position: pos,
                    tolerance: 0.03,
                    blatant_speed: 0.25,
                },
                sync: Sync::default(),
                mod_boxes: Vec::new(),
                server: None,
                over: None,
                turned: crate::lan::prediction::turn::Turned {
                    fresh: false,
                    plays: 0,
                },
                played: Vec::new(),
                excuse: None,
            };
            let mut w = window::codec::W::default();
            window::put_step(&mut w, &step);
            let seq = r.seq;
            if r.rings[&conn].wants_keyframe(tick) {
                r.rings.get_mut(&conn).unwrap().keyframe(
                    Keyframe {
                        seq,
                        ..keyframe(tick, 10)
                    },
                    false,
                );
            }
            r.rings
                .get_mut(&conn)
                .unwrap()
                .push(seq, tick, [pos; 2], &w.0);
            r.seq += 1;
        }
        if tick % 10 == 0 {
            let cid = 1000 + tick as u32;
            r.combat_event(
                1,
                tick,
                CombatEventKind::CrystalPlace {
                    crystal_id: cid,
                    pos: [4.5, 71.0, 4.5],
                    support: [4, 70, 4],
                    placer_uuid: Some(1),
                    placer_entity: Some(1),
                },
                Some([4, 70, 4]),
                None,
            );
            r.combat_event(
                1,
                tick,
                CombatEventKind::CrystalDetonate {
                    crystal_id: cid,
                    pos: [4.5, 71.0, 4.5],
                    direct_blast: true,
                    actor_uuid: Some(1),
                    actor_entity: Some(1),
                },
                Some([4, 71, 4]),
                None,
            );
            r.combat_event(
                2,
                tick,
                CombatEventKind::Damage {
                    source: "player_explosion".into(),
                    amount: 14.0,
                    attacker_id: Some(1),
                    attacker_uuid: Some(1),
                    direct_id: Some(cid),
                    victim_pos: [6.0, 70.0, 4.0],
                },
                Some([6, 70, 4]),
                Some(Participant {
                    uuid: 1,
                    name: "P1".into(),
                    entity_id: 1,
                }),
            );
            r.vitals(2, tick, if tick % 20 == 0 { 6.0 } else { 20.0 }, 4.0);
        }
        if tick % 5 == 0 {
            r.combat_event(
                1,
                tick,
                CombatEventKind::Attack {
                    target_id: 2,
                    target_uuid: Some(2),
                    target_kind: "minecraft:player".into(),
                    target_pos: Some([6.0, 70.0, 4.0]),
                    attacker_pos: [3.0, 70.0, 4.0],
                    yaw: 90.0,
                    pitch: 0.0,
                    jab: false,
                },
                Some([6, 70, 4]),
                Some(Participant {
                    uuid: 2,
                    name: "P2".into(),
                    entity_id: 2,
                }),
            );
        }
        r.combatants(
            1,
            tick,
            vec![CombatantState {
                entity_id: 2,
                uuid: 2,
                pos: [6.0, 70.0, 4.0],
                vel: [0.1, 0.0, 0.0],
                yaw: -90.0,
                pitch: 0.0,
                health: 12.0,
                absorption: 4.0,
                state_bits: 0b10010,
            }],
            vec![CrystalState {
                entity_id: 1000,
                pos: [4.5, 71.0, 4.5],
            }],
        );
    }
    let record_elapsed = started.elapsed();
    let ring_mem = r.memory();
    r.pvp_death(PvpDeath {
        victim_conn: 2,
        tick: 600,
        pos: [6.0, 70.0, 4.0],
        killer_uuid: Some(1),
        killer_entity: Some(1),
        damage_type: "player_explosion",
        nearby_conns: &[1],
    });
    let levels = [Level { dim, world: &world }];
    let name = |s: u32| Some((format!("minecraft:b{s}"), Vec::new()));
    let make_start = Instant::now();
    for tick in 800..805 {
        r.tick_end(tick, &levels, |_| true, name);
    }
    let make_elapsed = make_start.elapsed();
    let windows: Vec<Window> = recv.try_iter().collect();
    assert_eq!(windows.len(), 2);
    let pack_start = Instant::now();
    let sizes: Vec<usize> = windows
        .iter()
        .map(|w| w.to_bytes().unwrap().len())
        .collect();
    let pack_elapsed = pack_start.elapsed();
    println!(
        "PvP 40s 2-player bench: record_800_ticks={record_elapsed:?} ({:.2} us/tick), ring_mem={} KiB, build_2_windows={make_elapsed:?}, gz_fast_2_windows={pack_elapsed:?}, sizes={sizes:?} bytes",
        record_elapsed.as_secs_f64() * 1e6 / 800.0,
        ring_mem / 1024,
    );
    // Sanity bounds: compressed 40s intense crystal PvP window stays compact (< 256 KiB each).
    for &sz in &sizes {
        assert!(sz < 256 * 1024, "unexpectedly large PvP window: {sz} bytes");
    }
}

#[test]
fn only_a_hit_counts_as_pvp_and_a_linking_death_joins_two_fights() {
    let dim = "minecraft:overworld";
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    let mut r = Recorder::with_sender(config(), send);
    for conn in 1..=3u32 {
        let mut ring = Ring::new(u128::from(conn), "Player", dim);
        ring.keyframe(keyframe(0, 10), false);
        r.rings.insert(conn, ring);
    }
    let who = |conn: u32| Participant {
        uuid: u128::from(conn),
        name: "Player".into(),
        entity_id: conn as i32,
    };
    // An attack attempt names a combatant, but nobody was hit.
    r.note_combatant(1, 10, who(2));
    assert!(!r.has_recent_pvp(1, 10));
    r.note_hit(1, 10, who(2));
    assert!(r.has_recent_pvp(1, 10));

    for (conn, id) in [(1, 7), (2, 7), (3, 9)] {
        r.rings.get_mut(&conn).unwrap().trigger_with(
            "pvp_death",
            10,
            &config(),
            None,
            Some(id),
            &[],
        );
    }
    let joined = r.join_fights(&[3, 1]);
    for conn in 1..=3 {
        let open = r.rings[&conn].open.as_ref().unwrap();
        assert_eq!(open.fight_id, Some(joined), "conn {conn}");
    }
}

#[test]
fn a_rejected_attack_keeps_nothing_of_its_target() {
    use crate::lan::hub::tests::{add_alice, hub_with_a_guest};
    let (mut hub, _rx) = hub_with_a_guest();
    let _alice = add_alice(&mut hub);
    let dir = tempfile_dir("rejected");
    let mut settings = horizon_anticheat::Config {
        log: String::new(),
        ..Default::default()
    };
    settings.recorder.enabled = true;
    settings.recorder.dir = dir.to_string_lossy().into_owned();
    hub.set_anticheat(settings);
    let away = [1234.5, 70.0, -987.5];
    hub.guests.update(1, |g| g.position = away);
    let (conn, target) = (hub.guests[0].conn, hub.guests[1].entity_id);
    let recorder = hub.anticheat.as_mut().unwrap().recorder.as_mut().unwrap();
    let mut ring = Ring::new(1, "p", "minecraft:overworld");
    ring.keyframe(keyframe(0, 10), false);
    recorder.rings.insert(conn, ring);
    hub.record_rejected_attack(0, target);
    let recorder = hub.anticheat.as_ref().unwrap().recorder.as_ref().unwrap();
    let data = &recorder.rings[&conn].segments[0].data;
    assert!(!data.is_empty(), "the attempt is recorded");
    for part in [away[0].to_le_bytes(), away[0].to_be_bytes()] {
        assert!(!data.windows(8).any(|w| w == part));
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn tempfile_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("horizon-pvp-{name}-{}", std::process::id()))
}

fn fighting_ring(uuid: u128) -> Ring {
    let mut ring = Ring::new(uuid, "Player", "minecraft:overworld");
    ring.keyframe(keyframe(0, 10), false);
    ring
}

fn player(uuid: u128) -> Participant {
    Participant {
        uuid,
        name: "Player".into(),
        entity_id: uuid as i32,
    }
}

#[test]
fn a_respawn_or_level_change_ends_the_fight() {
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    let mut r = Recorder::with_sender(config(), send);
    for respawn in [true, false] {
        r.rings.insert(1, fighting_ring(1));
        r.rings.insert(2, fighting_ring(2));
        r.note_hit(1, 10, player(2));
        r.note_hit(2, 10, player(1));
        if respawn {
            r.replay_dropped(1);
            assert!(r.combatants_of(2).is_empty(), "the other forgets it too");
        } else {
            r.rings
                .get_mut(&1)
                .unwrap()
                .enter("minecraft:the_nether", 1);
        }
        assert!(r.combatants_of(1).is_empty());
        assert!(!r.has_recent_pvp(1, 11));
    }
}

/// The server's clock goes on by `seconds`.
fn wait(r: &Recorder, seconds: u64) {
    r.incidents.lock().unwrap().ahead += Duration::from_secs(seconds);
}

fn death(r: &mut Recorder, tick: u64) {
    r.pvp_death(PvpDeath {
        victim_conn: 1,
        tick,
        pos: [0.0; 3],
        killer_uuid: None,
        killer_entity: None,
        damage_type: "minecraft:player_attack",
        nearby_conns: &[],
    });
}

#[test]
fn a_death_respects_alerts_only_and_the_incident_limit() {
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    for alerts_only in [true, false] {
        let mut settings = config();
        (settings.alerts_only, settings.record_pvp_deaths) = (alerts_only, true);
        let mut r = Recorder::with_sender(settings, send.clone());
        r.rings.insert(1, fighting_ring(1));
        death(&mut r, 100);
        assert_eq!(r.rings[&1].open.is_some(), !alerts_only);
        // Its window written, the next death within the minute opens none.
        r.rings.get_mut(&1).unwrap().open = None;
        wait(&r, 59);
        death(&mut r, 200);
        assert!(r.rings[&1].open.is_none());
        wait(&r, 1);
        death(&mut r, 300);
        assert_eq!(r.rings[&1].open.is_some(), !alerts_only);
    }
}

#[test]
fn the_incident_limit_goes_with_a_player_to_another_region() {
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    let mut settings = config();
    settings.alerts_only = true;
    let server = Recorder::with_sender(settings, send);
    let (mut from, mut to) = (server.for_region(), server.for_region());
    from.rings.insert(1, fighting_ring(1));
    from.flag(1, "prediction", 5.0, 5.0, true, false, 100, true);
    assert!(from.rings[&1].open.is_some());
    to.rings.insert(1, fighting_ring(1));
    to.flag(1, "prediction", 5.0, 5.0, true, false, 200, true);
    assert!(to.rings[&1].open.is_none());
}

#[test]
fn a_quiet_flag_opens_no_window_for_a_new_combatant() {
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    let mut settings = config();
    settings.alerts_only = true;
    let mut r = Recorder::with_sender(settings, send);
    r.rings.insert(1, fighting_ring(1));
    r.rings.insert(2, fighting_ring(2));
    r.flag(1, "prediction", 5.0, 5.0, true, false, 10, true);
    r.note_hit(1, 20, player(2));
    r.flag(1, "prediction", 1.0, 6.0, true, false, 30, false);
    assert!(r.rings[&2].open.is_none());
    r.flag(1, "prediction", 5.0, 11.0, true, false, 40, true);
    assert!(r.rings[&2].open.is_some());
}

/// A player hidden from the recorded one is in none of its combat snapshots.
#[test]
fn combat_snapshots_leave_out_a_player_the_recorded_one_cannot_see() {
    use crate::lan::hub::tests::{add_alice, hub_with_a_guest};
    let at = [2.5, 70.0, 3.5_f64 + 1.0 / 1024.0];
    for hidden in [true, false] {
        let (mut hub, _rx) = hub_with_a_guest();
        let _alice = add_alice(&mut hub);
        let dir = tempfile_dir("snapshot");
        let mut settings = horizon_anticheat::Config {
            log: String::new(),
            ..Default::default()
        };
        settings.recorder.enabled = true;
        settings.recorder.dir = dir.to_string_lossy().into_owned();
        hub.set_anticheat(settings);
        hub.guests
            .update(0, |g| (g.placed, g.position) = (true, [0.5, 70.0, 0.5]));
        hub.guests
            .update(1, |g| (g.placed, g.position) = (true, at));
        if hidden {
            hub.set_hidden(2, Some(4));
        }
        let conn = hub.guests[0].conn;
        let recorder = hub.anticheat.as_mut().unwrap().recorder.as_mut().unwrap();
        recorder.rings.insert(conn, fighting_ring(1));
        hub.record_nearby_combatants(&[]);
        let recorder = hub.anticheat.as_ref().unwrap().recorder.as_ref().unwrap();
        let data = &recorder.rings[&conn].segments[0].data;
        let held = [at[2].to_le_bytes(), at[2].to_be_bytes()]
            .iter()
            .any(|part| data.windows(8).any(|w| w == part));
        assert_eq!(held, !hidden);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn sealed_windows_waiting_to_be_written_are_bounded() {
    let mut ring = fighting_ring(1);
    for k in 0..50 {
        ring.trigger_with("sample", k, &config(), None, None, &[player(2)]);
        ring.seal(k);
    }
    assert_eq!((ring.sealed.len(), ring.dropped), (MAX_SEALED, 46));
    let empty = fighting_ring(1).held();
    assert!(ring.held() > empty, "the participant headers count");
}

/// Regions count their own ticks, far apart: neither way round may one region's count end or
/// prolong the minute another noted, and no region's sweep may drop it early.
#[test]
fn the_incident_limit_holds_between_regions_whose_ticks_differ() {
    let (send, _recv) = std::sync::mpsc::sync_channel(16);
    let mut settings = config();
    settings.alerts_only = true;
    let server = Recorder::with_sender(settings, send);
    let mut regions = [10_000, 100_000, 500_000].map(|tick| (server.for_region(), tick));
    let flag = |(region, tick): &mut (Recorder, u64)| {
        region.rings.insert(1, fighting_ring(1));
        region.flag(1, "prediction", 5.0, 5.0, true, false, *tick, true);
        let opened = region.rings[&1].open.is_some();
        region.rings.remove(&1);
        opened
    };
    for first in [0, 1] {
        assert!(flag(&mut regions[first]));
        // Over to the other, back and over again, with a third region sweeping.
        for next in [1 - first, first, 1 - first] {
            regions[2].0.forget(regions[2].1);
            regions[2].1 += TICKS;
            assert!(!flag(&mut regions[next]), "from {first} to {next}");
        }
        wait(&server, 60);
    }
}
