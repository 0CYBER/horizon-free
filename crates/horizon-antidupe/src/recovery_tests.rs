/// After a crash, a stack whose home no save confirmed is marked missing until it turns up. If
/// it ends first, the state as the disk gave it still reads.
#[test]
fn the_replayed_state_reads_after_a_recovered_id_ends() {
    use horizon_core::provenance::Destroy;

    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(1, 0))];
    // No save after the pickup confirms the home.
    let _ = ledger.transaction(&Transaction::new(1, SURVIVAL, Cause::Pickup).after(&carried));
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);

    let config = Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let after = crate::ledger::Ledger::open(config, &crashed.world()).unwrap();
    assert!(after.replayed(|state| state.active.contains_key(&id)));
    let used = Transaction::new(2, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(&carried);
    let _ = after.transaction(&used);
    assert!(!after.replayed(|state| state.active.contains_key(&id)));
}

/// A stack is used up and its holder is saved twice without it; then the server crashes, and
/// the holder's first load still has it. No save held it there, so the crash did not bring it
/// back: the ID stays ended, and after the next clean start the copy is held.
#[test]
fn a_crash_does_not_take_back_an_id_no_save_held() {
    use horizon_core::provenance::{Destroy, Query};
    // The holder keeps another stack, so its save lists that one, or nothing at all.
    for keeps_another in [true, false] {
        let scratch = Scratch::new();
        let ledger = scratch.configured(QUARANTINE);
        let ids = ledger.reserve(2);
        let id = ids.start;
        let carried = [totem(id, slot(1, 0))];
        let rest: Vec<Held> = (keeps_another.then(|| totem(ids.start + 1, slot(1, 1))))
            .into_iter()
            .collect();
        let both: Vec<Held> = carried.iter().chain(&rest).cloned().collect();
        view(&*ledger, 1, Pass::Load, 1, &both);
        view(&*ledger, 2, Pass::Save, 1, &both);
        let used = Transaction::new(3, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(&carried);
        assert_eq!(ledger.transaction(&used), Verdict::Allow);
        view(&*ledger, 4, Pass::Save, 1, &rest);
        view(&*ledger, 5, Pass::Save, 1, &rest);
        ledger.flush(Flush::Save);
        let crashed = scratch.crash(ledger);

        let after = crashed.configured(QUARANTINE);
        view(&*after, 6, Pass::Load, 1, &both);
        view(&*after, 7, Pass::Save, 1, &both);
        let alerts = drain(&*after);
        assert!(alerts.iter().all(|alert| alert.post_crash), "{alerts:?}");
        let trace = after.query(0, &Query::Trace(StackId::from_raw(id))).lines;
        assert!(
            !trace.iter().any(|line| line.contains("Adopted")),
            "a copy no save held was taken back in: {trace:#?}"
        );
        after.flush(Flush::Shutdown);
        drop(after);

        let clean = crashed.configured(QUARANTINE);
        view(&*clean, 8, Pass::Load, 1, &both);
        assert!(!assert_alert(&*clean, id, AlertKind::Resurrection).post_crash);
        assert!(standing(&*clean).contains(&(id, true)));
    }
}

fn crash_with_unrecorded_id(scratch: &Scratch) -> (Scratch, u64) {
    let ledger = scratch.configured(QUARANTINE);
    let ids = ledger.reserve(2).start;
    // The log keeps the later ID and so its high-water mark, but no record of the earlier one.
    let (lost, kept) = (ids, ids + 1);
    let other = [totem(kept, slot(2, 0))];
    view(&*ledger, 1, Pass::Load, 2, &other);
    view(&*ledger, 2, Pass::Save, 2, &other);
    ledger.flush(Flush::Save);
    (scratch.crash(ledger), lost)
}

fn crash_with_offline_holder(scratch: &Scratch) -> (Scratch, u64, [Held; 1]) {
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(3, 0))];
    view(&*ledger, 1, Pass::Load, 3, &carried);
    view(&*ledger, 2, Pass::Save, 3, &carried);
    view(&*ledger, 2, Pass::Unload, 3, &carried);
    ledger.flush(Flush::Save);
    (scratch.crash(ledger), id, carried)
}

/// After a crash, a place's first load can hold an ID the log kept no record of: the save is
/// newer than all the log kept of it. The ID is taken back in, so a clean restart raises nothing.
#[test]
fn a_crash_takes_back_an_id_the_log_lost() {
    use horizon_core::provenance::Query;

    let scratch = Scratch::new();
    let (crashed, lost) = crash_with_unrecorded_id(&scratch);

    let after = crashed.configured(QUARANTINE);
    let found = [totem(lost, slot(1, 0))];
    view(&*after, 3, Pass::Load, 1, &found);
    view(&*after, 4, Pass::Save, 1, &found);
    let alerts = drain(&*after);
    assert!(alerts.iter().all(|alert| alert.post_crash), "{alerts:?}");
    let trace = after.query(0, &Query::Trace(StackId::from_raw(lost))).lines;
    assert!(
        trace.iter().any(|line| line.contains("Adopted")),
        "{trace:#?}"
    );
    after.flush(Flush::Shutdown);
    drop(after);

    let clean = crashed.configured(QUARANTINE);
    view(&*clean, 5, Pass::Load, 1, &found);
    let alerts = drain(&*clean);
    assert!(alerts.is_empty(), "{alerts:?}");
}

/// Long after a crash, a stack its offline holder's save sealed turns up with another player.
/// That copy is no crash's doing, so it is held, as it would be in a clean process.
#[test]
fn a_copy_long_after_a_crash_is_held() {
    let scratch = Scratch::new();
    let (crashed, id, _carried) = crash_with_offline_holder(&scratch);

    let after = crashed.configured(QUARANTINE);
    view(&*after, 3, Pass::Load, 4, &[]);
    assert!(drain(&*after).is_empty());
    let copy = [totem(id, slot(4, 0))];
    let _ = after.transaction(&transaction(100_000, &[], &copy));
    view(&*after, 100_001, Pass::Save, 4, &copy);
    let alerts = drain(&*after);
    assert!(
        alerts.iter().any(|alert| alert.id.raw() == id),
        "{alerts:?}"
    );
    assert!(alerts.iter().all(|alert| !alert.post_crash), "{alerts:?}");
    assert_eq!(standing(&*after), [(id, true)]);
}

/// After a crash, a mod's store can give back a stack it took after its holder's last save, in
/// records the crash lost: the store outlives the crash. Until that holder loads, the copy is
/// tagged, and held all the same. A player's copy of the same stack is held untagged: see the
/// test above.
#[test]
fn a_mod_write_after_a_crash_is_held_and_tagged_until_the_home_loads() {
    let scratch = Scratch::new();
    let (crashed, id, carried) = crash_with_offline_holder(&scratch);

    let after = crashed.configured(QUARANTINE);
    view(&*after, 3, Pass::Load, 4, &[]);
    let given = [totem(id, slot(4, 0))];
    let write = Transaction::new(100_000, Actor::Mod, Cause::ModWrite).after(&given);
    let _ = after.transaction(&write);
    view(&*after, 100_001, Pass::Save, 4, &given);
    let alerts = drain(&*after);
    assert!(
        alerts.iter().any(|alert| alert.id.raw() == id),
        "{alerts:?}"
    );
    assert!(alerts.iter().all(|alert| alert.post_crash), "{alerts:?}");
    assert_eq!(standing(&*after), [(id, true)]);

    // Its holder loads with it: the crash made two copies. A later one is not tagged.
    view(&*after, 100_002, Pass::Load, 3, &carried);
    view(&*after, 100_003, Pass::Save, 3, &carried);
    view(&*after, 100_003, Pass::Unload, 3, &carried);
    let copy = [totem(id, slot(5, 0))];
    let _ = after.transaction(&transaction(100_004, &[], &copy));
    view(&*after, 100_005, Pass::Save, 5, &copy);
    let alerts = drain(&*after);
    assert!(
        alerts
            .iter()
            .any(|alert| alert.id.raw() == id && !alert.post_crash),
        "{alerts:?}"
    );
    assert!(standing(&*after).is_empty(), "the hold stays");
}

/// After a crash, the places whose first load is still to come are the ones the log knows.
/// Each leaves the list at its first census, and places the log never knew never join it.
#[test]
fn a_crash_restores_each_known_place_once() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let carried = [totem(ledger.reserve(1).start, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &carried);
    view(&*ledger, 2, Pass::Save, 1, &carried);
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);

    let config = Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let after = crate::ledger::Ledger::open(config, &crashed.world()).unwrap();
    assert_eq!(after.places_to_restore(), 1);
    for player in 100..1100 {
        view(&after, 3, Pass::Load, player, &[]);
        view(&after, 4, Pass::Save, player, &[]);
    }
    assert_eq!(after.places_to_restore(), 1);
    view(&after, 5, Pass::Load, 1, &carried);
    view(&after, 6, Pass::Save, 1, &carried);
    assert_eq!(after.places_to_restore(), 0);
}

/// A checkpoint keeps none of the ledger's own ended IDs. After a crash, a first load that
/// shows one that ended before the last checkpoint takes it back, as before the checkpoint,
/// only when the holder's last save on record still lists it. A holder saved without it since
/// keeps the copy held, untagged, as without the crash. A lost record of that later save leaves
/// the same state as no save: the second leg.
#[test]
fn a_crash_does_not_take_back_an_id_ended_before_a_checkpoint() {
    use horizon_core::provenance::{Destroy, Query};
    for saved_without in [true, false] {
        let scratch = Scratch::new();
        let ledger = scratch.configured(QUARANTINE);
        let id = ledger.reserve(1).start;
        let carried = [totem(id, slot(1, 0))];
        view(&*ledger, 1, Pass::Load, 1, &carried);
        view(&*ledger, 2, Pass::Save, 1, &carried);
        let used = Transaction::new(3, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(&carried);
        assert_eq!(ledger.transaction(&used), Verdict::Allow);
        if saved_without {
            view(&*ledger, 4, Pass::Save, 1, &[]);
        }
        ledger.flush(Flush::Shutdown);
        drop(ledger);

        let clean = scratch.configured(QUARANTINE);
        if saved_without {
            view(&*clean, 5, Pass::Load, 1, &[]);
            view(&*clean, 6, Pass::Save, 1, &[]);
        }
        clean.flush(Flush::Save);
        let crashed = Scratch::from_store(&scratch.storage());
        drop(clean);

        let after = crashed.configured(QUARANTINE);
        view(&*after, 7, Pass::Load, 1, &carried);
        let alert = assert_alert(&*after, id, AlertKind::Resurrection);
        let trace = after.query(0, &Query::Trace(StackId::from_raw(id))).lines;
        let adopted = trace.iter().any(|line| line.contains("Adopted"));
        if saved_without {
            assert!(!alert.post_crash && !adopted, "{alert:?} {trace:#?}");
            assert_eq!(standing(&*after), [(id, true)]);
        } else {
            // The holder's last save on record still lists it: the crash undid its use.
            assert!(alert.post_crash && adopted, "{alert:?} {trace:#?}");
            assert!(standing(&*after).is_empty());
        }
    }
}

/// After a crash, an ID from before it can end in the new process, and a checkpoint during the
/// run then drops it from the log. As for one a checkpoint before the crash dropped, a later
/// copy is held, untagged, and a first load takes it back only where the save on record lists it.
#[test]
fn a_checkpoint_after_a_crash_drops_an_ended_id_as_one_before_it() {
    use horizon_core::provenance::{Destroy, Query};
    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let ids = ledger.reserve(2);
    let (id, sealed) = (ids.start, ids.start + 1);
    let carried = [totem(id, slot(1, 0))];
    let kept = [totem(sealed, slot(4, 0))];
    view(&*ledger, 1, Pass::Load, 1, &carried);
    view(&*ledger, 2, Pass::Save, 1, &carried);
    view(&*ledger, 1, Pass::Load, 4, &kept);
    view(&*ledger, 2, Pass::Save, 4, &kept);
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);

    let after = crashed.configured(&format!("{QUARANTINE}\ncheckpoint_mb=0"));
    view(&*after, 3, Pass::Load, 1, &carried);
    for (place, used) in [(1, &carried), (4, &kept)] {
        let used = Transaction::new(4, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(used);
        assert_eq!(after.transaction(&used), Verdict::Allow);
        if place == 1 {
            view(&*after, 5, Pass::Save, 1, &[]);
        }
    }
    // The second save waits for the first one's checkpoint, which drops both ended IDs.
    after.flush(Flush::Save);
    after.flush(Flush::Save);
    assert!(drain(&*after).is_empty());

    let copy = [totem(id, slot(2, 0))];
    let _ = after.transaction(&transaction(100_000, &[], &copy));
    let alerts = drain(&*after);
    let own: Vec<_> = alerts.iter().filter(|alert| alert.id.raw() == id).collect();
    assert!(
        !own.is_empty() && own.iter().all(|alert| !alert.post_crash),
        "{alerts:?}"
    );
    assert_eq!(standing(&*after), [(id, true)]);
    view(&*after, 100_001, Pass::Load, 3, &[totem(id, slot(3, 0))]);
    let alerts = drain(&*after);
    assert!(alerts.iter().all(|alert| !alert.post_crash), "{alerts:?}");
    let trace = |id| after.query(0, &Query::Trace(StackId::from_raw(id))).lines;
    assert!(!trace(id).iter().any(|line| line.contains("Adopted")));

    // Its holder's save on record still lists the other one: the crash undid its use.
    view(&*after, 100_002, Pass::Load, 4, &kept);
    let alerts = drain(&*after);
    assert!(alerts.iter().all(|alert| alert.post_crash), "{alerts:?}");
    assert!(trace(sealed).iter().any(|line| line.contains("Adopted")));
    assert!(standing(&*after).is_empty());
}

/// A stack is used up after the last save, and the server crashes: the world comes back with
/// it. The first load takes the ended ID back in, so it raises nothing after the next clean
/// start, a hold finds it, and a later copy of it collides.
#[test]
fn a_crash_rollback_takes_an_ended_id_back_in() {
    use horizon_core::provenance::{Destroy, Query};
    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &carried);
    view(&*ledger, 2, Pass::Save, 1, &carried);
    let used = Transaction::new(3, SURVIVAL, Cause::Destroy(Destroy::Used)).destroyed(&carried);
    assert_eq!(ledger.transaction(&used), Verdict::Allow);
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);
    let after = crashed.configured(QUARANTINE);
    view(&*after, 4, Pass::Load, 1, &carried);
    view(&*after, 5, Pass::Save, 1, &carried);
    let reload = drain(&*after);
    assert!(
        !reload.is_empty() && reload.iter().all(|alert| alert.post_crash),
        "{reload:?}"
    );
    after.flush(Flush::Shutdown);
    drop(after);
    let clean = crashed.configured(QUARANTINE);
    view(&*clean, 6, Pass::Load, 1, &carried);
    view(&*clean, 7, Pass::Save, 1, &carried);
    let alerts = drain(&*clean);
    assert!(alerts.is_empty(), "{alerts:?}");
    let copy = [totem(id, slot(2, 0))];
    view(&*clean, 8, Pass::Load, 2, &copy);
    view(&*clean, 8, Pass::Save, 2, &copy);
    view(&*clean, 9, Pass::Save, 1, &carried);
    assert!(!assert_alert(&*clean, id, AlertKind::LocationCollision).post_crash);
    let hold = Query::Quarantine(StackId::from_raw(id));
    let lines = clean.query_as(0, &hold, 10, Actor::Server).lines;
    assert!(lines[0].ends_with(" already held."), "{lines:?}");
}

/// After a crash, the IDs no save confirmed are marked missing until next seen: by design, and
/// thousands of them on a busy server. Status counts them on their own line, so `missing` and its
/// per-item lines keep meaning stacks a census of their home missed.
#[test]
fn status_counts_ids_unconfirmed_at_a_crash_apart_from_missing() {
    use horizon_core::provenance::Query;
    let scratch = Scratch::new();
    let ledger = scratch.configured(HOLDING);
    let ids = ledger.reserve(3).start;
    let (kept, missed, unsaved) = (ids, ids + 1, ids + 2);
    // Player 1 is saved with two stacks, then with one: the other is missing.
    let both = [totem(kept, slot(1, 0)), totem(missed, slot(1, 1))];
    view(&*ledger, 1, Pass::Load, 1, &both);
    view(&*ledger, 2, Pass::Save, 1, &both);
    view(&*ledger, 3, Pass::Save, 1, &both[..1]);
    // Player 2 is loaded and never saved before the crash: its stack is unconfirmed.
    view(&*ledger, 4, Pass::Load, 2, &[totem(unsaved, slot(2, 0))]);
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);

    let after = crashed.configured(HOLDING);
    let status = after.query(0, &Query::Status).lines;
    assert!(status[0].starts_with("active=1 missing=1 "), "{status:?}");
    assert!(
        status
            .iter()
            .any(|line| line.starts_with("unconfirmed at crash: 1 ")),
        "{status:?}"
    );
    let per_item: Vec<_> = (status.iter())
        .filter(|line| line.starts_with("missing minecraft:"))
        .collect();
    assert_eq!(
        per_item,
        ["missing minecraft:totem_of_undying: 1"],
        "{status:?}"
    );
}

/// A crash leaves the places it may have rolled back in doubt until each loads once. A clean
/// restart before then keeps that doubt. The world-copy test's case: a chunk is sealed with 3
/// diamonds, saved again with 19 whose seal record the crash loses, and loads with 19 after it.
/// That is the crash's doing, tagged post_crash, whether the chunk loads in the first process
/// after the crash or after a clean restart that never loaded it.
#[test]
fn a_crash_stays_in_doubt_across_a_clean_restart() {
    let config = Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        ..Config::default()
    };
    let place = Place::Chunk {
        dim: 0,
        cx: -94,
        cz: 19,
    };
    let chest = Location::Block {
        dim: 0,
        pos: [-1500, 64, 310],
        slot: 0,
    };
    let census = |sink: &dyn Sink, tick, pass, count| {
        sink.census(&Census {
            tick,
            pass,
            place,
            held: &[diamond(count, chest)],
        })
    };
    for restart_between in [false, true] {
        let scratch = Scratch::new();
        let ledger = crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
        census(&ledger, 1, Pass::Load, 3);
        census(&ledger, 2, Pass::Save, 3);
        ledger.flush(Flush::Save);
        let crashed = Scratch::from_store(&scratch.storage());
        drop(ledger);

        let open = || crate::ledger::Ledger::open(config.clone(), &crashed.world()).unwrap();
        let mut after = open();
        if restart_between {
            // The first start after the crash never loads the chunk, and stops cleanly.
            after.flush(Flush::Shutdown);
            drop(after);
            after = open();
        }
        census(&after, 3, Pass::Load, 19);
        let alert = assert_alert(&after, 0, AlertKind::CountInflation);
        assert!(
            alert.post_crash,
            "restart between: {restart_between}: {alert:?}"
        );
        // Once loaded, the chunk is past the crash: a later inflation there is no crash's.
        census(&after, 4, Pass::Unload, 19);
        census(&after, 5, Pass::Load, 20);
        let alert = assert_alert(&after, 0, AlertKind::CountInflation);
        assert!(
            !alert.post_crash,
            "restart between: {restart_between}: {alert:?}"
        );
    }
}

/// A ledger that goes without an explicit shutdown (its process unwinds from a panic, or the
/// world's save failed) is not marked clean: the next open is after a crash, and what the first
/// load of a sealed place brings back is the crash's. An explicit shutdown still marks it clean.
#[test]
fn a_ledger_dropped_without_a_shutdown_opens_as_after_a_crash() {
    let config = Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        ..Config::default()
    };
    let place = Place::Chunk {
        dim: 0,
        cx: 7,
        cz: -3,
    };
    let chest = Location::Block {
        dim: 0,
        pos: [120, 64, -40],
        slot: 0,
    };
    let census = |sink: &dyn Sink, tick, pass, count| {
        sink.census(&Census {
            tick,
            pass,
            place,
            held: &[diamond(count, chest)],
        })
    };
    for shut_down in [false, true] {
        let scratch = Scratch::new();
        let open = || crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
        let ledger = open();
        census(&ledger, 1, Pass::Load, 3);
        census(&ledger, 2, Pass::Save, 3);
        census(&ledger, 3, Pass::Unload, 3);
        if shut_down {
            ledger.flush(Flush::Shutdown);
        }
        drop(ledger);
        let after = open();
        census(&after, 4, Pass::Load, 19);
        let alert = assert_alert(&after, 0, AlertKind::CountInflation);
        assert_eq!(
            alert.post_crash, !shut_down,
            "shut down: {shut_down}: {alert:?}"
        );
        after.flush(Flush::Shutdown);
    }
}

/// Once every place in doubt has loaded, the doubt ends: the next clean start keeps nothing.
#[test]
fn a_crash_doubt_ends_once_its_places_have_loaded() {
    let scratch = Scratch::new();
    let ledger = scratch.configured(HOLDING);
    let id = ledger.reserve(1).start;
    let at_one = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &at_one);
    view(&*ledger, 2, Pass::Save, 1, &at_one);
    ledger.flush(Flush::Save);
    let crashed = scratch.crash(ledger);

    let after = crashed.configured(HOLDING);
    view(&*after, 3, Pass::Load, 1, &at_one);
    after.flush(Flush::Shutdown);
    drop(after);
    assert!(!crashed.storage().join("post_crash.bin").exists());
}

/// The chunk and chest of the crash-state tests: three diamonds sealed, nineteen at a later load.
fn crash_chunk() -> (Config, impl Fn(&dyn Sink, u64, Pass, u32)) {
    let config = Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        ..Config::default()
    };
    let place = Place::Chunk {
        dim: 0,
        cx: 31,
        cz: 9,
    };
    let chest = Location::Block {
        dim: 0,
        pos: [500, 64, 150],
        slot: 0,
    };
    let census = move |sink: &dyn Sink, tick, pass, count| {
        sink.census(&Census {
            tick,
            pass,
            place,
            held: &[diamond(count, chest)],
        })
    };
    (config, census)
}

/// A crash with the chunk sealed, then a first start after it that never loads the chunk and stops
/// cleanly: the chunk stays in doubt in `post_crash.bin`. `before_stop` runs before that stop.
fn crash_then_clean_stop(scratch: &Scratch, before_stop: impl FnOnce()) {
    let (config, census) = crash_chunk();
    let open = || crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    let ledger = open();
    census(&ledger, 1, Pass::Load, 3);
    census(&ledger, 2, Pass::Save, 3);
    census(&ledger, 3, Pass::Unload, 3);
    drop(ledger);
    let after = open();
    before_stop();
    after.flush(Flush::Shutdown);
    drop(after);
    assert!(scratch.storage().join("post_crash.bin").exists());
}

/// The chunk's next load after a start: whether its inflation is tagged as the crash's.
fn inflation_after_start(scratch: &Scratch, tick: u64) -> bool {
    let (config, census) = crash_chunk();
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    census(&ledger, tick, Pass::Load, 19);
    let alert = assert_alert(&ledger, 0, AlertKind::CountInflation);
    ledger.flush(Flush::Shutdown);
    alert.post_crash
}

/// Two stores whose snapshots and logs have the same lengths and are both valid (each frame ends
/// in its CRC) still bind apart: a crash state written with one is dropped with the other's files
/// in its place.
#[test]
fn a_crash_state_is_dropped_with_another_store_of_the_same_lengths() {
    let made = |count| {
        let scratch = Scratch::new();
        let (config, census) = crash_chunk();
        let open = || crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
        let ledger = open();
        census(&ledger, 1, Pass::Load, count);
        census(&ledger, 2, Pass::Save, count);
        census(&ledger, 3, Pass::Unload, count);
        drop(ledger);
        let after = open();
        after.flush(Flush::Shutdown);
        drop(after);
        assert!(scratch.storage().join("post_crash.bin").exists());
        scratch
    };
    let (ours, other) = (made(3), made(4));
    // The snapshots differ; after a clean shutdown each log is its header alone.
    for name in ["snapshot.bin", "wal.log"] {
        let (a, b) = (
            fs::read(ours.storage().join(name)).unwrap(),
            fs::read(other.storage().join(name)).unwrap(),
        );
        assert_eq!(a.len(), b.len(), "{name}: the same lengths");
        assert!(name != "snapshot.bin" || a != b, "the snapshots differ");
        fs::write(ours.storage().join(name), b).unwrap();
    }
    // Both stores open; the crash state is ours, the files are the other's.
    assert!(!inflation_after_start(&ours, 10));
    assert!(!ours.storage().join("post_crash.bin").exists());
}

/// After a new crash the crash state is kept only while the store continues its save: one from
/// another store doesn't carry its places into the recovery.
#[test]
fn a_dirty_open_drops_a_crash_state_of_another_store() {
    let config = Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        ..Config::default()
    };
    let chest = |cx: i32| Location::Block {
        dim: 0,
        pos: [cx * 16, 64, 150],
        slot: 0,
    };
    let place = |cx| Place::Chunk { dim: 0, cx, cz: 9 };
    let census = |sink: &dyn Sink, tick, pass, cx| {
        sink.census(&Census {
            tick,
            pass,
            place: place(cx),
            held: &[diamond(3, chest(cx))],
        })
    };
    // Ours: a crash, then a clean stop that keeps chunk 31 in doubt.
    let ours = Scratch::new();
    let open =
        |scratch: &Scratch| crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    let ledger = open(&ours);
    census(&ledger, 1, Pass::Load, 31);
    census(&ledger, 2, Pass::Save, 31);
    census(&ledger, 3, Pass::Unload, 31);
    drop(ledger);
    let after = open(&ours);
    after.flush(Flush::Shutdown);
    drop(after);
    // Another store, left after a crash, with only chunk 32: our crash state in its folder.
    let other = Scratch::new();
    let ledger = open(&other);
    census(&ledger, 1, Pass::Load, 32);
    census(&ledger, 2, Pass::Save, 32);
    drop(ledger);
    fs::copy(
        ours.storage().join("post_crash.bin"),
        other.storage().join("post_crash.bin"),
    )
    .unwrap();
    let recovered = open(&other);
    assert_eq!(
        recovered.places_to_restore(),
        1,
        "only the other store's own chunk"
    );
    recovered.flush(Flush::Shutdown);
}

/// The control for `a_dirty_open_drops_a_crash_state_of_another_store`: a new crash keeps this
/// store's crash state, after a checkpoint (each one binds it again) and after a second crash.
#[test]
fn a_dirty_open_keeps_its_own_crash_state() {
    for (case, checkpoint, twice) in [
        ("plain", false, false),
        ("checkpoint", true, false),
        ("twice", false, true),
    ] {
        let config = checkpoint_config();
        let chest = |cx: i32| Location::Block {
            dim: 0,
            pos: [cx * 16, 64, 150],
            slot: 0,
        };
        let census = |sink: &dyn Sink, tick, pass, cx| {
            sink.census(&Census {
                tick,
                pass,
                place: Place::Chunk { dim: 0, cx, cz: 9 },
                held: &[diamond(3, chest(cx))],
            })
        };
        let ours = Scratch::new();
        let open = || crate::ledger::Ledger::open(config.clone(), &ours.world()).unwrap();
        let sidecar = ours.storage().join("post_crash.bin");
        // A crash, then a clean stop that keeps chunk 31 in doubt.
        let ledger = open();
        census(&ledger, 1, Pass::Load, 31);
        census(&ledger, 2, Pass::Save, 31);
        census(&ledger, 3, Pass::Unload, 31);
        drop(ledger);
        let after = open();
        after.flush(Flush::Shutdown);
        drop(after);
        assert!(sidecar.exists());
        // A clean start that plays on, then a new crash.
        let clean = open();
        census(&clean, 4, Pass::Load, 33);
        census(&clean, 5, Pass::Save, 33);
        assert!(drain(&clean).is_empty());
        if checkpoint {
            clean.flush(Flush::Save);
            clean.flush(Flush::Save);
            assert!(drain(&clean).is_empty());
        }
        census(&clean, 6, Pass::Unload, 33);
        drop(clean);
        if twice {
            let again = open();
            census(&again, 7, Pass::Load, 34);
            assert!(drain(&again).is_empty());
            drop(again);
        }
        let recovered = open();
        assert!(sidecar.exists(), "{case}: the crash state was dropped");
        assert!(recovered.places_to_restore() >= 1, "{case}");
        recovered.flush(Flush::Shutdown);
    }
}

fn checkpoint_config() -> Config {
    Config {
        enabled: true,
        track: Track::Valuables,
        log: String::new(),
        checkpoint_mb: 0,
        ..Config::default()
    }
}

/// A kill at any point of a checkpoint's publication (copies of the store as each step leaves
/// it, not a drop, which waits and binds again) leaves a crash state the store continues: a dirty
/// open of each keeps it.
#[test]
fn a_kill_anywhere_in_a_checkpoint_keeps_the_crash_state() {
    let config = checkpoint_config();
    let ours = Scratch::new();
    let open =
        |world: &std::path::Path| crate::ledger::Ledger::open(config.clone(), world).unwrap();
    // A crash, then a clean stop that keeps chunk 31 in doubt.
    let ledger = open(&ours.world());
    census_chunk(&ledger, 1, Pass::Load, 31);
    census_chunk(&ledger, 2, Pass::Save, 31);
    census_chunk(&ledger, 3, Pass::Unload, 31);
    drop(ledger);
    let after = open(&ours.world());
    after.flush(Flush::Shutdown);
    drop(after);
    // A clean start plays on and checkpoints, copied at each step of its publication.
    let clean = open(&ours.world());
    census_chunk(&clean, 4, Pass::Load, 33);
    census_chunk(&clean, 5, Pass::Save, 33);
    assert!(drain(&clean).is_empty());
    fs::write(ours.storage().join("test-kill-points"), b"").unwrap();
    clean.flush(Flush::Save);
    clean.flush(Flush::Save);
    assert!(drain(&clean).is_empty());
    fs::remove_file(ours.storage().join("test-kill-points")).unwrap();
    clean.flush(Flush::Shutdown);
    drop(clean);
    for step in ["start", "sidecar", "snapshot", "archive", "log"] {
        let world = ours.world().join(format!("kill-{step}"));
        if step == "sidecar" && !world.exists() {
            continue; // the old code has no such step
        }
        assert!(world.exists(), "{step}: no copy");
        let recovered = open(&world);
        assert!(
            world.join("horizon-antidupe/post_crash.bin").exists(),
            "{step}: a kill here drops the crash state"
        );
        assert!(recovered.places_to_restore() >= 1, "{step}");
        drop(recovered);
    }
}

/// A crash, then a clean stop that keeps chunk 31 in doubt, with a place only the crash state
/// names (the ledger knows chunk 31 itself): whether a later open kept the crash state shows in
/// that place alone.
fn crash_state_with_a_place_of_its_own(config: &Config) -> (Scratch, crate::ledger::PlaceKey) {
    let scratch = Scratch::new();
    let open = || crate::ledger::Ledger::open(config.clone(), &scratch.world()).unwrap();
    let ledger = open();
    census_chunk(&ledger, 1, Pass::Load, 31);
    census_chunk(&ledger, 2, Pass::Save, 31);
    census_chunk(&ledger, 3, Pass::Unload, 31);
    drop(ledger);
    let after = open();
    after.flush(Flush::Shutdown);
    drop(after);
    let own = crate::ledger::PlaceKey::Chunk(0, 99, 99);
    let mut doubt = crate::wal::read_crash_doubt(&scratch.storage())
        .unwrap()
        .unwrap();
    doubt.places.insert(own.clone());
    crate::wal::craft_crash_doubt(&scratch.storage(), &doubt).unwrap();
    (scratch, own)
}

fn census_chunk(sink: &dyn Sink, tick: u64, pass: Pass, cx: i32) {
    sink.census(&Census {
        tick,
        pass,
        place: Place::Chunk { dim: 0, cx, cz: 9 },
        held: &[diamond(
            3,
            Location::Block {
                dim: 0,
                pos: [cx * 16, 64, 150],
                slot: 0,
            },
        )],
    })
}

fn wait_for(path: &std::path::Path, limit: Duration) -> bool {
    let start = Instant::now();
    while !path.exists() {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// Another thread binds the crash state while a checkpoint publishes: a kill after the new
/// snapshot still finds a crash state that names it. The steps are ordered by the store's pause
/// hooks: the checkpoint holds after its crash state, the binder (in rc9, the tick thread after
/// the previous checkpoint landed) holds before it writes.
#[test]
fn a_rebind_during_a_checkpoint_never_replaces_its_crash_state() {
    let config = checkpoint_config();
    let (ours, own) = crash_state_with_a_place_of_its_own(&config);
    let store = ours.storage();
    let open =
        |world: &std::path::Path| crate::ledger::Ledger::open(config.clone(), world).unwrap();
    let clean = open(&ours.world());
    assert!(clean.restores(&own));
    census_chunk(&clean, 4, Pass::Load, 33);
    census_chunk(&clean, 5, Pass::Save, 33);
    assert!(drain(&clean).is_empty());
    // A first checkpoint, held at its end until the hooks for the next are set.
    fs::write(store.join("test-pause-log"), b"").unwrap();
    clean.flush(Flush::Save);
    let first = wait_for(&store.join("paused-log"), Duration::from_secs(10));
    for name in [
        "test-kill-points",
        "test-pause-sidecar",
        "test-pause-rebind",
    ] {
        fs::write(store.join(name), b"").unwrap();
    }
    fs::remove_file(store.join("test-pause-log")).unwrap();
    let (mut held, mut rebound) = (false, false);
    let (mut sent, mut early, mut bound) = (false, true, None);
    std::thread::scope(|scope| {
        let (done, finished) = std::sync::mpsc::channel();
        let clean = &clean;
        scope.spawn(move || {
            clean.flush(Flush::Save);
            let _ = done.send(());
        });
        held = wait_for(&store.join("paused-sidecar"), Duration::from_secs(10));
        rebound = wait_for(&store.join("paused-rebind"), Duration::from_secs(2));
        let _ = fs::remove_file(store.join("test-pause-rebind"));
        let _ = finished.recv_timeout(Duration::from_secs(10));
        // A bind asked for now, its request queued while the checkpoint is held: it is answered
        // only after the checkpoint published, and never replaces its crash state.
        fs::write(store.join("test-pause-bind-sent"), b"").unwrap();
        let (answer, answered) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let _ = answer.send(clean.ask_rebind());
        });
        sent = wait_for(&store.join("paused-bind-sent"), Duration::from_secs(10));
        let _ = fs::remove_file(store.join("test-pause-bind-sent"));
        early = answered.try_recv().is_ok();
        let _ = fs::remove_file(store.join("test-pause-sidecar"));
        bound = answered
            .recv_timeout(Duration::from_secs(10))
            .ok()
            .map(|r| r.is_ok());
    });
    let logged = wait_for(&ours.world().join("kill-log"), Duration::from_secs(10));
    fs::remove_file(store.join("test-kill-points")).unwrap();
    clean.flush(Flush::Shutdown);
    drop(clean);
    assert!(first && held && logged, "hooks: {first} {held} {logged}");
    assert!(sent, "the bind wasn't asked for during the checkpoint");
    assert!(!early, "a bind was answered while the checkpoint was held");
    assert_eq!(bound, Some(true), "the bind failed");
    eprintln!("a rebind ran during the checkpoint: {rebound}");
    for step in ["sidecar", "snapshot", "log"] {
        let recovered = open(&ours.world().join(format!("kill-{step}")));
        assert!(
            recovered.restores(&own),
            "{step}: a kill here lost the crash state's own place"
        );
        drop(recovered);
    }
}

/// A checkpoint whose crash state can't be written keeps the old snapshot and log, and the next
/// checkpoint tries again.
#[test]
fn a_checkpoint_that_cannot_keep_its_crash_state_waits() {
    let config = checkpoint_config();
    let (ours, own) = crash_state_with_a_place_of_its_own(&config);
    let store = ours.storage();
    let clean = crate::ledger::Ledger::open(config.clone(), &ours.world()).unwrap();
    census_chunk(&clean, 4, Pass::Load, 33);
    census_chunk(&clean, 5, Pass::Save, 33);
    let before = fs::read(store.join("snapshot.bin")).unwrap();
    // The crash state's temporary file can't be made.
    fs::create_dir_all(store.join("post_crash.bin.tmp").join("x")).unwrap();
    clean.flush(Flush::Save);
    clean.flush(Flush::Save);
    let kept = fs::read(store.join("snapshot.bin")).unwrap() == before;
    fs::remove_dir_all(store.join("post_crash.bin.tmp")).unwrap();
    clean.flush(Flush::Save);
    clean.flush(Flush::Save);
    let later = fs::read(store.join("snapshot.bin")).unwrap() != before;
    clean.flush(Flush::Shutdown);
    drop(clean);
    assert!(kept, "the snapshot was published without its crash state");
    assert!(later, "the next checkpoint didn't try again");
    let after = crate::ledger::Ledger::open(config, &ours.world()).unwrap();
    assert!(after.restores(&own));
    drop(after);
}

/// A crash that tears the log's marker, then two opens in a row that end before they bind the
/// crash state again: both keep its place. A dirty open bound the crash state to a log with play
/// in it; the first open after the tear truncates the log and writes the snapshot's marker anew,
/// and the second finds that marker, shorter than the log the crash state names.
#[test]
fn a_torn_log_marker_keeps_the_crash_state_across_two_interrupted_opens() {
    let (config, _) = crash_chunk();
    let (ours, own) = crash_state_with_a_place_of_its_own(&config);
    let open =
        |world: &std::path::Path| crate::ledger::Ledger::open(config.clone(), world).unwrap();
    let clean = open(&ours.world());
    assert!(clean.restores(&own));
    census_chunk(&clean, 4, Pass::Load, 33);
    census_chunk(&clean, 5, Pass::Save, 33);
    clean.flush(Flush::Save);
    let played = Scratch::from_store(&ours.storage());
    clean.flush(Flush::Shutdown);
    drop(clean);
    let dirty = open(&played.world());
    assert!(dirty.restores(&own));
    let crashed = Scratch::from_store(&played.storage());
    drop(dirty);
    let named = crate::wal::read_crash_doubt(&crashed.storage())
        .unwrap()
        .unwrap();
    let named = named.bindings[0].0[1].unwrap().0;
    assert!(
        named > 64,
        "the crash state names a log of {named} bytes, no play in it"
    );
    let log = crashed.storage().join("wal.log");
    fs::OpenOptions::new()
        .write(true)
        .open(&log)
        .unwrap()
        .set_len(3)
        .unwrap();
    fs::write(crashed.storage().join("test-kill-points"), b"").unwrap();
    let first = open(&crashed.world());
    assert!(
        first.restores(&own),
        "the first open lost the crash state's own place"
    );
    drop(first);
    let interrupted = crashed.world().join("kill-open");
    assert!(interrupted.join("horizon-antidupe/post_crash.bin").exists());
    let second = open(&interrupted);
    assert!(
        second.restores(&own),
        "the second open lost the crash state's own place"
    );
    drop(second);
}

/// A crash state rc8 wrote (version 3: one binding, no count) is kept across the upgrade: the
/// open binds it anew in version 4, and the chunk's next load is still tagged as the crash's.
#[test]
fn an_rc8_crash_state_is_kept_and_written_anew() {
    let scratch = Scratch::new();
    crash_then_clean_stop(&scratch, || {});
    let file = scratch.storage().join("post_crash.bin");
    let bytes = fs::read(&file).unwrap();
    let body = &bytes[..bytes.len() - 4];
    assert_eq!(
        (body[0], body[9]),
        (4, 1),
        "a version 4 file with one binding"
    );
    let mut old = vec![3];
    old.extend_from_slice(&body[1..9]);
    old.extend_from_slice(&body[10..]);
    old.extend_from_slice(&crc32fast::hash(&old).to_le_bytes());
    fs::write(&file, old).unwrap();
    let (config, _) = crash_chunk();
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    let version = fs::read(&file)
        .ok()
        .and_then(|bytes| bytes.first().copied());
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    assert_eq!(version, Some(4), "the open didn't keep the rc8 crash state");
    assert!(inflation_after_start(&scratch, 10));
}

/// A checkpoint put off while the ledger's enqueue had degraded the writer (records refused,
/// in no log) keeps it degraded until a checkpoint lands.
#[test]
fn a_checkpoint_put_off_keeps_a_degraded_writer_degraded() {
    let config = checkpoint_config();
    let (ours, _) = crash_state_with_a_place_of_its_own(&config);
    let store = ours.storage();
    let clean = crate::ledger::Ledger::open(config, &ours.world()).unwrap();
    census_chunk(&clean, 4, Pass::Load, 33);
    clean.degrade_writer();
    fs::create_dir_all(store.join("post_crash.bin.tmp").join("x")).unwrap();
    clean.flush(Flush::Save);
    // Queued behind the checkpoint: answered once it was put off.
    let _ = clean.ask_rebind();
    let kept = clean.writer_degraded();
    fs::remove_dir_all(store.join("post_crash.bin.tmp")).unwrap();
    clean.flush(Flush::Save);
    let _ = clean.ask_rebind();
    let recovered = !clean.writer_degraded();
    clean.flush(Flush::Shutdown);
    drop(clean);
    assert!(kept, "a put-off checkpoint cleared the degraded writer");
    assert!(recovered, "the next checkpoint didn't recover the writer");
}

/// A checkpoint the ledger's enqueue needed (records refused, in no log) is put off with a batch
/// queued behind it: the log reopens as it was before the refusal, nothing written after the gap.
#[test]
fn a_put_off_checkpoint_writes_nothing_after_the_records_it_needed() {
    let config = checkpoint_config();
    let (ours, _) = crash_state_with_a_place_of_its_own(&config);
    let store = ours.storage();
    let clean = crate::ledger::Ledger::open(config, &ours.world()).unwrap();
    census_chunk(&clean, 4, Pass::Load, 33);
    census_chunk(&clean, 5, Pass::Save, 33);
    clean.ask_rebind().unwrap();
    let before = fs::read(store.join("wal.log")).unwrap();
    // Records refused, then a checkpoint that can't keep its crash state, held at its start.
    clean.degrade_writer();
    fs::create_dir_all(store.join("post_crash.bin.tmp").join("x")).unwrap();
    fs::write(store.join("test-pause-start"), b"").unwrap();
    clean.flush(Flush::Save);
    let held = wait_for(&store.join("paused-start"), Duration::from_secs(10));
    // Batches queued behind it: ticks 6 and 7, shipped as the next tick comes.
    census_chunk(&clean, 6, Pass::Load, 35);
    census_chunk(&clean, 7, Pass::Save, 35);
    census_chunk(&clean, 8, Pass::Unload, 35);
    fs::remove_file(store.join("test-pause-start")).unwrap();
    // Answered after the batch was taken.
    let _ = clean.ask_rebind();
    let crashed = Scratch::from_store(&store);
    fs::remove_dir_all(store.join("post_crash.bin.tmp")).unwrap();
    clean.flush(Flush::Shutdown);
    drop(clean);
    assert!(held, "the checkpoint wasn't held");
    let _ = fs::remove_dir_all(crashed.storage().join("post_crash.bin.tmp"));
    let after = fs::read(crashed.storage().join("wal.log")).unwrap();
    let (_, _, _, post_crash) =
        crate::wal::open(&crashed.storage(), 0, Duration::from_secs(1)).unwrap();
    assert!(post_crash);
    assert_eq!(
        after.len(),
        before.len(),
        "the writer wrote after the records the degradation refused"
    );
    assert!(after == before);
}

/// A checkpoint after a failed sync of the old log publishes, and a power loss takes the unsynced
/// tail of that log back: a dirty open of the store at each step keeps the crash state's own
/// place, its old log named by its marker.
#[test]
fn a_checkpoint_after_a_failed_log_sync_keeps_the_crash_state_through_a_power_loss() {
    let config = checkpoint_config();
    let (ours, own) = crash_state_with_a_place_of_its_own(&config);
    let store = ours.storage();
    let open =
        |world: &std::path::Path| crate::ledger::Ledger::open(config.clone(), world).unwrap();
    let clean = open(&ours.world());
    census_chunk(&clean, 4, Pass::Load, 34);
    census_chunk(&clean, 5, Pass::Save, 34);
    census_chunk(&clean, 6, Pass::Unload, 34);
    clean.ask_rebind().unwrap();
    // What a sync confirmed: a log with records after its marker (18 bytes), which the marker
    // rule alone doesn't accept.
    let synced = fs::metadata(store.join("wal.log")).unwrap().len();
    assert!(synced > 18, "{synced}");
    // From here, the log's syncs fail: the records reach the file, unconfirmed.
    fs::write(store.join("test-fail-sync"), b"").unwrap();
    census_chunk(&clean, 7, Pass::Load, 33);
    census_chunk(&clean, 8, Pass::Save, 33);
    census_chunk(&clean, 9, Pass::Unload, 33);
    fs::write(store.join("test-kill-points"), b"").unwrap();
    clean.flush(Flush::Save);
    let _ = clean.ask_rebind();
    fs::remove_file(store.join("test-kill-points")).unwrap();
    fs::remove_file(store.join("test-fail-sync")).unwrap();
    clean.flush(Flush::Shutdown);
    drop(clean);
    for step in ["sidecar", "snapshot"] {
        let world = ours.world().join(format!("kill-{step}"));
        assert!(world.exists(), "{step}: no copy");
        let log = world.join("horizon-antidupe/wal.log");
        let written = fs::metadata(&log).unwrap().len();
        assert!(written > synced, "{step}: nothing unsynced to lose");
        // The power loss: the old log as far as a sync confirmed it.
        fs::OpenOptions::new()
            .write(true)
            .open(&log)
            .unwrap()
            .set_len(synced)
            .unwrap();
        let recovered = open(&world);
        assert!(
            recovered.restores(&own),
            "{step}: a power loss here lost the crash state's own place"
        );
        drop(recovered);
    }
}

/// A store that never wrote a snapshot, killed with only its log's marker, and a crash state from
/// another store whose binding names no snapshot either: the dirty open drops it.
#[test]
fn a_crash_state_without_a_snapshot_isnt_carried_by_the_marker_rule() {
    let (config, _) = crash_chunk();
    let fresh = Scratch::new();
    let ledger = crate::ledger::Ledger::open(config.clone(), &fresh.world()).unwrap();
    let crashed = Scratch::from_store(&fresh.storage());
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let store = crashed.storage();
    assert!(!store.join("snapshot.bin").exists());
    let own = crate::ledger::PlaceKey::Chunk(0, 99, 99);
    let doubt = crate::wal::CrashDoubt {
        bound: 1,
        bindings: vec![crate::wal::Binding([None, Some((4096, [7; 32])), None])],
        places: HashSet::from([own.clone()]),
    };
    crate::wal::craft_crash_doubt(&store, &doubt).unwrap();
    let opened = crate::ledger::Ledger::open(config, &crashed.world()).unwrap();
    let carried = opened.restores(&own);
    drop(opened);
    assert!(!carried, "another store's crash state was carried");
}

/// The control: the crash state of the save the store is at is kept across a clean start.
#[test]
fn a_crash_state_of_this_save_is_kept() {
    let scratch = Scratch::new();
    crash_then_clean_stop(&scratch, || {});
    assert!(inflation_after_start(&scratch, 10));
}

/// The world ran on an engine without anti-dupe since the crash state was written (an S2
/// rollback): that engine rewrote level.dat and ignored the store. The state is dropped and the
/// rollback's own changes are not tagged as the old crash's.
#[test]
fn a_crash_state_is_dropped_after_the_world_ran_without_anti_dupe() {
    let scratch = Scratch::new();
    let level = scratch.world().join("level.dat");
    crash_then_clean_stop(&scratch, || fs::write(&level, b"saved by S3").unwrap());
    fs::write(&level, b"saved by S2 since").unwrap();
    assert!(!inflation_after_start(&scratch, 10));
    assert!(!scratch.storage().join("post_crash.bin").exists());
}

/// A crash state restored apart from its store (a backup's, put back over a later save) belongs
/// to another save: it is dropped.
#[test]
fn a_crash_state_restored_apart_from_its_store_is_dropped() {
    let scratch = Scratch::new();
    crash_then_clean_stop(&scratch, || {});
    let file = scratch.storage().join("post_crash.bin");
    let old = fs::read(&file).unwrap();
    // A later clean run saves another place and keeps the chunk in doubt in a new crash state.
    let (config, _) = crash_chunk();
    let later = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    later.census(&Census {
        tick: 20,
        pass: Pass::Save,
        place: Place::Chunk {
            dim: 0,
            cx: -2,
            cz: 4,
        },
        held: &[diamond(
            5,
            Location::Block {
                dim: 0,
                pos: [-30, 64, 70],
                slot: 0,
            },
        )],
    });
    later.flush(Flush::Shutdown);
    drop(later);
    assert_ne!(fs::read(&file).unwrap(), old, "the later run wrote its own");
    fs::write(&file, &old).unwrap();
    assert!(!inflation_after_start(&scratch, 30));
    assert!(!file.exists());
}

/// A crash state that can't be read on a ledger that was shut down clean is dropped with a
/// warning: the start is not taken as after a crash.
#[test]
fn an_unreadable_crash_state_on_a_clean_ledger_is_dropped() {
    let scratch = Scratch::new();
    let (config, census) = crash_chunk();
    let ledger = crate::ledger::Ledger::open(config, &scratch.world()).unwrap();
    census(&ledger, 1, Pass::Load, 3);
    census(&ledger, 2, Pass::Save, 3);
    census(&ledger, 3, Pass::Unload, 3);
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let file = scratch.storage().join("post_crash.bin");
    fs::write(&file, b"not a crash state").unwrap();
    assert!(!inflation_after_start(&scratch, 10));
    assert!(!file.exists());
}
