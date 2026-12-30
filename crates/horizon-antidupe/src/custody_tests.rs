/// A clean start that carries an earlier crash's doubt keeps it to the places it names: an ID the
/// log never recorded, found at a place the crash left in no doubt, is no crash's.
#[test]
fn carried_crash_doubt_stays_with_its_places() {
    use horizon_core::provenance::Query;

    let scratch = Scratch::new();
    let (crashed, lost) = crash_with_unrecorded_id(&scratch);
    // The first start after the crash never loads place 2, and stops cleanly.
    let after = crashed.configured(QUARANTINE);
    after.flush(Flush::Shutdown);
    drop(after);
    assert!(crashed.storage().join("post_crash.bin").exists());

    let clean = crashed.configured(QUARANTINE);
    let found = [totem(lost, slot(1, 0))];
    view(&*clean, 3, Pass::Load, 1, &found);
    let alerts = drain(&*clean);
    assert!(alerts.iter().all(|alert| !alert.post_crash), "{alerts:?}");
    let trace = clean.query(0, &Query::Trace(StackId::from_raw(lost))).lines;
    assert!(
        !trace.iter().any(|line| line.contains("Adopted")),
        "{trace:#?}"
    );
    clean.flush(Flush::Shutdown);
}

fn entity_census(sink: &dyn Sink, tick: u64, pass: Pass, cx: i32, held: &[Held]) {
    sink.census(&Census {
        tick,
        pass,
        place: Place::EntityChunk { dim: 0, cx, cz: 1 },
        held,
    })
}

fn crash_with_dropped_totem(scratch: &Scratch) -> (Scratch, u64, [Held; 1]) {
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let dropped = [totem(id, Location::Entity { uuid: 10, slot: 0 })];
    entity_census(&*ledger, 1, Pass::Load, 1, &dropped);
    entity_census(&*ledger, 2, Pass::Save, 1, &dropped);
    ledger.flush(Flush::Save);
    (scratch.crash(ledger), id, dropped)
}

fn pickup_copy(after: &dyn Sink, tick: u64, slot_index: u16, id: u64, dropped: &[Held]) -> Alert {
    let child = after.reserve(1).start;
    let picked = [Held {
        origin: Origin::CopyOf(StackId::from_raw(id)),
        ..totem(child, slot(1, slot_index))
    }];
    let _ = after.transaction(
        &Transaction::new(tick, SURVIVAL, Cause::Pickup)
            .before(dropped)
            .after(&picked),
    );
    assert_alert(after, id, AlertKind::LocationCollision)
}

/// A crash leaves a ground stack in its chunk's last save. The chunk's first load after the
/// restart gives it back, and a player picks it up, with a copy in the pickup's view: that copy
/// is the crash's, in the same process and across a clean restart between. Once a save has
/// sealed the chunk again, a copy is untagged.
#[test]
fn a_copy_picked_up_after_a_crash_is_the_crash_until_its_place_saves() {
    for (restart_between, saved_first) in [(false, false), (true, false), (false, true)] {
        let scratch = Scratch::new();
        let (crashed, id, dropped) = crash_with_dropped_totem(&scratch);

        let mut after = crashed.ledger();
        if restart_between {
            // The first start after the crash never loads the chunk, and stops cleanly.
            after.flush(Flush::Shutdown);
            drop(after);
            after = crashed.ledger();
        }
        entity_census(&*after, 3, Pass::Load, 1, &dropped);
        if saved_first {
            entity_census(&*after, 4, Pass::Save, 1, &dropped);
        }
        assert!(drain(&*after).is_empty());
        let alert = pickup_copy(&*after, 5, 18, id, &dropped);
        assert_eq!(
            alert.post_crash, !saved_first,
            "restart between: {restart_between}, saved first: {saved_first}: {alert:?}"
        );
        after.flush(Flush::Shutdown);
    }
}

/// A crash-tagged copy from a restored place, then a save of that place: a copy made after it
/// is no crash's, however unchanged the stack's ledger entry is.
#[test]
fn a_copy_after_a_crash_tag_and_its_places_save_is_not_the_crash() {
    let scratch = Scratch::new();
    let (crashed, id, dropped) = crash_with_dropped_totem(&scratch);

    let after = crashed.ledger();
    entity_census(&*after, 3, Pass::Load, 1, &dropped);
    assert!(drain(&*after).is_empty());
    assert!(
        pickup_copy(&*after, 4, 18, id, &dropped).post_crash,
        "the crash's own copy"
    );
    entity_census(&*after, 5, Pass::Save, 1, &dropped);
    let later = pickup_copy(&*after, 6, 19, id, &dropped);
    assert!(!later.post_crash, "a copy after the save: {later:?}");
    after.flush(Flush::Shutdown);
}

/// The crash's own overlap: two restored places show the same stack. One's save leaves the doubt
/// the other gives, whichever loaded last.
#[test]
fn a_crash_doubt_two_restored_places_share_lasts_until_both_save() {
    let scratch = Scratch::new();
    let (crashed, id, first) = crash_with_dropped_totem(&scratch);
    let second = [totem(id, Location::Entity { uuid: 11, slot: 0 })];

    let after = crashed.ledger();
    // The other place loads first, then the one the log names.
    entity_census(&*after, 3, Pass::Load, 2, &second);
    entity_census(&*after, 3, Pass::Load, 1, &first);
    let _ = drain(&*after);
    entity_census(&*after, 4, Pass::Save, 1, &first);
    let while_one = pickup_copy(&*after, 5, 18, id, &first);
    assert!(while_one.post_crash, "chunk 2 is unsaved: {while_one:?}");
    after.flush(Flush::Shutdown);
}

/// After a crash, a player's file gives back a stack that also turns up live elsewhere (a ground
/// item the crash's disk kept too). When the player's next save finds both, the alert is the
/// crash's, unless a save has sealed the player since the restart. Live copies are held either
/// way.
#[test]
fn two_live_copies_of_a_stack_the_crash_gave_back_are_the_crash() {
    for saved_first in [false, true] {
        let scratch = Scratch::new();
        let ledger = scratch.configured(QUARANTINE);
        let id = ledger.reserve(1).start;
        let carried = [totem(id, slot(1, 3))];
        view(&*ledger, 1, Pass::Load, 1, &carried);
        view(&*ledger, 2, Pass::Save, 1, &carried);
        ledger.flush(Flush::Save);
        let crashed = scratch.crash(ledger);

        let after = crashed.configured(QUARANTINE);
        view(&*after, 3, Pass::Load, 1, &carried);
        if saved_first {
            view(&*after, 4, Pass::Save, 1, &carried);
        }
        assert!(drain(&*after).is_empty());
        let ground = [totem(id, Location::Entity { uuid: 20, slot: 0 })];
        let _ = after.transaction(&Transaction::new(5, Actor::Server, Cause::Tick).after(&ground));
        view(&*after, 6, Pass::Save, 1, &carried);
        let alerts: Vec<_> = (drain(&*after).into_iter())
            .filter(|alert| alert.id.raw() == id)
            .collect();
        assert!(!alerts.is_empty(), "saved first: {saved_first}");
        assert!(
            alerts.iter().all(|alert| alert.post_crash != saved_first),
            "saved first: {saved_first}: {alerts:?}"
        );
        assert_eq!(
            standing(&*after),
            [(id, true)],
            "saved first: {saved_first}"
        );
        after.flush(Flush::Shutdown);
    }
}

/// Ticks start again from 0 in each process. Gear an earlier run saw go missing late in its run
/// is retired an hour into the next run, not only once the next run's clock passes the earlier's.
#[test]
fn gear_missing_before_a_restart_is_retired_an_hour_into_the_next_run() {
    let scratch = Scratch::new();
    let status = |ledger: &dyn Sink| {
        ledger
            .query(0, &horizon_core::provenance::Query::Status)
            .lines[0]
            .clone()
    };
    let census = |ledger: &dyn Sink, tick, held: &[Held]| {
        ledger.census(&Census {
            tick,
            pass: Pass::Save,
            place: Place::EntityChunk {
                dim: 0,
                cx: 0,
                cz: 0,
            },
            held,
        });
    };
    {
        let ledger = scratch.ledger();
        let gone = ledger.reserve(1).start;
        census(
            &*ledger,
            500_000,
            &[totem(gone, Location::Entity { uuid: 9, slot: 0 })],
        );
        census(&*ledger, 500_010, &[]);
        assert!(
            status(&*ledger).contains("missing=1"),
            "{}",
            status(&*ledger)
        );
        ledger.flush(Flush::Shutdown);
    }
    let ledger = scratch.ledger();
    census(&*ledger, crate::ledger::LOST_AFTER - 1, &[]);
    ledger.flush(Flush::Save);
    assert!(
        status(&*ledger).contains("missing=1"),
        "{}",
        status(&*ledger)
    );
    census(&*ledger, crate::ledger::LOST_AFTER, &[]);
    ledger.flush(Flush::Save);
    assert!(
        status(&*ledger).contains("missing=0"),
        "{}",
        status(&*ledger)
    );
    assert!(
        status(&*ledger).contains("terminal=1"),
        "{}",
        status(&*ledger)
    );
}

/// A mob's gear seen in its entity chunk's save, then gone from that chunk's next save (the mob
/// died without dropping it, or despawned): missing. Once no place has shown it for an hour of
/// ticks, the next save retires it, and so does the log for the next open. Gear the chunk still
/// shows and gear missing for less than the hour stay active; a player's missing stack retires
/// with the gear once it has been unseen for the hour.
#[test]
fn aged_missing_ids_are_retired_at_a_save() {
    let scratch = Scratch::new();
    let status = |ledger: &dyn Sink| {
        ledger
            .query(0, &horizon_core::provenance::Query::Status)
            .lines[0]
            .clone()
    };
    let chunk = |cx| Place::EntityChunk { dim: 0, cx, cz: 0 };
    let gone = {
        let ledger = scratch.ledger();
        let gone = ledger.reserve(4).start;
        let (kept, late, own) = (gone + 1, gone + 2, gone + 3);
        let gear = |id, uuid| totem(id, Location::Entity { uuid, slot: 0 });
        let census = |tick, cx, held: &[Held]| {
            ledger.census(&Census {
                tick,
                pass: Pass::Save,
                place: chunk(cx),
                held,
            });
        };
        census(10, 0, &[gear(gone, 9), gear(kept, 10)]);
        census(10, 1, &[gear(late, 11)]);
        view(&*ledger, 10, Pass::Save, 1, &[totem(own, slot(1, 0))]);
        // The mob holding `gone` died; the one holding `late` dies later.
        census(20, 0, &[gear(kept, 10)]);
        view(&*ledger, 20, Pass::Save, 1, &[]);
        census(30, 1, &[]);
        assert!(
            status(&*ledger).contains("missing=3"),
            "{}",
            status(&*ledger)
        );
        // An hour less a tick after `gone` went missing: nothing is retired yet.
        census(20 + crate::ledger::LOST_AFTER - 1, 0, &[gear(kept, 10)]);
        ledger.flush(Flush::Save);
        assert!(
            status(&*ledger).contains("missing=3"),
            "{}",
            status(&*ledger)
        );
        census(20 + crate::ledger::LOST_AFTER, 0, &[gear(kept, 10)]);
        ledger.flush(Flush::Save);
        assert!(
            status(&*ledger).contains("missing=1"),
            "{}",
            status(&*ledger)
        );
        assert!(
            status(&*ledger).contains("terminal=2"),
            "{}",
            status(&*ledger)
        );
        assert!(drain(&*ledger).is_empty());
        gone
    };
    let ledger = scratch.ledger();
    let mine = ledger
        .query(0, &horizon_core::provenance::Query::Status)
        .lines
        .join("\n");
    assert!(mine.contains("missing=1"), "{mine}");
    // Gone for good: a copy of it turning up is an ended ID's.
    ledger.census(&Census {
        tick: 1,
        pass: Pass::Load,
        place: chunk(5),
        held: &[totem(gone, Location::Entity { uuid: 12, slot: 0 })],
    });
    assert_alert(&*ledger, gone, AlertKind::Resurrection);
}

#[test]
fn a_large_aged_missing_set_leaves_no_active_entries_in_checkpoint() {
    let scratch = Scratch::new();
    let config = crate::parse_section(ENABLED).unwrap();
    let ledger = Ledger::open(config, &scratch.world()).unwrap();
    let (active, terminal) = ledger.synthetic_missing_snapshot(500_000);
    assert_eq!(active, 0);
    assert_eq!(terminal, 500_000);
}

/// A checkpoint writes the writer's shadow: the server thread copies nothing. A writer that
/// refused records (degraded) gets the ledger's whole state once, and its shadow starts again
/// from it (each save checks the shadow against the ledger's state).
#[test]
fn a_checkpoint_writes_the_writers_shadow_and_copies_only_after_refused_records() {
    let scratch = Scratch::new();
    let config = crate::parse_section(&format!("{ENABLED}\ncheckpoint_mb = 0")).unwrap();
    let ledger = Ledger::open(config, &scratch.world()).unwrap();
    let ids = ledger.reserve(3);
    let held: Vec<_> = (ids.start..ids.end)
        .map(|id| totem(id, slot(1, (id - ids.start) as u16)))
        .collect();
    view(&ledger, 1, Pass::Load, 1, &held);
    view(&ledger, 2, Pass::Save, 1, &held);
    assert_eq!(ledger.save_held().1, Some(false));
    ledger.wait_writer();
    assert_eq!(ledger.last_checkpoint().map(|(full, _)| full), Some(false));
    ledger.degrade_writer();
    let moved = [at(&held[0], slot(1, 9)), held[1].clone()];
    let _ = ledger.transaction(&transaction(3, &held[..2], &moved));
    view(&ledger, 4, Pass::Save, 1, &moved);
    assert_eq!(ledger.save_held().1, Some(true));
    let _ = ledger.transaction(&transaction(5, &moved, &moved[1..]));
    assert_eq!(ledger.save_held().1, Some(false));
    ledger.flush(Flush::Shutdown);
    let before = ledger.with_state(|state| state.active.keys().copied().collect::<HashSet<_>>());
    drop(ledger);
    let (state, _, _, _) = wal::open(&scratch.storage(), 0, Duration::from_secs(1)).unwrap();
    let after: HashSet<_> = state.active.keys().copied().collect();
    assert_eq!(before, after);
    assert!(state.terminal.is_empty() && !after.contains(&held[0].id.raw()));
}

/// A save that holds the server thread over 100 ms is counted, and `/antidupe status` shows it.
#[test]
fn a_save_that_holds_the_server_thread_shows_in_status() {
    let scratch = Scratch::new();
    let config = crate::parse_section(ENABLED).unwrap();
    let ledger = Ledger::open(config, &scratch.world()).unwrap();
    use horizon_core::provenance::Query;
    let status = |ledger: &Ledger| ledger.query(0, &Query::Status).lines.join("\n");
    assert!(status(&ledger).contains("saves over 100 ms: 0"));
    let id = ledger.reserve(1).start;
    view(&ledger, 1, Pass::Save, 1, &[totem(id, slot(1, 0))]);
    let store = scratch.storage();
    let pause = store.join("test-pause-save-barrier");
    fs::write(&pause, b"").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| ledger.flush(Flush::Save));
        let held = wait_for(&store.join("paused-save-barrier"), Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(150));
        fs::remove_file(pause).unwrap();
        assert!(held, "the save never reached its barrier");
    });
    let shown = status(&ledger);
    assert!(shown.contains("saves over 100 ms: 1 (last "), "{shown}");
}

/// A season's ledger: a million live stacks, a tenth of them missed by their homes' saves, and
/// five million tombstones. A save that checkpoints it holds the server thread for the records
/// since the last save, not for the ledger: the writer encodes its own shadow, and only the IDs
/// due to retire are looked at.
#[test]
#[ignore = "daily"]
fn a_season_scale_checkpoint_holds_the_server_thread_for_its_records_only() {
    use crate::ledger::State;
    const PLAYERS: u64 = 10_000;
    const SLOTS: u64 = 100;
    const TERMINAL: u64 = 5_000_000;
    // Missed stacks first missed over the past hour (all <= the round ticks so none look like
    // an earlier process's), about 500 due at each save of the rounds.
    const MISSED_FROM: u64 = 1_000_000;
    const MISSED_SPAN: u64 = 60_000;
    let scratch = Scratch::new();
    let config = crate::parse_section(&format!("{ENABLED}\ncheckpoint_mb = 0")).unwrap();
    let ledger = Ledger::open(config, &scratch.world()).unwrap();
    let built = Instant::now();
    let mut state = State::new(0);
    let item: Arc<str> = "minecraft:bow".into();
    for player in 0..PLAYERS {
        let mut shown = HashSet::new();
        for slot in 0..SLOTS {
            let seq = 1 + player * SLOTS + slot;
            let id = StackId::new(0, seq).raw();
            let missed = seq.is_multiple_of(10);
            let entry = if missed {
                ActiveEntry {
                    item: item.clone(),
                    count: 1,
                    home: LocationKey::Entity(u128::from(seq), 0),
                    place: PlaceKey::EntityChunk(0, (player % 100) as i32, (player / 100) as i32),
                    parent: 0,
                    missing_since_tick: Some(MISSED_FROM + (seq * 7_919) % MISSED_SPAN),
                }
            } else {
                ActiveEntry {
                    item: item.clone(),
                    count: 1,
                    home: LocationKey::PlayerSlot(u128::from(player), slot as u16),
                    place: PlaceKey::Player(u128::from(player)),
                    parent: 0,
                    missing_since_tick: None,
                }
            };
            // Minted elsewhere, and some of them moved here since: a source each, and a former
            // home for those.
            let moved = seq % 10 == 5;
            let minted = if moved {
                ActiveEntry {
                    home: LocationKey::PlayerSlot(u128::from(player + 1), slot as u16),
                    place: PlaceKey::Player(u128::from(player + 1)),
                    missing_since_tick: None,
                    ..entry.clone()
                }
            } else {
                entry.clone()
            };
            state.apply(
                0,
                &RecordKind::Mint {
                    id,
                    entry: minted,
                    source: horizon_core::provenance::MintSource::Fishing,
                    actor: None,
                },
            );
            if moved {
                state.apply(0, &RecordKind::Move { id, entry });
            }
            if !missed {
                shown.insert(id);
            }
        }
        state.apply(
            0,
            &RecordKind::Seal {
                place: PlaceKey::Player(u128::from(player)),
                ids: shown,
                watched: None,
                vehicles: Default::default(),
            },
        );
    }
    for seq in 1..=TERMINAL {
        state.apply(
            0,
            &RecordKind::Retire {
                id: StackId::new(1, seq).raw(),
            },
        );
    }
    assert_eq!(state.active.len() as u64, PLAYERS * SLOTS);
    assert_eq!(state.terminal.len() as u64, TERMINAL);
    assert_eq!(state.departed.len() as u64, PLAYERS * SLOTS / 10);
    // What the base held the server thread for at each checkpoint: a copy of the ledger, and at
    // each save a pass over every active ID for the ones to retire.
    let started = Instant::now();
    let copy = state.for_checkpoint();
    let base_copy = started.elapsed();
    drop(copy);
    let started = Instant::now();
    let due = (state.active.values())
        .filter(|entry| {
            entry
                .missing_since_tick
                .is_some_and(|tick| tick < MISSED_FROM)
        })
        .count();
    let base_sweep = started.elapsed();
    assert_eq!(due, 0);
    // A crash earlier in the season left a million places to restore: the base copied them at
    // each save.
    let crashed: Vec<_> = (0..1_000_000)
        .map(|i| PlaceKey::Chunk(0, i % 1_000, i / 1_000))
        .collect();
    let places: HashSet<_> = crashed.iter().cloned().collect();
    let started = Instant::now();
    let copy = places.clone();
    let base_doubt = started.elapsed();
    drop((copy, places));
    let high_water = state.high_water_seq;
    ledger.seed(state, (high_water, &crashed));
    drop(crashed);
    println!("built and seeded in {:?}", built.elapsed());
    let mut worst = Duration::ZERO;
    for round in 0..3u64 {
        ledger.wait_writer();
        let tick = MISSED_FROM + 72_000 + 300 * (round + 1);
        // A player's save shows what it holds, and another player moves a few stacks.
        let player = round;
        let held: Vec<_> = (0..SLOTS)
            .filter(|slot| !(1 + player * SLOTS + slot).is_multiple_of(10))
            .map(|slot| {
                totem(
                    StackId::new(0, 1 + player * SLOTS + slot).raw(),
                    slot_of(player, slot),
                )
            })
            .map(|held| Held {
                item: item.clone(),
                ..held
            })
            .collect();
        view(&ledger, tick, Pass::Save, u128::from(player), &held);
        let mover = 100 + round;
        let before: Vec<_> = (1..=20)
            .map(|slot| Held {
                item: item.clone(),
                ..totem(
                    StackId::new(0, 1 + mover * SLOTS + slot).raw(),
                    slot_of(mover, slot),
                )
            })
            .filter(|held| !held.id.seq().is_multiple_of(10))
            .collect();
        let after: Vec<_> = before
            .iter()
            .map(|held| at(held, slot_of(mover, 40 + (held.id.seq() - 1) % SLOTS)))
            .collect();
        let tx = Transaction::new(
            tick,
            Actor::Player {
                uuid: u128::from(mover),
                creative: false,
                op: 0,
            },
            Cause::Click { menu: 2, mode: 0 },
        )
        .closed(true)
        .before(&before)
        .after(&after);
        let _ = ledger.transaction(&tx);
        let (held, full) = ledger.save_held();
        ledger.wait_writer();
        let written = ledger.last_checkpoint();
        println!(
            "round {round}: save held the server thread {held:?} (full copy: {full:?}); \
             checkpoint written on the writer's thread: {written:?}"
        );
        assert_eq!(full, Some(false), "the checkpoint copied the ledger");
        assert_eq!(written.map(|(full, _)| full), Some(false));
        worst = worst.max(held);
    }
    println!(
        "ANTIDUPE_SEASON active={} terminal={TERMINAL} places to restore=1000000 worst save \
         hold {worst:?}; the base's snapshot copy {base_copy:?}, retire sweep {base_sweep:?} \
         and crash doubt copy {base_doubt:?}",
        PLAYERS * SLOTS
    );
    // Bound against the base's full-copy cost (with a 25 ms floor for busy-disk fsync jitter) so
    // CI does not flake under load while still catching any return of the per-save full copy.
    let ceiling = (base_copy / 3).max(Duration::from_millis(25));
    assert!(
        worst < ceiling,
        "a season-scale save held the server thread {worst:?} (ceiling {ceiling:?}, base copy {base_copy:?})"
    );
}

fn slot_of(player: u64, slot: u64) -> Location {
    Location::PlayerSlot {
        player: u128::from(player),
        slot: slot as u16,
    }
}

#[test]
fn mod_held_items_survive_lost_after_and_detect_double_delivery() {
    let scratch = Scratch::new();
    let (id, stale_id, kept);
    {
        let ledger = scratch.configured(QUARANTINE);
        let range = ledger.reserve(3);
        id = range.start;
        stale_id = range.start + 1;
        kept = range.start + 2;
        view(
            &*ledger,
            1,
            Pass::Load,
            1,
            &[
                totem(id, slot(1, 0)),
                totem(stale_id, slot(1, 1)),
                totem(kept, slot(1, 2)),
            ],
        );
        // Mod removes `id` and `stale_id` from player 1 into an external store (e.g. /ah),
        // leaving `kept` behind.
        let remaining = [totem(kept, slot(1, 2))];
        let take = Transaction::new(10, Actor::Mod, Cause::ModWrite)
            .player_view(1)
            .after(&remaining);
        assert_eq!(ledger.transaction(&take), Verdict::Allow);
        // Player 1 saves without the mod-held items; they stay mod-held, not missing.
        view(&*ledger, 20, Pass::Save, 1, &remaining);
        view(&*ledger, 21, Pass::Unload, 1, &remaining);
        // Advance well past LOST_AFTER (1 hour) and checkpoint.
        view(
            &*ledger,
            20 + crate::ledger::LOST_AFTER + 1_000,
            Pass::Save,
            2,
            &[],
        );
        ledger.flush(Flush::Save);
        let status = ledger
            .query(0, &horizon_core::provenance::Query::Status)
            .lines
            .join("\n");
        assert!(status.contains("missing=0 terminal=0"), "{status}");
        assert!(drain(&*ledger).is_empty());
        ledger.flush(Flush::Shutdown);
    }

    // Reopen from checkpoint: mod-held state must persist across restarts.
    let ledger = scratch.configured(QUARANTINE);
    let delivered = [totem(id, slot(2, 0))];
    let give = Transaction::new(100, Actor::Mod, Cause::ModWrite)
        .player_view(2)
        .after(&delivered);
    assert_eq!(ledger.transaction(&give), Verdict::Allow);
    assert!(drain(&*ledger).is_empty());
    assert!(standing(&*ledger).is_empty());

    // Genuine duplicate delivery of the same ID to a third player must still collide.
    let dupe = [totem(id, slot(3, 0))];
    let second_give = Transaction::new(101, Actor::Mod, Cause::ModWrite)
        .player_view(3)
        .after(&dupe);
    assert_eq!(ledger.transaction(&second_give), Verdict::Allow);
    view(&*ledger, 102, Pass::Save, 2, &delivered);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
    assert!(standing(&*ledger).contains(&(id, true)));

    // A stale reload of player 1 containing `stale_id` after a save without it must still flag.
    view(
        &*ledger,
        103,
        Pass::Load,
        1,
        &[totem(stale_id, slot(1, 1)), totem(kept, slot(1, 2))],
    );
    assert_alert(&*ledger, stale_id, AlertKind::Resurrection);
}

#[test]
fn mod_held_last_item_stale_reload_after_empty_save_flags_and_quarantines() {
    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let range = ledger.reserve(2);
    let stale_id = range.start;
    let returned_id = range.start + 1;

    // Player 1 holds only `stale_id`; mod removes it and player 1 saves empty (erasing sealed_places).
    view(&*ledger, 1, Pass::Load, 1, &[totem(stale_id, slot(1, 0))]);
    let take_p1 = Transaction::new(10, Actor::Mod, Cause::ModWrite)
        .player_view(1)
        .after(&[]);
    assert_eq!(ledger.transaction(&take_p1), Verdict::Allow);
    view(&*ledger, 20, Pass::Save, 1, &[]);
    view(&*ledger, 21, Pass::Unload, 1, &[]);
    assert!(drain(&*ledger).is_empty());

    // Reloading a stale `Kept` copy at its original home must fire Resurrection and quarantine it.
    view(&*ledger, 30, Pass::Load, 1, &[totem(stale_id, slot(1, 0))]);
    assert_alert(&*ledger, stale_id, AlertKind::Resurrection);
    assert!(standing(&*ledger).contains(&(stale_id, true)));

    // Player 2 holds only `returned_id`; mod removes it and player 2 saves empty.
    view(
        &*ledger,
        40,
        Pass::Load,
        2,
        &[totem(returned_id, slot(2, 0))],
    );
    let take_p2 = Transaction::new(50, Actor::Mod, Cause::ModWrite)
        .player_view(2)
        .after(&[]);
    assert_eq!(ledger.transaction(&take_p2), Verdict::Allow);
    view(&*ledger, 60, Pass::Save, 2, &[]);
    view(&*ledger, 61, Pass::Unload, 2, &[]);
    assert!(drain(&*ledger).is_empty());

    // Legitimate Actor::Mod delivery back to the same player moves cleanly with 0 alerts.
    let return_same = [totem(returned_id, slot(2, 0))];
    let give_same = Transaction::new(70, Actor::Mod, Cause::ModWrite)
        .player_view(2)
        .after(&return_same);
    assert_eq!(ledger.transaction(&give_same), Verdict::Allow);
    assert!(drain(&*ledger).is_empty());
    assert!(!standing(&*ledger).iter().any(|&(id, _)| id == returned_id));
    assert!(ledger.live_at(StackId::from_raw(returned_id), slot(2, 0)));

    // Mod removes it again, player 2 saves empty, and mod delivers to player 3 with 0 alerts.
    let take_p2_again = Transaction::new(80, Actor::Mod, Cause::ModWrite)
        .player_view(2)
        .after(&[]);
    assert_eq!(ledger.transaction(&take_p2_again), Verdict::Allow);
    view(&*ledger, 90, Pass::Save, 2, &[]);
    view(&*ledger, 91, Pass::Unload, 2, &[]);
    let deliver_p3 = [totem(returned_id, slot(3, 0))];
    let give_p3 = Transaction::new(100, Actor::Mod, Cause::ModWrite)
        .player_view(3)
        .after(&deliver_p3);
    assert_eq!(ledger.transaction(&give_p3), Verdict::Allow);
    assert!(drain(&*ledger).is_empty());
    assert!(!standing(&*ledger).iter().any(|&(id, _)| id == returned_id));
    assert!(ledger.live_at(StackId::from_raw(returned_id), slot(3, 0)));
}

#[test]
fn same_entity_chunk_entity_to_entity_transfer_reconciles_without_collision() {
    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let entity_chunk = Place::EntityChunk {
        dim: 0,
        cx: 2,
        cz: -3,
    };
    let mob_armor = Location::Entity { uuid: 100, slot: 4 };
    let dropped_item = Location::Entity { uuid: 200, slot: 0 };

    // Mob wearing the tracked item loads in the entity chunk.
    ledger.census(&Census {
        tick: 1,
        pass: Pass::Load,
        place: entity_chunk,
        held: &[totem(id, mob_armor)],
    });
    // Mob dies and drops an ItemEntity in the same chunk without `mob_armor` in `before`.
    let dropped = [totem(id, dropped_item)];
    let drop_tx = Transaction::new(2, Actor::Server, Cause::Tick).after(&dropped);
    assert_eq!(ledger.transaction(&drop_tx), Verdict::Allow);
    assert!(drain(&*ledger).is_empty());

    // Next census of the same EntityChunk: the mob is gone and only the ItemEntity holds `id`.
    ledger.census(&Census {
        tick: 3,
        pass: Pass::Save,
        place: entity_chunk,
        held: &[totem(id, dropped_item)],
    });
    assert!(drain(&*ledger).is_empty());
    assert!(standing(&*ledger).is_empty());
    assert!(ledger.live_at(StackId::from_raw(id), dropped_item));

    // A genuine duplicate where both entities appear in the same EntityChunk must still collide.
    let clone_entity = Location::Entity { uuid: 300, slot: 0 };
    ledger.census(&Census {
        tick: 4,
        pass: Pass::Save,
        place: entity_chunk,
        held: &[totem(id, dropped_item), totem(id, clone_entity)],
    });
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
    assert!(standing(&*ledger).contains(&(id, true)));
}

#[test]
fn a_store_read_ahead_opens_as_read_and_is_dropped_once_the_store_changes() {
    let scratch = Scratch::new();
    let config = crate::parse_section(ENABLED).unwrap();
    let record = |slot| {
        let ledger = scratch.ledger();
        let id = ledger.reserve(1).start;
        let place = Place::Chunk {
            dim: 0,
            cx: 0,
            cz: 0,
        };
        let held = [totem(
            id,
            Location::Block {
                dim: 0,
                pos: [0, 64, 0],
                slot,
            },
        )];
        ledger.census(&Census {
            tick: 1,
            pass: Pass::Save,
            place,
            held: &held,
        });
        ledger.flush(Flush::Shutdown);
        id
    };
    let first = record(0);
    crate::preload_from_server_toml(ENABLED, &scratch.world());
    let ledger = crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    assert!(ledger.replayed(|state| state.active.contains_key(&first)));
    drop(ledger);

    crate::preload_from_server_toml(ENABLED, &scratch.world());
    let ahead = crate::wal::take_ahead(&scratch.storage()).expect("a current store is read");
    let binding = || crate::wal::binding(&scratch.storage()).unwrap();
    assert!(ahead.matches(&binding(), config.instance));
    record(1);
    assert!(!ahead.matches(&binding(), config.instance));
}

#[cfg(unix)]
#[test]
fn nothing_behind_a_link_is_read_ahead() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let read = || {
        crate::preload_from_server_toml(ENABLED, &scratch.world());
        crate::wal::take_ahead(&scratch.storage()).is_some()
    };
    assert!(read());
    let elsewhere = scratch.0.join("elsewhere");
    for linked in [
        scratch.storage().join("wal.log"),
        scratch.storage().join("snapshot.bin"),
        scratch.storage(),
    ] {
        fs::rename(&linked, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
        assert!(!read(), "{}", linked.display());
        fs::remove_file(&linked).unwrap();
        fs::rename(&elsewhere, &linked).unwrap();
    }
}
