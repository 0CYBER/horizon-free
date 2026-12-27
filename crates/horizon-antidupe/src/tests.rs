use super::*;
use crate::{
    ledger::{ActiveEntry, Ledger, LocationKey, PlaceKey},
    wal::{self, RecordKind},
};
use horizon_core::provenance::{
    Actor, Alert, AlertKind, Cause, Census, Flush, Held, Location, Origin, Pass, Place, Sink,
    StackId, Transaction, Verdict,
};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const ENABLED: &str = "[antidupe]\nenabled = true\nlog = \"\"";
const SURVIVAL: Actor = Actor::Player {
    uuid: 1,
    creative: false,
    op: 0,
};
const CREATIVE: Actor = Actor::Player {
    uuid: 1,
    creative: true,
    op: 2,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "horizon-antidupe-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create scratch folder: {err}"),
            }
        }
    }

    fn from_store(from: &std::path::Path) -> Self {
        let snapshot = Self::new();
        copy_store(from, &snapshot.storage());
        snapshot
    }

    fn world(&self) -> PathBuf {
        self.0.join("world")
    }

    fn storage(&self) -> PathBuf {
        self.world().join("horizon-antidupe")
    }

    fn ledger(&self) -> Arc<dyn Sink> {
        self.configured(ENABLED)
    }

    fn configured(&self, config: &str) -> Arc<dyn Sink> {
        match load_from_server_toml(config, &self.world()) {
            Loaded::Active(ledger) => ledger,
            Loaded::Error(err) => panic!("{err}"),
            _ => panic!("expected active ledger"),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn drain(sink: &dyn Sink) -> Vec<Alert> {
    let mut alerts = Vec::new();
    sink.alerts(&mut alerts);
    alerts
}

fn slot(player: u128, slot: u16) -> Location {
    Location::PlayerSlot { player, slot }
}

fn totem(id: u64, at: Location) -> Held {
    Held {
        at,
        id: StackId::from_raw(id),
        item: "minecraft:totem_of_undying".into(),
        count: 1,
        max: 1,
        origin: Origin::Kept,
    }
}

fn at(held: &Held, loc: Location) -> Held {
    Held {
        at: loc,
        ..held.clone()
    }
}

fn view(sink: &dyn Sink, tick: u64, pass: Pass, player: u128, held: &[Held]) {
    sink.census(&Census {
        tick,
        pass,
        place: Place::Player(player),
        held,
    });
}

fn transaction<'a>(tick: u64, before: &'a [Held], after: &'a [Held]) -> Transaction<'a> {
    Transaction::new(tick, SURVIVAL, Cause::Click { menu: 2, mode: 0 })
        .closed(true)
        .before(before)
        .after(after)
}

fn assert_alert(sink: &dyn Sink, id: u64, expected: AlertKind) -> Alert {
    let alerts = drain(sink);
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    let alert = alerts.into_iter().next().unwrap();
    assert_eq!(
        std::mem::discriminant(&alert.kind),
        std::mem::discriminant(&expected)
    );
    assert_eq!(alert.id.raw(), id);
    alert
}

#[test]
fn a_chunk_written_before_player_file_is_left_unsealed_until_the_next_load() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let player = totem(id, slot(1, 0));
    let campfire = Held {
        at: Location::Block {
            dim: 0,
            pos: [8, 64, 8],
            slot: 0,
        },
        ..player.clone()
    };
    let census = |sink: &dyn Sink, tick, pass, place, held: &[Held]| {
        sink.census(&Census {
            tick,
            pass,
            place,
            held,
        });
    };
    census(
        &*ledger,
        1,
        Pass::Load,
        Place::Player(1),
        std::slice::from_ref(&player),
    );
    census(&*ledger, 2, Pass::Save, Place::Player(1), &[player]);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

    // The chunk bytes can already contain the campfire item, but its save seal must wait for the
    // player file. The restart therefore treats the chunk load as an unconfirmed second home.
    let after = crashed.ledger();
    census(
        &*after,
        3,
        Pass::Load,
        Place::Chunk {
            dim: 0,
            cx: 0,
            cz: 0,
        },
        &[campfire],
    );
    assert_alert(&*after, id, AlertKind::LocationCollision);
}

#[test]
fn config_validation_and_disabled_loader_do_not_touch_disk() {
    let scratch = Scratch::new();
    assert_eq!(
        parse_section("[server]\nport = 25565").unwrap(),
        Config::default()
    );
    for disabled in ["", "[antidupe]\nenabled = false"] {
        assert!(matches!(
            load_from_server_toml(disabled, &scratch.world()),
            Loaded::Disabled
        ));
    }
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    for (section, message) in [
        ("mode = \"enforce\"", "use \"alert\""),
        ("instance = 4096", "0 to 4095"),
        ("alert_level = 5", "0 to 4"),
        ("unknown = true", "unknown field"),
        ("flush_ms = 0", "above zero"),
        ("log = \"../outside.log\"", "inside the server folder"),
    ] {
        let loaded = load_from_server_toml(
            &format!("[antidupe]\nenabled = true\n{section}"),
            &scratch.world(),
        );
        assert!(matches!(loaded, Loaded::Error(err) if err.contains(message)));
    }
    for level in [0, 4] {
        let parsed = parse_section(&format!(
            "[antidupe]\nenabled = true\nalert_level = {level}"
        ))
        .unwrap();
        assert_eq!(parsed.alert_level, level);
    }
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn disabled_notifications_still_log_single_line_anomalies() {
    let scratch = Scratch::new();
    let Loaded::Active(sink) = load_from_server_toml(
        "[antidupe]\nenabled = true\nalerts = false\ntrack = \"all\"",
        &scratch.world(),
    ) else {
        panic!("enable ledger")
    };
    assert!(sink.policy().track_stackables);
    let item = Held {
        count: 2,
        item: "malformed\nname".into(),
        ..totem(0, slot(1, 0))
    };
    view(&*sink, 1, Pass::Load, 1, &[item]);
    assert!(drain(&*sink).is_empty());
    let log = fs::read_to_string(scratch.0.join("logs/antidupe.log")).unwrap();
    assert_eq!(log.lines().count(), 1);
    assert!(log.contains("CountInflation"));
}

#[test]
fn resurrected_terminal_and_compacted_ids_alert() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let item = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &item);
    assert_eq!(
        ledger.transaction(&transaction(2, &item, &[])),
        Verdict::Allow
    );
    view(&*ledger, 3, Pass::Load, 1, &item);
    assert!(
        assert_alert(&*ledger, id, AlertKind::Resurrection)
            .detail
            .contains("terminal")
    );
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    let ledger = scratch.ledger();
    view(&*ledger, 4, Pass::Load, 1, &item);
    let alert = assert_alert(&*ledger, id, AlertKind::Resurrection);
    assert!(alert.detail.contains("unknown"));
    assert!(!alert.post_crash);
}

/// A stack pre-generated before the ledger knew it is re-censused at every sweep: in alert
/// mode the same unknown ID at the same home alerts once, not at every tick. At another
/// home it is a new finding and alerts again.
#[test]
fn an_unknown_id_at_the_same_home_alerts_once_in_alert_mode() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let item = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &item);
    assert_eq!(
        ledger.transaction(&transaction(2, &item, &[])),
        Verdict::Allow
    );
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    // The checkpoint compacted the ended ID: it is now only previously observed.
    let ledger = scratch.ledger();
    view(&*ledger, 3, Pass::Load, 1, &item);
    let alert = assert_alert(&*ledger, id, AlertKind::Resurrection);
    assert!(alert.detail.contains("unknown"), "{alert:?}");
    assert!(!alert.post_crash);
    for (tick, pass) in [(4, Pass::Load), (5, Pass::Save), (6, Pass::Load)] {
        view(&*ledger, tick, pass, 1, &item);
        assert!(drain(&*ledger).is_empty(), "tick {tick} re-alerted");
    }
    view(&*ledger, 7, Pass::Load, 2, &[totem(id, slot(2, 0))]);
    let alert = assert_alert(&*ledger, id, AlertKind::Resurrection);
    assert!(alert.detail.contains("unknown"), "{alert:?}");
}

#[test]
fn live_at_names_only_the_home_of_a_live_id() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let stack = StackId::from_raw(id);
    let item = [totem(id, slot(1, 0))];
    assert!(!ledger.live_at(stack, slot(1, 0)));
    view(&*ledger, 1, Pass::Load, 1, &item);
    assert!(ledger.live_at(stack, slot(1, 0)));
    assert!(!ledger.live_at(stack, slot(1, 1)));
    assert!(!ledger.live_at(stack, slot(2, 0)));
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    let ledger = scratch.ledger();
    assert!(ledger.live_at(stack, slot(1, 0)));
    assert_eq!(
        ledger.transaction(&transaction(2, &item, &[])),
        Verdict::Allow
    );
    assert!(!ledger.live_at(stack, slot(1, 0)));
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    assert!(!scratch.ledger().live_at(stack, slot(1, 0)));
}

#[test]
fn destruction_can_be_the_first_observation_of_a_reserved_stack() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let item = [totem(id, slot(1, 0))];
    let t = transaction(1, &item, &[]).closed(false).destroyed(&item);
    assert_eq!(ledger.transaction(&t), Verdict::Allow);
    view(&*ledger, 2, Pass::Load, 1, &item);
    assert!(
        assert_alert(&*ledger, id, AlertKind::Resurrection)
            .detail
            .contains("terminal")
    );
}

#[test]
fn stale_place_reload_resurrects_id_that_left_before_save() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    let moved = [at(&original[0], slot(2, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    assert_eq!(
        ledger.transaction(&transaction(2, &original, &moved)),
        Verdict::Allow
    );
    view(&*ledger, 3, Pass::Save, 1, &[]);
    view(&*ledger, 4, Pass::Unload, 1, &[]);
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    let ledger = scratch.ledger();
    view(&*ledger, 5, Pass::Load, 1, &original);
    assert_alert(&*ledger, id, AlertKind::Resurrection);
}

#[test]
fn collision_within_view_is_immediate_and_idempotent() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    let both = [original[0].clone(), at(&original[0], slot(1, 1))];
    let t = transaction(2, &original, &both).closed(false);
    assert_eq!(ledger.transaction(&t), Verdict::Flag);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
    assert_eq!(ledger.transaction(&t), Verdict::Allow);
    assert!(drain(&*ledger).is_empty());

    view(&*ledger, 3, Pass::Load, 1, &both);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
    view(&*ledger, 3, Pass::Load, 1, &both);
    assert!(drain(&*ledger).is_empty());
}

#[test]
fn saved_home_is_an_immediate_cross_place_collision() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Save, 1, &original);
    view(&*ledger, 2, Pass::Unload, 1, &[]);
    view(&*ledger, 3, Pass::Load, 2, &[at(&original[0], slot(2, 0))]);
    assert_alert(&*ledger, id, AlertKind::LocationCollision);
}

#[test]
fn loaded_home_resolves_pending_on_its_next_census() {
    for confirm in [false, true] {
        let scratch = Scratch::new();
        let ledger = scratch.ledger();
        let id = ledger.reserve(1).start;
        let original = [totem(id, slot(1, 0))];
        let moved = [at(&original[0], slot(2, 0))];
        view(&*ledger, 1, Pass::Save, 1, &original);
        view(&*ledger, 2, Pass::Load, 1, &original);
        view(&*ledger, 3, Pass::Load, 2, &moved);
        view(&*ledger, 3, Pass::Load, 2, &moved);
        assert!(drain(&*ledger).is_empty());
        let home = if confirm { &original[..] } else { &[] };
        view(&*ledger, 4, Pass::Load, 1, home);
        if confirm {
            assert_alert(&*ledger, id, AlertKind::LocationCollision);
        } else {
            view(&*ledger, 5, Pass::Save, 2, &moved);
            view(&*ledger, 5, Pass::Unload, 2, &moved);
            assert!(drain(&*ledger).is_empty());
            view(&*ledger, 6, Pass::Load, 3, &[at(&original[0], slot(3, 0))]);
            let alert = assert_alert(&*ledger, id, AlertKind::LocationCollision);
            assert!(alert.detail.contains("PlayerSlot(2, 0)"));
        }
    }
}

#[test]
fn intentional_copy_uses_fresh_id_and_survival_copy_alerts() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    for (tick, actor) in [
        SURVIVAL,
        CREATIVE,
        Actor::Server,
        Actor::Command { by: Some(1) },
    ]
    .into_iter()
    .enumerate()
    {
        let tick = tick as u64 + 2;
        let child = ledger.reserve(1).start;
        let after = [
            original[0].clone(),
            Held {
                origin: Origin::CopyOf(original[0].id),
                ..totem(child, slot(1, tick as u16))
            },
        ];
        let t = {
            let mut t = transaction(tick, &original, &after).closed(false);
            t.actor = actor;
            t
        };
        if matches!(
            actor,
            Actor::Player {
                creative: false,
                ..
            }
        ) {
            assert_eq!(ledger.transaction(&t), Verdict::Flag);
            assert_alert(&*ledger, id, AlertKind::LocationCollision);
        } else {
            assert_eq!(ledger.transaction(&t), Verdict::Allow);
        }
        assert_eq!(ledger.transaction(&t), Verdict::Allow);
    }
    assert!(drain(&*ledger).is_empty());
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let (state, _, _, _) = wal::open(&scratch.storage(), 0, Duration::from_secs(1)).unwrap();
    assert_eq!(state.active.len(), 5);
    assert_eq!(
        state
            .active
            .values()
            .filter(|entry| entry.parent == id)
            .count(),
        4
    );
}

#[test]
fn overstack_and_closed_count_inflation_include_untracked_items() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    assert!(!ledger.policy().track_stackables);
    let overstacked = Held {
        count: 2,
        ..totem(0, slot(1, 0))
    };
    view(
        &*ledger,
        1,
        Pass::Load,
        1,
        std::slice::from_ref(&overstacked),
    );
    assert_alert(&*ledger, 0, AlertKind::CountInflation);
    assert_eq!(
        ledger.transaction(&transaction(2, &[], &[overstacked]).closed(false)),
        Verdict::Flag
    );
    assert_alert(&*ledger, 0, AlertKind::CountInflation);

    let before = [Held {
        item: "minecraft:diamond".into(),
        count: 10,
        max: 64,
        ..totem(0, slot(1, 0))
    }];
    let after = [
        Held {
            count: 7,
            ..before[0].clone()
        },
        Held {
            count: 5,
            ..at(&before[0], slot(1, 1))
        },
    ];
    let t = transaction(3, &before, &after);
    assert_eq!(ledger.transaction(&t), Verdict::Flag);
    let alert = assert_alert(&*ledger, 0, AlertKind::CountInflation);
    assert_eq!(&*alert.item, "minecraft:diamond");
    assert_eq!(ledger.transaction(&t), Verdict::Allow);
    assert_eq!(
        ledger.transaction(&{
            let mut t = t;
            t.tick = 4;
            t.actor = CREATIVE;
            t
        }),
        Verdict::Allow
    );
    assert!(drain(&*ledger).is_empty());
}

#[test]
fn nested_locations_hash_the_raw_parent_id() {
    let id = |seq| Location::Nested {
        within: StackId::new(0, seq),
        index: 0,
    };
    let keys: HashSet<_> = [id(1), id(2)].map(LocationKey::from_location).into();
    assert_eq!(keys.len(), 2);
}

#[test]
fn clean_lifecycle_moves_through_save_unload_drop_and_pickup() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let minted = [Held {
        origin: Origin::Fresh,
        ..totem(id, slot(1, 0))
    }];
    let moved = [totem(id, slot(1, 1))];
    assert_eq!(
        ledger.transaction(&{
            let mut t = transaction(1, &[], &minted);
            t.actor = Actor::Server;
            t
        }),
        Verdict::Allow
    );
    assert_eq!(
        ledger.transaction(&transaction(2, &minted, &moved)),
        Verdict::Allow
    );
    view(&*ledger, 3, Pass::Save, 1, &moved);
    ledger.flush(Flush::Save);
    view(&*ledger, 4, Pass::Unload, 1, &moved);
    view(&*ledger, 5, Pass::Load, 1, &moved);

    let drop = [at(&moved[0], Location::Entity { uuid: 99, slot: 0 })];
    assert_eq!(
        ledger.transaction(&{
            let mut t = transaction(6, &moved, &drop);
            t.cause = Cause::Drop;
            t
        }),
        Verdict::Allow
    );
    ledger.census(&Census {
        tick: 7,
        pass: Pass::Save,
        place: Place::EntityChunk {
            dim: 0,
            cx: 0,
            cz: 0,
        },
        held: &drop,
    });
    assert_eq!(
        ledger.transaction(&{
            let mut t = transaction(8, &drop, &moved);
            t.cause = Cause::Pickup;
            t
        }),
        Verdict::Allow
    );
    view(&*ledger, 9, Pass::Save, 1, &moved);
    view(&*ledger, 9, Pass::Save, 1, &moved);
    assert!(drain(&*ledger).is_empty());
}

fn entry(slot: u16) -> ActiveEntry {
    ActiveEntry {
        item: "minecraft:totem_of_undying".into(),
        count: 1,
        home: LocationKey::PlayerSlot(1, slot),
        place: PlaceKey::Player(1),
        parent: 0,
        missing_since_tick: None,
    }
}

#[test]
fn snapshot_and_wal_replay_restore_live_state_high_water_and_seals() {
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let period = Duration::from_secs(1);
    let (mut state, mut allocator, mut writer, post_crash) = wal::open(&dir, 0, period).unwrap();
    assert!(!post_crash);
    let id = allocator.reserve(3).unwrap().start;
    state.set_active(id, entry(0));
    state.set_active(id + 1, entry(1));
    let seal = RecordKind::Seal {
        place: PlaceKey::Player(1),
        ids: [id, id + 1].into(),
        watched: None,
        vehicles: Default::default(),
    };
    state.apply(1, &seal);
    writer.checkpoint(&state, false).unwrap();
    writer
        .append(
            2,
            vec![
                RecordKind::Move {
                    id,
                    entry: entry(2),
                },
                RecordKind::Retire { id: id + 1 },
                RecordKind::Move {
                    id: id + 2,
                    entry: entry(3),
                },
            ],
        )
        .unwrap();
    drop(writer);
    drop(allocator);

    let (replayed, _, _, post_crash) = wal::open(&dir, 0, period).unwrap();
    assert!(post_crash);
    assert_eq!(replayed.active.len(), 2);
    assert_eq!(replayed.active[&id].home, LocationKey::PlayerSlot(1, 2));
    assert_eq!(
        replayed.active[&(id + 2)].home,
        LocationKey::PlayerSlot(1, 3)
    );
    assert_eq!(replayed.high_water_seq, id + 2);
    let sealed = &replayed.sealed_places[&PlaceKey::Player(1)];
    assert!(sealed.sealed);
    assert_eq!(sealed.ids, [id, id + 1].into());
}

#[test]
fn a_conflicting_load_after_restart_alerts_against_an_autosaved_holder() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Save, 1, &original);
    assert!(drain(&*ledger).is_empty());
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    let reopened = scratch.ledger();
    assert!(drain(&*reopened).is_empty());
    view(&*reopened, 2, Pass::Load, 2, &[totem(id, slot(2, 0))]);
    assert_alert(&*reopened, id, AlertKind::LocationCollision);
}

#[test]
fn reopen_recovers_torn_tail_and_crc_damage_and_tags_alerts() {
    for corrupt_crc in [false, true] {
        let scratch = Scratch::new();
        let dir = scratch.storage();
        let (mut state, mut allocator, mut writer, _) =
            wal::open(&dir, 0, Duration::from_secs(1)).unwrap();
        let id = allocator.reserve(2).unwrap().start;
        state.set_active(id, entry(0));
        writer.checkpoint(&state, false).unwrap();
        writer
            .append(2, vec![RecordKind::Retire { id: id + 1 }])
            .unwrap();
        writer
            .append(
                3,
                vec![
                    RecordKind::Consume { id },
                    RecordKind::Move {
                        id: id + 1,
                        entry: entry(1),
                    },
                ],
            )
            .unwrap();
        drop(writer);
        // Isolate recovery of the tail from detection of an unclean allocator shutdown.
        allocator.clean_shutdown().unwrap();
        drop(allocator);

        let path = dir.join("wal.log");
        let mut bytes = fs::read(&path).unwrap();
        let mut from = 0;
        let mut starts = Vec::new();
        while from < bytes.len() {
            starts.push(from);
            let len = u32::from_le_bytes(bytes[from + 1..from + 5].try_into().unwrap()) as usize;
            from += len + 9;
        }
        assert_eq!(starts.len(), 3);
        let good_len = starts[2];
        if corrupt_crc {
            *bytes.last_mut().unwrap() ^= 1;
        } else {
            bytes.truncate(bytes.len() - 2);
        }
        fs::write(&path, bytes).unwrap();
        let ledger = scratch.ledger();
        assert_eq!(fs::metadata(&path).unwrap().len(), good_len as u64);
        // The first load after the reopen: only the post-crash finding is the torn record's.
        let stacks = [totem(id, slot(1, 0)), totem(id + 1, slot(1, 1))];
        view(&*ledger, 4, Pass::Load, 1, &stacks);
        let alerts = drain(&*ledger);
        assert!(
            alerts.iter().all(|alert| alert.id.raw() == id + 1),
            "the batch's first record was not applied: {alerts:?}"
        );
        let alert = alerts.iter().find(|alert| alert.id.raw() == id + 1);
        assert!(
            alert.is_some_and(|alert| {
                matches!(alert.kind, AlertKind::Resurrection) && alert.post_crash
            }),
            "{alerts:?}"
        );
        assert!(standing(&*ledger).is_empty());
    }
}

#[test]
fn reserved_ids_never_repeat_after_unclean_reopen() {
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let period = Duration::from_secs(1);
    let (_, mut allocator, writer, _) = wal::open(&dir, 19, period).unwrap();
    let first = allocator.reserve(7).unwrap();
    assert_eq!(first, StackId::new(19, 1).raw()..StackId::new(19, 8).raw());
    assert!(wal::open(&dir, 19, period).is_err());
    drop(writer);
    drop(allocator);

    let (_, mut allocator, _writer, post_crash) = wal::open(&dir, 19, period).unwrap();
    let second = allocator.reserve(7).unwrap();
    assert!(post_crash);
    assert_eq!(second.start, StackId::new(19, 4097).raw());
    assert!(second.start > first.end);
}

#[test]
fn snapshot_rename_before_wal_truncate_does_not_replay_old_records() {
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let period = Duration::from_secs(1);
    let (_, mut allocator, writer, _) = wal::open(&dir, 0, period).unwrap();
    let id = allocator.reserve(1).unwrap().start;
    writer
        .append(
            1,
            vec![
                RecordKind::Move {
                    id,
                    entry: entry(0),
                },
                RecordKind::Consume { id },
            ],
        )
        .unwrap();
    drop(writer);
    drop(allocator);

    let path = dir.join("wal.log");
    let old_wal = fs::read(&path).unwrap();
    let (state, allocator, mut writer, _) = wal::open(&dir, 0, period).unwrap();
    writer.checkpoint(&state, false).unwrap();
    drop(writer);
    drop(allocator);
    // Simulate power loss after the snapshot rename, before either the
    // history hard-link or the WAL replacement was made durable.
    fs::remove_file(dir.join("history/0.wal")).unwrap();
    fs::remove_file(dir.join("history/0.idx")).unwrap();
    fs::write(path, &old_wal).unwrap();

    let ledger = scratch.ledger();
    assert_eq!(fs::read(dir.join("history/0.wal")).unwrap(), old_wal);
    view(&*ledger, 2, Pass::Load, 1, &[totem(id, slot(1, 0))]);
    let alert = assert_alert(&*ledger, id, AlertKind::Resurrection);
    assert!(
        alert.detail.contains("unknown"),
        "old WAL must be skipped: {alert:?}"
    );
}

#[test]
#[ignore = "manual latency measurement"]
fn chest_transaction_latency() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let before: Vec<_> = ledger
        .reserve(54)
        .zip(0..54)
        .map(|(id, slot)| {
            totem(
                id,
                Location::Block {
                    dim: 0,
                    pos: [0, 64, 0],
                    slot,
                },
            )
        })
        .collect();
    let mut after = before.clone();
    after[0].id = before[1].id;
    after[1].id = before[0].id;
    ledger.census(&Census {
        tick: 0,
        pass: Pass::Load,
        place: Place::Chunk {
            dim: 0,
            cx: 0,
            cz: 0,
        },
        held: &before,
    });
    let mut samples = Vec::with_capacity(20_000);
    for tick in 1..=21_000 {
        let (a, b) = if tick % 2 == 1 {
            (&before, &after)
        } else {
            (&after, &before)
        };
        let t = transaction(tick, a, b);
        let start = Instant::now();
        let verdict = std::hint::black_box(ledger.transaction(&t));
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(verdict, Verdict::Allow);
        if tick > 1000 {
            samples.push(elapsed);
        }
    }
    assert!(drain(&*ledger).is_empty());
    samples.sort_unstable();
    let percentile = |p| samples[samples.len() * p / 100];
    println!(
        "54 tracked chest slots, 20,000 swaps (ns) median={} p95={} p99={}",
        percentile(50),
        percentile(95),
        percentile(99)
    );
}

#[test]
fn autosaved_resident_homes_reconcile_clean_departures_and_discard_old_candidates() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let original = [totem(id, slot(1, 0))];
    let candidate = [at(&original[0], slot(2, 0))];
    let taken = [at(&original[0], slot(3, 0))];
    view(&*ledger, 1, Pass::Save, 1, &original);
    view(&*ledger, 2, Pass::Load, 2, &candidate);
    assert!(drain(&*ledger).is_empty());
    view(&*ledger, 3, Pass::Save, 2, &[]);
    view(&*ledger, 4, Pass::Save, 1, &original);
    assert!(
        drain(&*ledger).is_empty(),
        "a departed candidate cannot collide later"
    );
    view(&*ledger, 5, Pass::Load, 2, &candidate);
    assert_eq!(
        ledger.transaction(&transaction(6, &original, &taken)),
        Verdict::Allow
    );
    view(&*ledger, 7, Pass::Save, 3, &taken);
    assert!(
        drain(&*ledger).is_empty(),
        "a proven departure must clear past sightings"
    );

    // A second unobserved move remains pending while the authoritative holder is loaded.
    let fourth = [at(&original[0], slot(4, 0))];
    view(&*ledger, 8, Pass::Load, 4, &fourth);
    view(&*ledger, 9, Pass::Save, 3, &[]);
    view(&*ledger, 10, Pass::Save, 4, &fourth);
    assert!(drain(&*ledger).is_empty());
}

#[test]
fn empty_manifest_entries_and_local_tombstones_compact_while_foreign_tombstones_survive() {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let foreign = StackId::new(7, 89).raw();
    let original = [totem(foreign, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    view(&*ledger, 2, Pass::Save, 1, &original);
    assert_eq!(
        ledger.transaction(&transaction(3, &original, &[])),
        Verdict::Allow
    );
    for player in 1..100 {
        view(&*ledger, 4, Pass::Save, player, &[]);
    }
    ledger.flush(Flush::Shutdown);
    drop(ledger);
    let (state, allocator, writer, _) =
        wal::open(&scratch.storage(), 0, Duration::from_secs(1)).unwrap();
    assert!(state.sealed_places.iter().next().is_none());
    assert!(state.active.is_empty());
    assert!(state.terminal.contains_key(&foreign));
    drop(writer);
    drop(allocator);
    let ledger = scratch.ledger();
    view(&*ledger, 5, Pass::Load, 1, &original);
    assert_alert(&*ledger, foreign, AlertKind::Resurrection);
}

#[test]
fn a_failed_checkpoint_does_not_report_the_previous_rounds_cost() {
    let scratch = Scratch::new();
    let config = crate::parse_section(&format!("{ENABLED}\ncheckpoint_mb = 0")).unwrap();
    let ledger = Ledger::open(config, &scratch.world()).unwrap();
    assert_eq!(ledger.save_held().1, Some(false));
    ledger.wait_writer();
    assert!(ledger.last_checkpoint().is_some());

    let block_wal = scratch.storage().join("wal.log.tmp");
    fs::create_dir(&block_wal).unwrap();
    assert_eq!(ledger.save_held().1, Some(false));
    ledger.wait_writer();
    assert!(ledger.last_checkpoint().is_none());
    fs::remove_dir(block_wal).unwrap();
}

#[test]
fn checkpoint_reports_failure_once_and_recovers_authoritative_state_and_wal() {
    let scratch = Scratch::new();
    let ledger = scratch.configured(&format!("{ENABLED}\ncheckpoint_mb = 0"));
    let id = ledger.reserve(3).start;
    let block_wal = scratch.storage().join("wal.log.tmp");
    fs::create_dir(&block_wal).unwrap();
    let original = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &original);
    ledger.flush(Flush::Save);
    // The next save barrier observes the failed background rotation.
    ledger.flush(Flush::Save);
    let mut alerts = drain(&*ledger);
    assert_eq!(alerts.len(), 1);
    assert!(matches!(
        alerts.pop().unwrap().kind,
        AlertKind::StorageDegraded
    ));
    ledger.flush(Flush::Save);
    assert!(drain(&*ledger).is_empty());
    // This observation occurs while the writer is degraded.
    let moved = [at(&original[0], slot(2, 0))];
    assert_eq!(
        ledger.transaction(&transaction(2, &original, &moved)),
        Verdict::Allow
    );
    fs::remove_dir(&block_wal).unwrap();
    ledger.flush(Flush::Save);
    assert!(drain(&*ledger).is_empty());
    view(&*ledger, 3, Pass::Load, 2, &[totem(id + 1, slot(2, 1))]);
    ledger.flush(Flush::Shutdown);
    drop(ledger);

    let (state, _, _, post_crash) =
        wal::open(&scratch.storage(), 0, Duration::from_secs(1)).unwrap();
    assert!(!post_crash);
    assert_eq!(state.active[&id].home, LocationKey::PlayerSlot(2, 0));
    assert_eq!(state.active[&(id + 1)].home, LocationKey::PlayerSlot(2, 1));
}

#[test]
fn torn_multi_record_batch_replays_none_of_its_records() {
    let scratch = Scratch::new();
    let dir = scratch.storage();
    let period = Duration::from_secs(1);
    let (_, mut allocator, writer, _) = wal::open(&dir, 0, period).unwrap();
    let ids = allocator.reserve(2).unwrap();
    writer
        .append(
            7,
            ids.map(|id| RecordKind::Move {
                id,
                entry: entry(id as u16),
            })
            .collect(),
        )
        .unwrap();
    drop(writer);
    drop(allocator);

    let path = dir.join("wal.log");
    let full = fs::read(&path).unwrap();
    assert!(full.len() > 50);
    fs::write(path, &full[..full.len() - 1]).unwrap();
    let (state, _, _, post_crash) = wal::open(&dir, 0, period).unwrap();
    assert!(post_crash);
    assert!(state.active.is_empty());
    assert_eq!(state.high_water_seq, 0);
}

#[test]
fn a_turn_that_loses_a_stack_keeps_the_id_live_for_a_later_transfer() {
    for leaves in [true, false] {
        lost_stack_returns_with_its_player(leaves);
    }
}

/// A stack leaves its player for an entity that is saved and unloaded, then the player shows
/// it again: back from a file after they left (`leaves`), or without having left.
fn lost_stack_returns_with_its_player(leaves: bool) {
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let held = [totem(id, slot(1, 0))];
    view(&*ledger, 1, Pass::Load, 1, &held);
    assert_eq!(
        ledger.transaction(&Transaction::new(2, SURVIVAL, Cause::Tick)),
        Verdict::Allow
    );
    let entity = [at(&held[0], Location::Entity { uuid: 7, slot: 0 })];
    // With a missing home this commits a move immediately. A second sight
    // while the entity is sealed proves that the earlier move was accepted.
    let place = Place::EntityChunk {
        dim: 0,
        cx: 0,
        cz: 0,
    };
    ledger.census(&Census {
        tick: 3,
        pass: Pass::Save,
        place,
        held: &entity,
    });
    ledger.census(&Census {
        tick: 4,
        pass: Pass::Unload,
        place,
        held: &entity,
    });
    assert!(drain(&*ledger).is_empty());
    if leaves {
        // The file the player comes back from is a stale copy.
        view(&*ledger, 4, Pass::Save, 1, &[]);
        view(&*ledger, 4, Pass::Unload, 1, &[]);
        view(&*ledger, 5, Pass::Load, 1, &held);
        let alert = assert_alert(&*ledger, id, AlertKind::Resurrection);
        assert!(alert.detail.contains("after a save"), "{alert:?}");
    } else {
        // A player who never left has no file to come back from: the stack is in two places.
        view(&*ledger, 5, Pass::Load, 1, &held);
        let alert = assert_alert(&*ledger, id, AlertKind::LocationCollision);
        assert!(alert.detail.contains("sealed home"), "{alert:?}");
    }
}

#[test]
fn destroying_a_container_keeps_spilled_children_alive_and_flags_a_stale_shell() {
    use horizon_core::provenance::Destroy;
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(2).start;
    let ground = Location::Entity { uuid: 10, slot: 0 };
    let shell = Held {
        item: "minecraft:shulker_box".into(),
        ..totem(id, ground)
    };
    let child = totem(
        id + 1,
        Location::Nested {
            within: shell.id,
            index: 2,
        },
    );
    let before = [shell.clone(), child.clone()];
    let after = [at(&child, Location::Entity { uuid: 11, slot: 0 })];
    let place = Place::EntityChunk {
        dim: 1,
        cx: 0,
        cz: 0,
    };
    ledger.census(&Census {
        tick: 1,
        pass: Pass::Load,
        place,
        held: &before,
    });
    assert_eq!(
        ledger.transaction(
            &Transaction::new(2, Actor::Server, Cause::Destroy(Destroy::Burn))
                .before(&before)
                .after(&after)
                .destroyed(&before)
        ),
        Verdict::Allow
    );
    ledger.census(&Census {
        tick: 3,
        pass: Pass::Save,
        place,
        held: &after,
    });
    assert!(drain(&*ledger).is_empty());
    ledger.census(&Census {
        tick: 4,
        pass: Pass::Load,
        place,
        held: &[shell],
    });
    assert!(
        assert_alert(&*ledger, id, AlertKind::Resurrection)
            .detail
            .contains("terminal")
    );
}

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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);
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

/// A player can make 400 clicks in one tick, more batches than the writer's queue holds: the
/// tick's batches reach it as one piece of work, and a crash after the save replays them all.
#[test]
fn a_tick_of_clicks_reaches_the_writer_at_once() {
    let scratch = Scratch::new();
    let config = || Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config(), &scratch.world()).unwrap();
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

    let after = crate::ledger::Ledger::open(config(), &crashed.world()).unwrap();
    let home = LocationKey::from_location(held[0].at);
    assert_eq!(after.with_state(|state| Some(state.active[&id].home)), home);
}

/// The writer stalls (a sync the disk holds up) while the game makes four times more ticks of
/// records than its queue holds: they wait in the ledger and reach the log once it catches up,
/// with no degraded storage and nothing lost.
#[test]
fn a_writer_stalled_for_more_ticks_than_its_queue_holds_loses_nothing() {
    let scratch = Scratch::new();
    let config = || Config {
        enabled: true,
        log: String::new(),
        ..Config::default()
    };
    let ledger = crate::ledger::Ledger::open(config(), &scratch.world()).unwrap();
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

    let after = crate::ledger::Ledger::open(config(), &crashed.world()).unwrap();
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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
        let crashed = Scratch::from_store(&scratch.storage());
        drop(ledger);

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

/// After a crash, a place's first load can hold an ID the log kept no record of: the save is
/// newer than all the log kept of it. The ID is taken back in, so a clean restart raises nothing.
#[test]
fn a_crash_takes_back_an_id_the_log_lost() {
    use horizon_core::provenance::Query;

    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let ids = ledger.reserve(2).start;
    // The log keeps the later ID and so its high-water mark, but no record of the earlier one.
    let (lost, kept) = (ids, ids + 1);
    let other = [totem(kept, slot(2, 0))];
    view(&*ledger, 1, Pass::Load, 2, &other);
    view(&*ledger, 2, Pass::Save, 2, &other);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(3, 0))];
    view(&*ledger, 1, Pass::Load, 3, &carried);
    view(&*ledger, 2, Pass::Save, 3, &carried);
    view(&*ledger, 2, Pass::Unload, 3, &carried);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let ledger = scratch.configured(QUARANTINE);
    let id = ledger.reserve(1).start;
    let carried = [totem(id, slot(3, 0))];
    view(&*ledger, 1, Pass::Load, 3, &carried);
    view(&*ledger, 2, Pass::Save, 3, &carried);
    view(&*ledger, 2, Pass::Unload, 3, &carried);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);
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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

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

/// A clean start that carries an earlier crash's doubt keeps it to the places it names: an ID the
/// log never recorded, found at a place the crash left in no doubt, is no crash's.
#[test]
fn carried_crash_doubt_stays_with_its_places() {
    use horizon_core::provenance::Query;

    let scratch = Scratch::new();
    let ledger = scratch.configured(QUARANTINE);
    let ids = ledger.reserve(2).start;
    let (lost, kept) = (ids, ids + 1);
    let other = [totem(kept, slot(2, 0))];
    view(&*ledger, 1, Pass::Load, 2, &other);
    view(&*ledger, 2, Pass::Save, 2, &other);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);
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

/// A crash leaves a ground stack in its chunk's last save. The chunk's first load after the
/// restart gives it back, and a player picks it up, with a copy in the pickup's view: that copy
/// is the crash's, in the same process and across a clean restart between. Once a save has
/// sealed the chunk again, a copy is untagged.
#[test]
fn a_copy_picked_up_after_a_crash_is_the_crash_until_its_place_saves() {
    let ground = Location::Entity { uuid: 10, slot: 0 };
    let chunk = Place::EntityChunk {
        dim: 0,
        cx: 1,
        cz: 1,
    };
    let census = |sink: &dyn Sink, tick, pass, held: &[Held]| {
        sink.census(&Census {
            tick,
            pass,
            place: chunk,
            held,
        })
    };
    for (restart_between, saved_first) in [(false, false), (true, false), (false, true)] {
        let scratch = Scratch::new();
        let ledger = scratch.ledger();
        let id = ledger.reserve(1).start;
        let dropped = [totem(id, ground)];
        census(&*ledger, 1, Pass::Load, &dropped);
        census(&*ledger, 2, Pass::Save, &dropped);
        ledger.flush(Flush::Save);
        let crashed = Scratch::from_store(&scratch.storage());
        drop(ledger);

        let mut after = crashed.ledger();
        if restart_between {
            // The first start after the crash never loads the chunk, and stops cleanly.
            after.flush(Flush::Shutdown);
            drop(after);
            after = crashed.ledger();
        }
        census(&*after, 3, Pass::Load, &dropped);
        if saved_first {
            census(&*after, 4, Pass::Save, &dropped);
        }
        assert!(drain(&*after).is_empty());
        let child = after.reserve(1).start;
        let picked = [Held {
            origin: Origin::CopyOf(StackId::from_raw(id)),
            ..totem(child, slot(1, 18))
        }];
        let pickup = Transaction::new(5, SURVIVAL, Cause::Pickup)
            .before(&dropped)
            .after(&picked);
        let _ = after.transaction(&pickup);
        let alert = assert_alert(&*after, id, AlertKind::LocationCollision);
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
    let ground = Location::Entity { uuid: 10, slot: 0 };
    let chunk = Place::EntityChunk {
        dim: 0,
        cx: 1,
        cz: 1,
    };
    let census = |sink: &dyn Sink, tick, pass, held: &[Held]| {
        sink.census(&Census {
            tick,
            pass,
            place: chunk,
            held,
        })
    };
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let dropped = [totem(id, ground)];
    census(&*ledger, 1, Pass::Load, &dropped);
    census(&*ledger, 2, Pass::Save, &dropped);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

    let after = crashed.ledger();
    census(&*after, 3, Pass::Load, &dropped);
    assert!(drain(&*after).is_empty());
    let copy = |after: &dyn Sink, tick, slot_index| {
        let child = after.reserve(1).start;
        let picked = [Held {
            origin: Origin::CopyOf(StackId::from_raw(id)),
            ..totem(child, slot(1, slot_index))
        }];
        let _ = after.transaction(
            &Transaction::new(tick, SURVIVAL, Cause::Pickup)
                .before(&dropped)
                .after(&picked),
        );
        assert_alert(after, id, AlertKind::LocationCollision)
    };
    assert!(copy(&*after, 4, 18).post_crash, "the crash's own copy");
    census(&*after, 5, Pass::Save, &dropped);
    let later = copy(&*after, 6, 19);
    assert!(!later.post_crash, "a copy after the save: {later:?}");
    after.flush(Flush::Shutdown);
}

/// The crash's own overlap: two restored places show the same stack. One's save leaves the doubt
/// the other gives, whichever loaded last.
#[test]
fn a_crash_doubt_two_restored_places_share_lasts_until_both_save() {
    let ground = |uuid| Location::Entity { uuid, slot: 0 };
    let chunk = |cx| Place::EntityChunk { dim: 0, cx, cz: 1 };
    let census = |sink: &dyn Sink, tick, pass, cx, held: &[Held]| {
        sink.census(&Census {
            tick,
            pass,
            place: chunk(cx),
            held,
        })
    };
    let scratch = Scratch::new();
    let ledger = scratch.ledger();
    let id = ledger.reserve(1).start;
    let first = [totem(id, ground(10))];
    let second = [totem(id, ground(11))];
    census(&*ledger, 1, Pass::Load, 1, &first);
    census(&*ledger, 2, Pass::Save, 1, &first);
    ledger.flush(Flush::Save);
    let crashed = Scratch::from_store(&scratch.storage());
    drop(ledger);

    let after = crashed.ledger();
    // The other place loads first, then the one the log names.
    census(&*after, 3, Pass::Load, 2, &second);
    census(&*after, 3, Pass::Load, 1, &first);
    let _ = drain(&*after);
    let copy = |after: &dyn Sink, tick, slot_index| {
        let child = after.reserve(1).start;
        let picked = [Held {
            origin: Origin::CopyOf(StackId::from_raw(id)),
            ..totem(child, slot(1, slot_index))
        }];
        let _ = after.transaction(
            &Transaction::new(tick, SURVIVAL, Cause::Pickup)
                .before(&first)
                .after(&picked),
        );
        assert_alert(after, id, AlertKind::LocationCollision)
    };
    census(&*after, 4, Pass::Save, 1, &first);
    let while_one = copy(&*after, 5, 18);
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
        let crashed = Scratch::from_store(&scratch.storage());
        drop(ledger);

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
