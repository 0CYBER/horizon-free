fn diamond(count: u32, at: Location) -> Held {
    Held {
        at,
        id: StackId::NONE,
        item: "minecraft:diamond".into(),
        count,
        max: 64,
        origin: Origin::Kept,
    }
}

#[test]
fn valuables_seal_count_only_changes_and_persist_across_checkpoints() {
    let scratch = Scratch::new();
    let config = Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        ..Config::default()
    };
    let open = || crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    let place = Place::Chunk {
        dim: 3,
        cx: 0,
        cz: 0,
    };
    let slot = |slot| Location::Block {
        dim: 3,
        pos: [0, 65, 0],
        slot,
    };
    let census = |sink: &dyn Sink, tick, pass, held: &[Held]| {
        sink.census(&Census {
            tick,
            pass,
            place,
            held,
        })
    };
    {
        let ledger = open();
        assert!(!ledger.policy().track_stackables);
        assert!(
            ledger
                .policy()
                .watched
                .iter()
                .any(|item| &**item == "minecraft:diamond")
        );
        census(&ledger, 1, Pass::Save, &[diamond(10, slot(0))]);
        ledger.flush(Flush::Save);
        let split = [diamond(3, slot(0)), diamond(5, slot(1))];
        let on_player = [diamond(2, Location::PlayerSlot { player: 1, slot: 0 })];
        let after = [split[0].clone(), split[1].clone(), on_player[0].clone()];
        assert_eq!(
            ledger.transaction(&transaction(2, &[diamond(10, slot(0))], &after)),
            Verdict::Allow
        );
        // Only the watched counts change, with an unchanged (empty) ID set.
        census(&ledger, 2, Pass::Save, &split);
        ledger.flush(Flush::Periodic);
        assert!(drain(&ledger).is_empty());
    }
    {
        let ledger = open();
        census(&ledger, 3, Pass::Load, &[diamond(8, slot(0))]);
        assert!(drain(&ledger).is_empty());
        census(&ledger, 4, Pass::Unload, &[diamond(8, slot(0))]);
        census(&ledger, 5, Pass::Load, &[diamond(9, slot(0))]);
        assert_alert(&ledger, 0, AlertKind::CountInflation);
        ledger.flush(Flush::Shutdown);
    }
    let ledger = open();
    census(&ledger, 6, Pass::Load, &[diamond(9, slot(0))]);
    let alert = assert_alert(&ledger, 0, AlertKind::CountInflation);
    assert!(!alert.post_crash);
}

#[test]
fn valuables_allow_only_the_watched_cargo_returning_from_a_saved_player_vehicle() {
    let scratch = Scratch::new();
    let ledger = crate::ledger::Ledger::open(
        Config {
            enabled: true,
            track: Track::Valuables,
            log: String::new(),
            ..Config::default()
        },
        &scratch.world(),
    )
    .unwrap();
    let place = Place::EntityChunk {
        dim: 3,
        cx: 1,
        cz: 2,
    };
    let cargo = Location::Entity { uuid: 51, slot: 0 };
    ledger.census(&Census {
        tick: 1,
        pass: Pass::Save,
        place,
        held: &[],
    });
    ledger.census(&Census {
        tick: 2,
        pass: Pass::Unload,
        place,
        held: &[],
    });
    view(&ledger, 2, Pass::Save, 1, &[diamond(6, cargo)]);
    view(&ledger, 2, Pass::Unload, 1, &[diamond(6, cargo)]);
    view(&ledger, 3, Pass::Load, 1, &[diamond(6, cargo)]);
    let imported = [diamond(6, cargo)];
    let restored = |tick, held| Census {
        tick,
        pass: Pass::Load,
        place,
        held,
    };
    ledger.census_vehicle_restore(&restored(4, &imported), 1, &imported);
    assert!(drain(&ledger).is_empty());

    ledger.census(&Census {
        tick: 5,
        pass: Pass::Unload,
        place,
        held: &[],
    });
    let inflated = [diamond(7, cargo)];
    ledger.census_vehicle_restore(&restored(6, &inflated), 1, &imported);
    assert_alert(&ledger, 0, AlertKind::CountInflation);

    ledger.census(&Census {
        tick: 6,
        pass: Pass::Unload,
        place,
        held: &[],
    });
    let other = [diamond(6, Location::Entity { uuid: 52, slot: 0 })];
    ledger.census_vehicle_restore(&restored(8, &other), 1, &imported);
    assert_alert(&ledger, 0, AlertKind::CountInflation);

    ledger.census(&Census {
        tick: 7,
        pass: Pass::Unload,
        place,
        held: &[],
    });
    ledger.census_vehicle_restore(&restored(10, &imported), 2, &imported);
    assert_alert(&ledger, 0, AlertKind::CountInflation);
}

#[test]
fn watched_only_seal_replays_after_a_phase_one_wal_batch() {
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let period = Duration::from_secs(1);
    let (mut state, allocator, writer, _) = wal::open(&dir, 0, period).unwrap();
    let place = PlaceKey::Chunk(1, 0, 0);
    let legacy = RecordKind::Seal {
        place: place.clone(),
        ids: HashSet::new(),
        watched: None,
        vehicles: Default::default(),
    };
    state.apply(1, &legacy);
    let watched = [("minecraft:diamond".into(), 6u64)].into();
    let updated = RecordKind::Seal {
        place: place.clone(),
        ids: HashSet::new(),
        watched: Some(std::sync::Arc::new(watched)),
        vehicles: Default::default(),
    };
    writer.append(1, vec![legacy]).unwrap();
    writer.append(2, vec![updated]).unwrap();
    drop(writer);
    drop(allocator);
    let (replayed, _, _, _) = wal::open(&dir, 0, period).unwrap();
    let saved = &replayed.sealed_places[&place];
    assert!(saved.sealed && saved.ids.is_empty());
    assert_eq!(saved.watched.as_ref().unwrap()["minecraft:diamond"], 6);
}

#[test]
fn a_bucket_transformation_with_the_same_id_keeps_its_lineage() {
    use horizon_core::provenance::Destroy;
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let full = Held {
        item: "minecraft:water_bucket".into(),
        ..totem(id, slot(1, 0))
    };
    let empty = Held {
        item: "minecraft:bucket".into(),
        max: 16,
        ..full.clone()
    };
    let before = [full];
    let after = [empty];
    view(&*ledger, 1, Pass::Load, 1, &before);
    assert_eq!(
        ledger.transaction(
            &Transaction::new(2, SURVIVAL, Cause::Destroy(Destroy::Used))
                .before(&before)
                .after(&after)
                .destroyed(&before),
        ),
        Verdict::Allow
    );
    view(&*ledger, 3, Pass::Load, 1, &after);
    assert!(drain(&*ledger).is_empty());
}

#[test]
fn a_mod_restore_of_a_terminal_id_is_a_resurrection() {
    use horizon_core::provenance::Destroy;
    let scratch = Scratch::new();
    let config = Config {
        enabled: true,
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    let snapshot = [totem(ledger.reserve(1).start, slot(1, 0))];
    view(&ledger, 1, Pass::Load, 1, &snapshot);
    let consumed =
        Transaction::new(2, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(&snapshot);
    assert_eq!(ledger.transaction(&consumed), Verdict::Allow);
    let restore = Transaction::new(3, Actor::Mod, Cause::ModWrite).after(&snapshot);
    assert_eq!(ledger.transaction(&restore), Verdict::Flag);
    assert_alert(&ledger, snapshot[0].id.raw(), AlertKind::Resurrection);
    assert!(standing(&ledger).is_empty());
    let log = fs::read_to_string(scratch.0.join(&config.log)).unwrap();
    assert!(
        log.contains("kind=Resurrection") && log.contains("actor=Some(Mod)"),
        "{log}"
    );
}

#[test]
fn expanding_watch_items_only_compares_previously_covered_items() {
    let scratch = Scratch::new();
    let open = |watched: &[&str]| {
        crate::ledger::Ledger::open(
            Config {
                enabled: true,
                track: Track::Valuables,
                log: String::new(),
                watched: watched.iter().map(|item| (*item).into()).collect(),
                ..Config::default()
            },
            &scratch.world(),
        )
        .unwrap()
    };
    let place = Place::Chunk {
        dim: 3,
        cx: 0,
        cz: 0,
    };
    let block = |slot| Location::Block {
        dim: 3,
        pos: [0, 65, 0],
        slot,
    };
    let unchanged = [
        diamond(4, block(0)),
        Held {
            item: "minecraft:emerald".into(),
            ..diamond(8, block(1))
        },
    ];
    let census = |ledger: &dyn Sink, tick, pass, held: &[Held]| {
        ledger.census(&Census {
            tick,
            pass,
            place,
            held,
        })
    };
    {
        let ledger = open(&["minecraft:diamond"]);
        census(&ledger, 1, Pass::Save, &unchanged);
    }
    let watched = [
        "minecraft:diamond",
        "minecraft:emerald",
        "minecraft:iron_ingot",
    ];
    {
        let ledger = open(&watched);
        census(&ledger, 2, Pass::Load, &unchanged);
        assert!(drain(&ledger).is_empty());
        census(&ledger, 3, Pass::Save, &unchanged);
    }
    let ledger = open(&watched);
    let mut changed = unchanged.to_vec();
    changed[1].count += 1;
    changed.push(Held {
        item: "minecraft:iron_ingot".into(),
        ..diamond(1, block(2))
    });
    census(&ledger, 4, Pass::Load, &changed);
    let mut items: Vec<_> = drain(&ledger)
        .into_iter()
        .map(|alert| {
            assert!(matches!(alert.kind, AlertKind::CountInflation));
            alert.item
        })
        .collect();
    items.sort();
    assert_eq!(
        items.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
        ["minecraft:emerald", "minecraft:iron_ingot"]
    );
}

#[test]
fn provenance_minted_sources_survive_wal_and_snapshot_before_first_sight() {
    use horizon_core::provenance::{MintSource, Minted, Query};
    let sources = [
        MintSource::BlockBreak,
        MintSource::MobDrop,
        MintSource::LootChest,
        MintSource::Fishing,
        MintSource::Craft,
        MintSource::Smelt,
        MintSource::Trade,
        MintSource::Command,
    ];
    for checkpoint in [false, true] {
        let scratch = Scratch::new();
        let dir = scratch.storage();
        let (mut state, mut ids, mut writer, _) =
            wal::open(&dir, 0, Duration::from_secs(60)).unwrap();
        let start = ids.reserve(sources.len() as u32).unwrap().start;
        for (index, source) in sources.into_iter().enumerate() {
            let id = start + index as u64;
            let record = RecordKind::Minted(Minted {
                tick: 2,
                id: StackId::from_raw(id),
                item: "minecraft:totem_of_undying".into(),
                count: 1,
                source,
                actor: SURVIVAL,
                at: slot(1, index as u16),
            });
            state.apply(2, &record);
            writer.append(2, vec![record]).unwrap();
        }
        if checkpoint {
            writer.checkpoint(&state, false).unwrap();
        }
        drop(writer);
        drop(ids);
        let ledger = scratch.ledger();
        assert!(ledger.query(0, &Query::Status).lines[0].contains("unsighted minted=8"));
        for (index, source) in sources.into_iter().enumerate() {
            let id = start + index as u64;
            let held = [totem(id, slot(1, index as u16))];
            assert_eq!(
                ledger.transaction(&transaction(3, &held, &held)),
                Verdict::Allow
            );
            let report = ledger.query(index as u64, &Query::Trace(held[0].id));
            assert!(
                report.lines[0].contains(&format!("mint_source=Some({source:?})")),
                "{report:?}"
            );
        }
        assert!(drain(&*ledger).is_empty());
        assert!(ledger.query(0, &Query::Status).lines[0].contains("unsighted minted=0"));
    }
}

#[test]
fn provenance_velocity_alerts_are_advisory_and_visible_in_queries() {
    use horizon_core::provenance::{MintSource, Minted, Query};
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let mut mint = Minted {
        tick: 1,
        id: StackId::NONE,
        item: "minecraft:rail".into(),
        count: 513,
        source: MintSource::BlockBreak,
        actor: Actor::Server,
        at: Location::Block {
            dim: 0,
            pos: [-1, 64, 16],
            slot: 0,
        },
    };
    ledger.minted(&mint);
    ledger.minted(&mint);
    mint.item = "minecraft:diamond".into();
    mint.count = 257;
    mint.actor = SURVIVAL;
    mint.source = MintSource::MobDrop;
    ledger.minted(&mint);
    let alerts = drain(&*ledger);
    assert_eq!(alerts.len(), 2);
    assert!(alerts.iter().all(|a| matches!(a.kind, AlertKind::Velocity)));
    assert!(alerts[0].detail.contains("Chunk(0, -1, 1)"));
    assert!(alerts[1].detail.contains("Player(1)"));
    assert!(ledger.query(0, &Query::Alerts { limit: 1 }).lines[0].contains("Player(1)"));
    assert!(
        ledger
            .query(0, &Query::Status)
            .lines
            .iter()
            .any(|line| line.contains("Velocity=2"))
    );
    assert_eq!(
        ledger.transaction(&transaction(1, &[], &[])),
        Verdict::Allow
    );
}

#[test]
fn provenance_save_barrier_does_not_create_a_below_threshold_snapshot() {
    use horizon_core::provenance::{MintSource, Minted};
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let dir = scratch.storage();
    let marker_len = fs::metadata(dir.join("wal.log")).unwrap().len();
    ledger.minted(&Minted {
        tick: 1,
        id: StackId::NONE,
        count: 1,
        item: "minecraft:diamond".into(),
        source: MintSource::Fishing,
        actor: SURVIVAL,
        at: slot(1, 0),
    });
    ledger.flush(Flush::Save);
    assert!(fs::metadata(dir.join("wal.log")).unwrap().len() > marker_len);
    assert!(!dir.join("snapshot.bin").exists());
    assert!(!dir.join("history").exists());
    ledger.flush(Flush::Shutdown);
    assert!(dir.join("snapshot.bin").is_file());
    assert!(dir.join("history/0.idx").is_file());
}

#[test]
fn provenance_history_trace_follows_rotated_parents_and_children() {
    use horizon_core::provenance::{MintSource, Query};
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let mut parent = 0;
    let mut chain = Vec::new();
    for tick in 1..=4 {
        let (mut state, mut ids, mut writer, _) =
            wal::open(&dir, 0, Duration::from_secs(60)).unwrap();
        let id = ids.reserve(1).unwrap().start;
        let record = RecordKind::Split {
            id,
            entry: ActiveEntry {
                parent,
                ..entry(tick as u16)
            },
            source: MintSource::Copy,
            actor: Some(SURVIVAL),
        };
        state.apply(tick, &record);
        writer.append(tick, vec![record]).unwrap();
        writer.save(&mut state, true).unwrap();
        chain.push(id);
        parent = id;
    }
    let ledger = scratch.ledger();
    let ticket = 55;
    let trace = ledger.query(ticket, &Query::Trace(StackId::from_raw(chain[2])));
    assert!(!trace.done);
    assert!(trace.lines[0].contains("mint_source=Some(Copy)"));
    let started = Instant::now();
    let mut out = Vec::new();
    while out.is_empty() && started.elapsed() < Duration::from_secs(3) {
        std::thread::yield_now();
        ledger.reports(&mut out);
    }
    let (received, report) = out.pop().expect("async trace response");
    assert_eq!(received, ticket);
    assert!(report.done);
    for (index, generation) in [0, 1, 2].into_iter().enumerate() {
        assert!(
            report
                .lines
                .iter()
                .any(|line| line
                    .starts_with(&format!("history {generation} #{:#018x}", chain[index]))),
            "{report:?}"
        );
    }
    assert_eq!(
        report.lines.last().unwrap(),
        &format!("children: {:#018x}", chain[3])
    );
}

#[test]
fn provenance_trace_reads_pending_consumption_from_the_active_wal() {
    use horizon_core::provenance::{Destroy, Query};

    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let mut stacks = [totem(id, slot(1, 0))];
    let _ = ledger.transaction(&Transaction::new(1, SURVIVAL, Cause::Pickup).after(&stacks));
    for tick in 2..=100 {
        let next = [totem(id, slot(1, tick as u16))];
        let _ = ledger.transaction(
            &Transaction::new(tick, SURVIVAL, Cause::Pickup)
                .before(&stacks)
                .after(&next),
        );
        stacks = next;
    }
    let _ = ledger.transaction(
        &Transaction::new(101, SURVIVAL, Cause::Destroy(Destroy::Used))
            .before(&stacks)
            .destroyed(&stacks),
    );
    // A query must capture both records without an operator save or rotation.
    let trace = ledger.query(17, &Query::Trace(stacks[0].id));
    assert!(!trace.done);
    assert!(trace.lines[0].contains("no live entry"));
    let started = Instant::now();
    let mut reports = Vec::new();
    while reports.is_empty() && started.elapsed() < Duration::from_secs(3) {
        ledger.reports(&mut reports);
        std::thread::yield_now();
    }
    let (ticket, report) = reports.pop().expect("active WAL report");
    assert_eq!(ticket, 17);
    assert!(
        report.done
            && report
                .lines
                .iter()
                .any(|line| line.starts_with("active ") && line.contains("Consume"))
    );
    assert_eq!(report.lines.last().unwrap(), "... truncated");
    assert!(!scratch.storage().join("snapshot.bin").exists());
}

fn standing(sink: &dyn Sink) -> Vec<(u64, bool)> {
    let mut changes = Vec::new();
    sink.standing(&mut changes);
    changes
        .into_iter()
        .map(|(id, held)| (id.raw(), held))
        .collect()
}

const QUARANTINE: &str = "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''";

#[test]
fn alert_overlap_counts_only_a_confirmed_collision_and_never_persists_a_hold() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    view(&*ledger, 2, Pass::Load, 2, &[totem(id, slot(2, 0))]);
    assert!(
        ledger
            .query(0, &Query::Status)
            .lines
            .iter()
            .any(|s| s == "would quarantine 0")
    );
    view(&*ledger, 3, Pass::Load, 1, &original);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
    assert!(
        ledger
            .query(0, &Query::Status)
            .lines
            .iter()
            .any(|s| s == "would quarantine 1")
    );
    assert!(standing(&*ledger).is_empty());
    let refused = ledger.query_as(0, &Query::Quarantine(original[0].id), 4, Actor::Server);
    assert!(refused.lines[0].contains("disabled"));
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let ledger = scratch.configured(QUARANTINE);
    assert!(standing(&*ledger).is_empty());
}

#[test]
fn quarantine_release_is_visible_in_durable_wal_before_shutdown_and_has_an_audit_actor() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let recovered = Scratch::new();
    let ledger =
        scratch.configured("[antidupe]\nenabled=true\nmode='quarantine'\nlog=''\nflush_ms=60000");
    let id = StackId::from_raw(ledger.reserve(2).start);
    let actor = Actor::Command { by: Some(123) };
    let invalid = StackId::new(1, 0);
    view(
        &*ledger,
        1,
        Pass::Load,
        1,
        &[totem(invalid.raw(), slot(1, 1))],
    );
    assert!(
        ledger
            .query_as(0, &Query::Quarantine(invalid), 1, actor)
            .lines[0]
            .contains("not a valid issued ID")
    );
    let unissued = StackId::from_raw(id.raw() + 1);
    assert!(
        ledger
            .query_as(0, &Query::Quarantine(unissued), 1, actor)
            .lines[0]
            .contains("not a known issued ID")
    );
    view(&*ledger, 1, Pass::Load, 1, &[totem(id.raw(), slot(1, 0))]);
    assert!(ledger.query_as(0, &Query::Quarantine(id), 2, actor).lines[0].contains("held."));
    assert_eq!(standing(&*ledger), [(id.raw(), true)]);
    assert!(ledger.query_as(0, &Query::Release(id), 17, actor).lines[0].contains("released."));
    assert_eq!(standing(&*ledger), [(id.raw(), false)]);
    assert!(ledger.query_as(0, &Query::Release(id), 18, actor).lines[0].contains("not held."));
    std::fs::create_dir_all(recovered.storage()).unwrap();
    for name in ["wal.log", "id_state.bin"] {
        fs::copy(scratch.storage().join(name), recovered.storage().join(name)).unwrap();
    }
    wal::assert_audited_release(&recovered.storage(), id.raw(), 17);
    let after = recovered.configured(QUARANTINE);
    assert!(standing(&*after).is_empty());
}

#[test]
fn dirty_recovery_holds_the_same_id_once_both_holders_are_observed_live() {
    let scratch = Scratch::new();
    let recovery = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 1))];
    let duplicate = [totem(id, slot(2, 2))];
    view(&*ledger, 1, Pass::Save, 1, &original);
    assert_eq!(
        ledger.transaction(&transaction(2, &[], &duplicate).closed(false)),
        Verdict::Allow
    );
    ledger.flush(Flush::Save);
    fs::create_dir_all(recovery.storage()).unwrap();
    for name in ["wal.log", "id_state.bin"] {
        fs::copy(scratch.storage().join(name), recovery.storage().join(name)).unwrap();
    }

    let ledger = recovery.configured(QUARANTINE);
    // A pre-crash candidate stays ambiguous, even if the original holder is now live.
    view(&*ledger, 3, Pass::Save, 1, &original);
    assert!(assert_alert(&*ledger, id, AlertKind::LocationCollision).post_crash);
    assert!(standing(&*ledger).is_empty());

    let overlap = transaction(4, &[], &duplicate).closed(false);
    assert_eq!(ledger.transaction(&overlap), Verdict::Allow);
    assert!(standing(&*ledger).is_empty());
    view(&*ledger, 5, Pass::Save, 1, &original);
    assert!(!assert_alert(&*ledger, id, AlertKind::LocationCollision).post_crash);
    assert_eq!(standing(&*ledger), [(id, true)]);
}

#[test]
fn mod_copy_policy_rekeys_with_mod_attribution_and_alerts_only_when_configured() {
    use horizon_core::provenance::Query;
    for (mode, expected) in [("allow", Verdict::Allow), ("alert", Verdict::Flag)] {
        let scratch = Scratch::new();
        let ledger = scratch.configured(&format!("{ENABLED}\nmod_copies='{mode}'"));
        let id = ledger.reserve(2).start;
        let original = totem(id, slot(1, 0));
        let copy = Held {
            origin: Origin::CopyOf(original.id),
            ..totem(id + 1, slot(1, 1))
        };
        view(&*ledger, 1, Pass::Load, 1, std::slice::from_ref(&original));
        let both = [original, copy];
        let t = Transaction::new(2, Actor::Mod, Cause::ModWrite).after(&both);
        assert_eq!(ledger.transaction(&t), expected);
        let report = ledger.query(1, &Query::Trace(both[1].id));
        assert!(
            report
                .lines
                .iter()
                .any(|s| s.contains("mint_source=Some(Mod)"))
        );
        assert!(standing(&*ledger).is_empty());
    }
}

fn copy_store(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_store(&entry.path(), &to.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

const HOLDING: &str = "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''\nflush_ms=60000";

#[test]
fn provenance_dirty_reopen_keeps_acknowledged_holds_and_releases() {
    use horizon_core::provenance::{MintSource, Minted, Query};
    let scratch = Scratch::new();
    let ledger = scratch.configured(HOLDING);
    let ids = ledger.reserve(3).start;
    let stacks: Vec<Held> = (0..3).map(|n| totem(ids + n, slot(1, n as u16))).collect();
    view(&*ledger, 1, Pass::Load, 1, &stacks);
    let ask = |query: Query, tick: u64, answer: &str| {
        let report = ledger.query_as(0, &query, tick, Actor::Server);
        assert!(report.lines[0].contains(answer), "{:?}", report.lines);
    };
    ask(Query::Quarantine(stacks[0].id), 2, "held.");
    ask(Query::Quarantine(stacks[1].id), 3, "held.");
    ask(Query::Release(stacks[1].id), 4, "released.");
    // A velocity window is open, and a move waits in the writer's buffer.
    ledger.minted(&Minted {
        tick: 5,
        id: StackId::NONE,
        item: "minecraft:diamond".into(),
        count: 200,
        source: MintSource::MobDrop,
        actor: SURVIVAL,
        at: slot(1, 9),
    });
    let moved = [at(&stacks[2], slot(1, 5))];
    assert_eq!(
        ledger.transaction(&transaction(6, &stacks[2..], &moved)),
        Verdict::Allow
    );
    assert!(drain(&*ledger).is_empty());

    // The crash: the files as they are, with nothing flushed for it.
    let crashed = Scratch::from_store(&scratch.storage());
    let after = crashed.configured(HOLDING);
    assert_eq!(standing(&*after), [(stacks[0].id.raw(), true)]);
    assert!(after.reserve(1).start > ids + 2);
    let now = [stacks[0].clone(), stacks[1].clone(), moved[0].clone()];
    view(&*after, 7, Pass::Load, 1, &now);
    let alerts = drain(&*after);
    assert!(alerts.is_empty(), "{alerts:?}");
    let status = after.query(0, &Query::Status).lines;
    assert!(status[0].contains("degraded=false"), "{status:?}");
    let report = after.query_as(0, &Query::Release(stacks[0].id), 8, Actor::Server);
    assert!(report.lines[0].contains("released."), "{:?}", report.lines);
}

#[test]
fn provenance_damage_before_an_acknowledged_hold_never_drops_it_silently() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let ledger = scratch.configured(HOLDING);
    let ids = ledger.reserve(4).start;
    let stacks: Vec<Held> = (0..4).map(|n| totem(ids + n, slot(1, n as u16))).collect();
    view(&*ledger, 1, Pass::Load, 1, &stacks);
    let wal = scratch.storage().join("wal.log");
    // Each hold is acknowledged once the WAL has this many bytes; a move follows it.
    let mut acknowledged = Vec::new();
    let mut loose = stacks[3].clone();
    for (n, stack) in stacks.iter().enumerate().take(3) {
        let tick = 2 + 2 * n as u64;
        let report = ledger.query_as(0, &Query::Quarantine(stack.id), tick, Actor::Server);
        assert!(report.lines[0].contains("held."), "{:?}", report.lines);
        acknowledged.push((fs::metadata(&wal).unwrap().len() as usize, stack.id.raw()));
        let moved = at(&loose, slot(1, 10 + n as u16));
        let turn = transaction(
            tick + 1,
            std::slice::from_ref(&loose),
            std::slice::from_ref(&moved),
        );
        assert_eq!(ledger.transaction(&turn), Verdict::Allow);
        loose = moved;
    }
    let bytes = fs::read(&wal).unwrap();
    let (mut from, mut starts) = (0, Vec::new());
    while from < bytes.len() {
        starts.push(from);
        let len = u32::from_le_bytes(bytes[from + 1..from + 5].try_into().unwrap()) as usize;
        from += len + 9;
    }
    assert!(from == bytes.len() && starts.len() >= 5, "{starts:?}");

    // One damaged frame: the store refuses to open, or it still holds what was held when
    // the frame after the damage was written.
    let mut refused = 0;
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(bytes.len());
        let damaged = |edit: &dyn Fn(&mut Vec<u8>)| {
            let mut copy = bytes.clone();
            edit(&mut copy);
            copy
        };
        let mut damages: Vec<(String, Vec<u8>)> = (0..32)
            .map(|bit| {
                let name = format!("bit {bit} of its length");
                (name, damaged(&|b| b[start + 1 + bit / 8] ^= 1 << (bit % 8)))
            })
            .collect();
        damages.push(("its version".into(), damaged(&|b| b[start] = 0)));
        damages.push(("its payload".into(), damaged(&|b| b[start + 5] ^= 1)));
        damages.push(("its checksum".into(), damaged(&|b| b[end - 1] ^= 1)));
        damages.push(("zeroes".into(), damaged(&|b| b[start..end].fill(0))));
        for (name, damaged) in damages {
            let crashed = Scratch::from_store(&scratch.storage());
            fs::write(crashed.storage().join("wal.log"), damaged).unwrap();
            match load_from_server_toml(HOLDING, &crashed.world()) {
                Loaded::Active(after) => {
                    let held: Vec<u64> = standing(&*after).into_iter().map(|(id, _)| id).collect();
                    // The last frame may be a torn tail, which takes only itself along.
                    let whole = if end == bytes.len() {
                        start
                    } else {
                        bytes.len()
                    };
                    let lost: Vec<u64> = (acknowledged.iter())
                        .filter(|(len, id)| *len <= whole && !held.contains(id))
                        .map(|(_, id)| *id)
                        .collect();
                    assert!(
                        lost.is_empty(),
                        "frame {index} of {} with {name} damaged: the holds {lost:x?} are gone",
                        starts.len()
                    );
                }
                Loaded::Error(_) => refused += 1,
                _ => panic!("the ledger is enabled"),
            }
        }
    }
    assert!(refused > 0);
}

#[test]
fn provenance_load_census_of_a_live_place_is_not_a_stale_reload() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(3).start;
    let chunk = Place::EntityChunk {
        dim: 1,
        cx: 0,
        cz: 0,
    };
    let census = |tick, pass, held: &[Held]| {
        ledger.census(&Census {
            tick,
            pass,
            place: chunk,
            held,
        });
    };
    let on_entity = |uuid| Location::Entity { uuid, slot: 0 };
    // A player's stack, and a chunk of entities that is loaded and saved.
    let carried = [totem(id, slot(1, 0))];
    let resident = [totem(id + 1, on_entity(7))];
    view(&*ledger, 1, Pass::Load, 1, &carried);
    census(1, Pass::Load, &resident);
    census(2, Pass::Save, &resident);

    // The stack goes on an armor stand, which no transaction sees it reach. A summoned
    // entity then brings a load census of the chunk, which never left.
    let gone = transaction(3, &carried, &[]).closed(false);
    assert_eq!(ledger.transaction(&gone), Verdict::Allow);
    let both = [resident[0].clone(), at(&carried[0], on_entity(8))];
    census(4, Pass::Load, &both);
    let alerts = drain(&*ledger);
    assert!(alerts.is_empty(), "{alerts:?}");

    // A stack that its player still has is a copy in such a census all the same.
    let kept = [totem(id + 2, slot(1, 1))];
    view(&*ledger, 4, Pass::Save, 1, &kept);
    let copied = [both[0].clone(), both[1].clone(), at(&kept[0], on_entity(9))];
    census(4, Pass::Load, &copied);
    view(&*ledger, 4, Pass::Save, 1, &kept);
    assert_alert(&*ledger, id + 2, AlertKind::LocationCollision);
    census(4, Pass::Load, &both);

    // The chunk that comes back from storage with a stack that left it before its save
    // is still a stale copy.
    let back = [at(&carried[0], slot(1, 0))];
    let taken = transaction(5, &both[1..], &back);
    assert_eq!(ledger.transaction(&taken), Verdict::Allow);
    census(6, Pass::Save, &resident);
    census(6, Pass::Unload, &resident);
    census(7, Pass::Load, &both);
    assert_alert(&*ledger, id, AlertKind::Resurrection);
}

#[test]
fn a_sighted_stack_that_moves_on_is_one_stack() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let home = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Save, 1, &home);
    // The stack reaches player 2 unseen, and goes on to another of that player's slots before
    // player 1 is read again.
    let moved = [at(&home[0], slot(2, 30))];
    view(&*ledger, 2, Pass::Save, 2, &[at(&home[0], slot(2, 7))]);
    view(&*ledger, 3, Pass::Save, 2, &moved);
    view(&*ledger, 4, Pass::Save, 1, &[]);
    view(&*ledger, 5, Pass::Save, 2, &moved);
    assert!(drain(&*ledger).is_empty());

    // A copy that stays where the stack came from is still found, at the slot it is in now.
    let id = ledger.reserve(1).start;
    let home = [totem(id, slot(1, 0))];
    view(&*ledger, 6, Pass::Save, 1, &home);
    let moved = [moved[0].clone(), at(&home[0], slot(2, 31))];
    view(
        &*ledger,
        7,
        Pass::Save,
        2,
        &[moved[0].clone(), at(&home[0], slot(2, 8))],
    );
    view(&*ledger, 8, Pass::Save, 2, &moved);
    view(&*ledger, 9, Pass::Save, 1, &home);
    let alert = assert_alert(&*ledger, id, AlertKind::LocationCollision);
    assert!(
        alert.detail.contains("PlayerSlot(2, 31)"),
        "{}",
        alert.detail
    );

    // The stack goes on to a third place and comes back home before the second is read again.
    let id = ledger.reserve(1).start;
    let home = [totem(id, slot(5, 0))];
    view(&*ledger, 10, Pass::Save, 5, &home);
    view(&*ledger, 11, Pass::Save, 6, &[at(&home[0], slot(6, 0))]);
    view(&*ledger, 12, Pass::Save, 7, &[at(&home[0], slot(7, 0))]);
    view(&*ledger, 13, Pass::Save, 7, &[]);
    view(&*ledger, 14, Pass::Save, 5, &home);
    assert!(drain(&*ledger).is_empty());

    // Copies in two places are found when both places are read again.
    let id = ledger.reserve(1).start;
    let home = [totem(id, slot(8, 0))];
    let (second, third) = ([at(&home[0], slot(9, 0))], [at(&home[0], slot(10, 0))]);
    view(&*ledger, 15, Pass::Save, 8, &home);
    view(&*ledger, 16, Pass::Save, 9, &second);
    view(&*ledger, 17, Pass::Save, 10, &third);
    view(&*ledger, 18, Pass::Save, 8, &[]);
    assert!(drain(&*ledger).is_empty());
    view(&*ledger, 19, Pass::Save, 9, &second);
    view(&*ledger, 20, Pass::Save, 10, &third);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
}

/// A death drops a stack, so its home is the item entity, and the server crashes before that
/// entity's chunk is saved. The world comes back from its last save with the stack in its
/// player's inventory: the reload takes the ID in, and a later copy of it collides.
#[test]
fn a_crash_after_a_drop_does_not_hide_a_later_copy() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &carried);
    // Player 1 dies: the totem lies on the ground, an entity no census has seen yet.
    let ground = [at(&carried[0], Location::Entity { uuid: 99, slot: 0 })];
    let mut died = transaction(2, &carried, &ground);
    died.cause = Cause::Drop;
    assert_eq!(ledger.transaction(&died), Verdict::Allow);
    ledger.flush(Flush::Save);
    // The server crashes before the item's chunk is saved: the ledger keeps the drop, and the
    // world comes back from its last save, where player 1 still holds the totem.
    let crashed = scratch.crash(ledger);
    let after = crashed.configured(QUARANTINE);
    let back = carried.clone();
    let chunk = Place::EntityChunk {
        dim: 0,
        cx: 0,
        cz: 0,
    };
    view(&*after, 3, Pass::Load, 1, &back);
    after.census(&Census {
        tick: 3,
        pass: Pass::Load,
        place: chunk,
        held: &[],
    });
    view(&*after, 4, Pass::Save, 1, &back);
    after.flush(Flush::Save);
    let reload = drain(&*after);
    assert!(
        !reload.is_empty() && reload.iter().all(|alert| alert.post_crash),
        "{reload:?}"
    );
    // Player 2 shows up with a copy, and both stay on the server through a clean restart.
    let copy = [totem(id, slot(2, 0))];
    let mut alerts = Vec::new();
    for tick in 5..8 {
        view(&*after, tick, Pass::Load, 2, &copy);
        view(&*after, tick, Pass::Save, 1, &back);
        view(&*after, tick, Pass::Save, 2, &copy);
        after.flush(Flush::Save);
        alerts.extend(drain(&*after));
    }
    let trace = after.query(0, &Query::Trace(StackId::from_raw(id))).lines;
    assert!(
        (alerts.iter()).any(|alert| alert.id.raw() == id && !alert.post_crash),
        "two players hold {id:#x} and the ledger raised no alert: {alerts:?}\n{trace:#?}"
    );
    after.flush(Flush::Shutdown);
    drop(after);
    let clean = crashed.configured(QUARANTINE);
    let mut alerts = Vec::new();
    for tick in 8..10 {
        view(&*clean, tick, Pass::Load, 1, &back);
        view(&*clean, tick, Pass::Load, 2, &copy);
        view(&*clean, tick, Pass::Save, 1, &back);
        view(&*clean, tick, Pass::Save, 2, &copy);
        clean.flush(Flush::Save);
        alerts.extend(drain(&*clean));
    }
    assert!(
        (alerts.iter()).any(|alert| alert.id.raw() == id && !alert.post_crash),
        "after a clean restart two players hold {id:#x} and the ledger raised nothing: {alerts:?}"
    );
}

fn open_writer(scratch: &Scratch) -> Ledger {
    let config = Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    Ledger::open(config, &scratch.world()).unwrap()
}

/// A player can make 400 clicks in one tick, more batches than the writer's queue holds: the
/// tick's batches reach it as one piece of work, and a crash after the save replays them all.
#[test]
fn a_tick_of_clicks_reaches_the_writer_at_once() {
    let scratch = Scratch::new();
    let ledger = open_writer(&scratch);
    let id = ledger.reserve(1).start;
    let mut held = [totem(id, slot(1, 0))];
    view(&ledger, 1, Pass::Load, 1, &held);
    for click in 1..=400 {
        let next = [totem(id, slot(1, click % 36))];
        let _ = ledger.transaction(&transaction(2, &held, &next));
        held = next;
    }
    assert_eq!(ledger.unsent_batches(), 400);
    assert!(drain(&ledger).is_empty());
    assert_eq!(ledger.unsent_batches(), 0);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

    let after = open_writer(&crashed);
    let home = LocationKey::from_location(held[0].at);
    assert_eq!(after.with_state(|state| Some(state.active[&id].home)), home);
}

/// The writer stalls (a sync the disk holds up) while the game makes four times more ticks of
/// records than its queue holds: they wait in the ledger and reach the log once it catches up,
/// with no degraded storage and nothing lost.
#[test]
fn a_writer_stalled_for_more_ticks_than_its_queue_holds_loses_nothing() {
    let scratch = Scratch::new();
    let ledger = open_writer(&scratch);
    let id = ledger.reserve(1).start;
    let mut held = [totem(id, slot(1, 0))];
    view(&ledger, 1, Pass::Load, 1, &held);
    let resume = ledger.stall_writer();
    for tick in 2..2 + 4 * crate::wal::QUEUE as u64 {
        let next = [totem(id, slot(1, (tick % 36) as u16))];
        let _ = ledger.transaction(&transaction(tick, &held, &next));
        held = next;
    }
    let alerts = drain(&ledger);
    assert!(
        alerts.is_empty(),
        "the stall degraded the ledger: {alerts:?}"
    );
    resume.send(()).unwrap();
    ledger.flush(Flush::Save);
    assert!(drain(&ledger).is_empty());
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

    let after = open_writer(&crashed);
    let home = LocationKey::from_location(held[0].at);
    assert_eq!(after.with_state(|state| Some(state.active[&id].home)), home);
}

/// The bound on what waits for a stalled writer counts its memory: a few records whose sets are
/// large pass it, though far fewer than a full queue's records.
#[test]
fn what_waits_for_a_stalled_writer_is_bound_in_bytes() {
    let scratch = Scratch::new();
    let config = Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    let first = ledger.reserve(1000).start;
    let held: Vec<Held> = (0..1000)
        .map(|n| totem(first + n, slot(1, n as u16)))
        .collect();
    view(&ledger, 1, Pass::Load, 1, &held);
    ledger.bound_pending(256 << 10);
    let resume = ledger.stall_writer();
    // Each save differs from the last (one stack in and out), so each seals 1,000 IDs again.
    let mut degraded = false;
    for tick in 2..60 {
        let shown = if tick % 2 == 0 { &held[..] } else { &held[1..] };
        view(&ledger, tick, Pass::Save, 1, shown);
        if !drain(&ledger).is_empty() {
            degraded = true;
            break;
        }
    }
    let (records, bytes) = ledger.pending();
    resume.send(()).unwrap();
    assert!(
        degraded,
        "58 saves of 1,000 stacks ({records} records, {bytes} bytes wait) passed a 256 KiB bound"
    );
}

/// An operator's hold waits for room in a stalled writer's queue, and is written once it has
/// room; a command its checks refuse answers at once.
#[test]
fn an_operators_hold_waits_for_room_after_its_checks() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let config = Config {
        enabled: true,
        mode: crate::config::Mode::Quarantine,
        log: String::new(),
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    let id = ledger.reserve(2).start;
    let mut held = [totem(id, slot(1, 0))];
    view(&ledger, 1, Pass::Load, 1, &held);
    let resume = ledger.stall_writer();
    // Ticks 1 to QUEUE fill the queue; the next waits in the ledger.
    for tick in 2..=crate::wal::QUEUE as u64 + 1 {
        let next = [totem(id, slot(1, (tick % 36) as u16))];
        let _ = ledger.transaction(&transaction(tick, &held, &next));
        held = next;
    }
    assert_eq!(ledger.unsent_batches(), 1, "the queue is full");
    let ledger = &ledger;
    std::thread::scope(|scope| {
        let (answers, answer) = std::sync::mpsc::channel();
        let ask = |query: Query| {
            let answers = answers.clone();
            scope.spawn(move || {
                let report = ledger.query_as(0, &query, 300, Actor::Server);
                let _ = answers.send(report.lines.join(" "));
            });
        };
        ask(Query::Release(StackId::from_raw(id + 1)));
        let refusal = answer.recv_timeout(Duration::from_secs(5));
        if refusal.is_err() {
            resume.send(()).unwrap();
        }
        let refusal = refusal.expect("a refused command waited for the stalled writer");
        assert!(refusal.contains("not held"), "{refusal}");
        ask(Query::Quarantine(StackId::from_raw(id)));
        let early = answer.recv_timeout(Duration::from_millis(300));
        resume.send(()).unwrap();
        assert!(early.is_err(), "the hold didn't wait for room: {early:?}");
        let hold = answer.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(hold.contains("held."), "{hold}");
    });
    assert!(drain(ledger).is_empty(), "the wait degraded the writer");
    ledger.flush(Flush::Shutdown);
}

/// The memory a load and a save of the S3 world's scale (about 11,700 tracked stacks: 200
/// players with 20 each, the rest in chests over 1,000 chunks) put in front of a stalled writer,
/// against the bound. It prints the numbers.
#[test]
fn the_pending_bound_holds_many_saves_of_the_worlds_scale() {
    const PLAYERS: u64 = 200;
    const IDS: u64 = 11_700;
    const CHUNKS: u64 = 1_000;
    let scratch = Scratch::new();
    let config = Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    let first = ledger.reserve(IDS as u32).start;
    let mut places: Vec<(Place, Vec<Held>)> = (0..PLAYERS)
        .map(|p| {
            let held = (0..20)
                .map(|n| totem(first + p * 20 + n, slot(1000 + p as u128, n as u16)))
                .collect();
            (Place::Player(1000 + p as u128), held)
        })
        .collect();
    let mut chests: Vec<(Place, Vec<Held>)> = (0..CHUNKS)
        .map(|c| {
            let (cx, cz) = ((c % 40) as i32, (c / 40) as i32);
            (Place::Chunk { dim: 0, cx, cz }, Vec::new())
        })
        .collect();
    for (n, id) in (first + PLAYERS * 20..first + IDS).enumerate() {
        let (Place::Chunk { cx, cz, .. }, held) = &mut chests[n % CHUNKS as usize] else {
            unreachable!()
        };
        let at = Location::Block {
            dim: 0,
            pos: [*cx * 16, 64, *cz * 16],
            slot: held.len() as u16,
        };
        held.push(totem(id, at));
    }
    places.extend(chests);
    let census = |tick, pass| {
        for (place, held) in &places {
            ledger.census(&Census {
                tick,
                pass,
                place: *place,
                held,
            });
        }
    };
    let wal = scratch.storage().join("wal.log");
    let resume = ledger.stall_writer();
    census(1, Pass::Load);
    let (load_records, load_bytes) = ledger.pending();
    census(2, Pass::Save);
    let (save_records, both) = ledger.pending();
    let before = fs::metadata(&wal).map_or(0, |m| m.len());
    resume.send(()).unwrap();
    ledger.flush(Flush::Save);
    let written = fs::metadata(&wal).map_or(0, |m| m.len()) - before;
    assert!(drain(&ledger).is_empty());
    let save_bytes = both - load_bytes;
    println!(
        "S3 scale: load tick {load_records} records, {load_bytes} bytes; save tick \
         {save_records} records, {save_bytes} bytes; both in the WAL {written} bytes; bound \
         {} bytes = {} saves",
        crate::ledger::MAX_PENDING_BYTES,
        crate::ledger::MAX_PENDING_BYTES / save_bytes.max(1)
    );
    assert!(save_bytes * 32 < crate::ledger::MAX_PENDING_BYTES);
}
