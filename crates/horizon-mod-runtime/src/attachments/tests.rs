use super::*;

fn encode(n: &i32) -> Result<Compound, AttachmentError> {
    Ok([(JavaString::from("value"), Tag::Int(*n))].into())
}
fn decode(c: &Compound) -> Result<i32, AttachmentError> {
    match c.get(&"value".into()) {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    }
}
static COUNTER: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "counter",
    default: || 0,
    codec: Some(AttachmentCodec { encode, decode }),
    copy_on_death: false,
    sync: false,
};
static SYNCED: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "synced",
    default: || 7,
    codec: Some(AttachmentCodec { encode, decode }),
    copy_on_death: false,
    sync: true,
};
fn change(name: &str, value: Option<i32>) -> AttachmentSync {
    AttachmentSync {
        namespace: "test".into(),
        name: name.into(),
        value: value.map(|n| encode(&n).unwrap()),
    }
}
static MEMORY: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "memory",
    default: || 3,
    codec: None,
    copy_on_death: false,
    sync: false,
};
fn rows(
    index: &Arc<Mutex<index::AttachmentIndex<u32>>>,
    key: &AttachmentType<i32>,
) -> Arc<index::AttachmentSnapshot<u32>> {
    index
        .lock()
        .unwrap()
        .snapshot(&(key.namespace.into(), key.name.into()))
}

fn indexed_values(
    index: &Arc<Mutex<index::AttachmentIndex<u32>>>,
    key: &AttachmentType<i32>,
) -> Vec<(u32, i32)> {
    rows(index, key)
        .iter()
        .map(|row| (row.holder, *row.entry.read(key).unwrap()))
        .collect()
}

#[test]
fn binding_publishes_unread_saved_entries_and_canonical_decode() {
    let mut source = Attachments::default();
    COUNTER.set(&mut source, Holder::Level, 42).unwrap();
    SYNCED.set(&mut source, Holder::Level, 8).unwrap();
    let saved = source.to_nbt();
    let mut map = Attachments::from_nbt(saved.clone());
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    map.bind_index(&index, 1);
    let before = rows(&index, &COUNTER);
    assert!(Arc::ptr_eq(
        &before[0].entry,
        map.entry("test", "counter").unwrap().unwrap()
    ));
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 42)]);
    assert_eq!(indexed_values(&index, &SYNCED), [(1, 8)]);
    assert_eq!(map.to_nbt(), saved);
    assert!(map.take_sync_changes().is_empty());
    assert_eq!(COUNTER.get_existing(&mut map, Holder::Level), Ok(Some(42)));
    let decoded = rows(&index, &COUNTER);
    assert!(!Arc::ptr_eq(&before[0].entry, &decoded[0].entry));
    assert!(Arc::ptr_eq(
        &decoded[0].entry,
        map.entry("test", "counter").unwrap().unwrap()
    ));
    assert_eq!(before[0].entry.read(&COUNTER), Ok(&42));
    assert_eq!(map.to_nbt(), saved);
    assert!(map.take_sync_changes().is_empty());
}

#[test]
fn bound_default_set_remove_and_client_sync_publish_current_shared_values() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let mut map = Attachments::default();
    map.bind_index(&index, 1);
    assert!(rows(&index, &SYNCED).is_empty());
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(7));
    let default = rows(&index, &SYNCED);
    assert_eq!(map.take_sync_changes(), [change("synced", Some(7))]);
    SYNCED.set(&mut map, Holder::Level, 9).unwrap();
    assert_eq!(indexed_values(&index, &SYNCED), [(1, 9)]);
    assert_eq!(SYNCED.remove(&mut map, Holder::Level), Ok(Some(9)));
    assert!(rows(&index, &SYNCED).is_empty());
    assert_eq!(map.take_sync_changes(), [change("synced", None)]);
    map.apply_sync(change("synced", Some(12)));
    assert_eq!(indexed_values(&index, &SYNCED), [(1, 12)]);
    assert!(map.take_sync_changes().is_empty());
    map.apply_sync(change("synced", None));
    assert!(rows(&index, &SYNCED).is_empty());
    assert_eq!(default[0].entry.read(&SYNCED), Ok(&7));
}

#[test]
fn clone_is_detached_moves_keep_publication_and_drop_never_unloads() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 1).unwrap();
    let registration = map.bind_index(&index, 1);
    let mut detached = map.clone();
    COUNTER.set(&mut detached, Holder::Level, 2).unwrap();
    COUNTER.remove(&mut detached, Holder::Level).unwrap();
    detached.apply_sync(change("counter", Some(3)));
    drop(detached);
    drop(registration.clone());
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 1)]);
    let mut moved = map;
    COUNTER.set(&mut moved, Holder::Level, 4).unwrap();
    drop(moved);
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 4)]);
    assert!(registration.unregister());
    assert!(rows(&index, &COUNTER).is_empty());
}

#[test]
fn cow_rebind_keeps_entries_and_rejects_stale_rows_maps_and_lifetime_handles() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let mut old = Attachments::default();
    COUNTER.set(&mut old, Holder::Level, 1).unwrap();
    let old_registration = old.bind_index(&index, 1);
    let mut neighbor = old.clone();
    COUNTER.set(&mut neighbor, Holder::Level, 2).unwrap();
    neighbor.bind_index(&index, 2);
    let before = rows(&index, &COUNTER);
    let mut current = old.clone();
    let registration = current.bind_index(&index, 1);
    assert!(Arc::ptr_eq(
        &before[0].entry,
        &rows(&index, &COUNTER)[0].entry
    ));
    assert_eq!(
        index.lock().unwrap().validate_row(&before[0]),
        Err(AttachmentRowError::StaleHolder)
    );
    COUNTER.set(&mut old, Holder::Level, 99).unwrap();
    COUNTER.remove(&mut old, Holder::Level).unwrap();
    old.apply_sync(change("counter", Some(100)));
    old.replace_contents(Attachments::default());
    assert!(!old_registration.unregister());
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 1), (2, 2)]);
    COUNTER.set(&mut current, Holder::Level, 3).unwrap();
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 3), (2, 2)]);
    assert_eq!(before[0].entry.read(&COUNTER), Ok(&1));
    assert!(registration.unregister());
    assert!(!registration.unregister());
    COUNTER.set(&mut current, Holder::Level, 4).unwrap();
    assert_eq!(indexed_values(&index, &COUNTER), [(2, 2)]);
    assert_eq!(COUNTER.get(&mut current, Holder::Level), Ok(4));
}

#[test]
fn restoring_contents_restores_membership_payloads_saved_data_and_future_writes() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let mut map = Attachments::from_nbt([("unknown".into(), Tag::Int(5))].into());
    SYNCED.set(&mut map, Holder::Level, 10).unwrap();
    MEMORY.set(&mut map, Holder::Level, 20).unwrap();
    map.bind_index(&index, 1);
    let kept = map.clone();
    let saved = kept.to_nbt();
    SYNCED.set(&mut map, Holder::Level, 11).unwrap();
    MEMORY.remove(&mut map, Holder::Level).unwrap();
    COUNTER.set(&mut map, Holder::Level, 30).unwrap();
    let aborted = rows(&index, &SYNCED);
    map.replace_contents(kept);
    assert_eq!(map.to_nbt(), saved);
    assert_eq!(map.take_sync_changes(), [change("synced", Some(10))]);
    assert_eq!(indexed_values(&index, &SYNCED), [(1, 10)]);
    assert_eq!(indexed_values(&index, &MEMORY), [(1, 20)]);
    assert!(rows(&index, &COUNTER).is_empty());
    assert_eq!(aborted[0].entry.read(&SYNCED), Ok(&11));
    SYNCED.set(&mut map, Holder::Level, 12).unwrap();
    assert_eq!(indexed_values(&index, &SYNCED), [(1, 12)]);
    map.replace_contents(Attachments::default());
    assert!(rows(&index, &SYNCED).is_empty());
    assert!(rows(&index, &MEMORY).is_empty());
    COUNTER.get(&mut map, Holder::Level).unwrap();
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 0)]);
}

#[test]
fn replacing_contents_keeps_only_the_receivers_registration_and_unchanged_rows() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 1).unwrap();
    let registration = map.bind_index(&index, 1);
    let before = rows(&index, &COUNTER);
    map.replace_contents(map.clone());
    assert!(Arc::ptr_eq(&before, &rows(&index, &COUNTER)));
    let mut other = map.clone();
    COUNTER.set(&mut other, Holder::Level, 2).unwrap();
    let other_registration = other.bind_index(&index, 2);
    map.replace_contents(other);
    COUNTER.set(&mut map, Holder::Level, 3).unwrap();
    assert_eq!(indexed_values(&index, &COUNTER), [(1, 3), (2, 2)]);
    assert!(registration.unregister());
    assert_eq!(indexed_values(&index, &COUNTER), [(2, 2)]);
    assert!(other_registration.unregister());
}

#[test]
fn failed_typed_removal_still_publishes_removal_of_the_unread_saved_key() {
    let raw = [(
        "test".into(),
        Tag::Compound([("counter".into(), Tag::Compound(Compound::new()))].into()),
    )]
    .into();
    let mut map = Attachments::from_nbt(raw);
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    map.bind_index(&index, 1);
    let before = rows(&index, &COUNTER);
    assert_eq!(before.len(), 1);
    assert_eq!(
        COUNTER.remove(&mut map, Holder::Level),
        Err(AttachmentError::Decode)
    );
    assert!(rows(&index, &COUNTER).is_empty());
    assert_eq!(before[0].entry.read(&COUNTER), Err(AttachmentError::Decode));
}

#[test]
fn expired_index_does_not_keep_maps_or_registration_from_standalone_use() {
    let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
    let weak = Arc::downgrade(&index);
    let mut map = Attachments::default();
    let registration = map.bind_index(&index, 1);
    drop(index);
    assert!(weak.upgrade().is_none());
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(7));
    SYNCED.set(&mut map, Holder::Level, 8).unwrap();
    let saved = map.clone();
    SYNCED.remove(&mut map, Holder::Level).unwrap();
    map.replace_contents(saved);
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(8));
    map.apply_sync(change("synced", Some(9)));
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(9));
    assert!(!registration.unregister());
}

#[test]
fn retirement_and_rebind_drop_mod_payloads_only_after_unlock() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[derive(Clone)]
    struct Probe {
        index: Weak<Mutex<index::AttachmentIndex<u32>>>,
        unlocked: Arc<AtomicBool>,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            if let Some(index) = self.index.upgrade() {
                self.unlocked
                    .fetch_and(index.try_lock().is_ok(), Ordering::Relaxed);
            }
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }
    let key: AttachmentType<Probe> = AttachmentType {
        namespace: "test",
        name: "drop_probe",
        default: || panic!("no default"),
        codec: None,
        copy_on_death: false,
        sync: false,
    };
    let mut outcomes = Vec::new();
    for rebind in [false, true] {
        let index = Arc::new(Mutex::new(index::AttachmentIndex::default()));
        let unlocked = Arc::new(AtomicBool::new(true));
        let drops = Arc::new(AtomicUsize::new(0));
        let mut map = Attachments::default();
        key.set(
            &mut map,
            Holder::Level,
            Probe {
                index: Arc::downgrade(&index),
                unlocked: unlocked.clone(),
                drops: drops.clone(),
            },
        )
        .unwrap();
        let registration = map.bind_index(&index, 1);
        let mut replacement = map.clone();
        key.remove(&mut replacement, Holder::Level).unwrap();
        drop(map);
        if rebind {
            replacement.bind_index(&index, 1);
        } else {
            assert!(registration.unregister());
        }
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        outcomes.push(unlocked.load(Ordering::Relaxed));
    }
    assert_eq!(outcomes, [true, true]);
}

#[test]
fn defaults_and_codecs_run_without_an_index_lock() {
    static INDEX: OnceLock<Arc<Mutex<index::AttachmentIndex<u32>>>> = OnceLock::new();
    fn probe() {
        drop(
            INDEX
                .get()
                .unwrap()
                .try_lock()
                .expect("mod code under index lock"),
        );
    }
    let key = AttachmentType {
        namespace: "test",
        name: "probe",
        default: || {
            probe();
            5
        },
        codec: Some(AttachmentCodec {
            encode: |n| {
                probe();
                encode(n)
            },
            decode: |form| {
                probe();
                decode(form)
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    let index = INDEX.get_or_init(Default::default);
    let mut map = Attachments::default();
    map.bind_index(index, 1);
    assert_eq!(key.get(&mut map, Holder::Level), Ok(5));
    key.set(&mut map, Holder::Level, 6).unwrap();
    let mut loaded = Attachments::from_nbt(map.to_nbt());
    loaded.bind_index(index, 1);
    assert_eq!(indexed_values(index, &key), [(1, 6)]);
    assert_eq!(key.get_existing(&mut loaded, Holder::Level), Ok(Some(6)));
}

#[test]
fn saved_values_read_over_a_map_replace_only_their_own_keys() {
    let mut source = Attachments::from_nbt([("unknown".into(), Tag::Int(5))].into());
    COUNTER.set(&mut source, Holder::Level, 42).unwrap();
    let saved = source.to_nbt();
    // What the constructing listeners set before the load.
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 1).unwrap();
    SYNCED.set(&mut map, Holder::Level, 9).unwrap();
    map.read_saved_over(saved);
    assert_eq!(COUNTER.get(&mut map, Holder::Level), Ok(42));
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(9));
    let mut reloaded = Attachments::from_nbt(map.to_nbt());
    assert_eq!(COUNTER.get(&mut reloaded, Holder::Level), Ok(42));
    assert_eq!(SYNCED.get(&mut reloaded, Holder::Level), Ok(9));
    assert_eq!(reloaded.to_nbt().get(&"unknown".into()), Some(&Tag::Int(5)));

    // A map with saved data of its own keeps it beside what is read over it.
    let mut own = Attachments::from_nbt([("kept".into(), Tag::Int(1))].into());
    own.read_saved_over([("unknown".into(), Tag::Int(5))].into());
    let nbt = own.to_nbt();
    assert_eq!(nbt.get(&"kept".into()), Some(&Tag::Int(1)));
    assert_eq!(nbt.get(&"unknown".into()), Some(&Tag::Int(5)));
}

#[test]
fn empty_and_new_maps_need_no_saved_backing_allocation() {
    let mut map = Attachments::default();
    assert!(map.raw.is_none());
    COUNTER.set(&mut map, Holder::Level, 1).unwrap();
    assert!(map.raw.is_none());
    COUNTER.remove(&mut map, Holder::Level).unwrap();
    assert!(map.raw.is_none());
    assert!(Attachments::from_nbt(Compound::new()).raw.is_none());
}
#[test]
fn shared_bindings_and_map_snapshots_keep_replaced_and_removed_values() {
    let mut map = Attachments::default();
    SYNCED.set(&mut map, Holder::Level, 1).unwrap();
    map.take_sync_changes();
    let loaded = Attachments::from_nbt(map.to_nbt());
    for mut map in [map, loaded] {
        let mut snapshot = map.clone();
        let entry = map.entry("test", "synced").unwrap().unwrap().clone();
        assert!(Arc::ptr_eq(
            &entry,
            snapshot.entry("test", "synced").unwrap().unwrap()
        ));
        let saved = snapshot.to_nbt();

        SYNCED.set(&mut map, Holder::Level, 2).unwrap();
        assert_eq!(entry.read(&SYNCED), Ok(&1));
        assert_eq!(SYNCED.get_existing(&mut map, Holder::Level), Ok(Some(2)));
        assert_eq!(SYNCED.remove(&mut map, Holder::Level), Ok(Some(2)));
        assert!(map.entry("test", "synced").unwrap().is_none());
        assert_eq!(entry.read(&SYNCED), Ok(&1));
        assert_eq!(
            SYNCED.get_existing(&mut snapshot, Holder::Level),
            Ok(Some(1))
        );
        assert_eq!(snapshot.to_nbt(), saved);
        assert!(snapshot.take_sync_changes().is_empty());
        assert_eq!(map.take_sync_changes(), [change("synced", None)]);
    }
}
#[test]
fn raw_read_cache_borrows_without_claiming_the_canonical_type_or_policy() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DECODES: AtomicUsize = AtomicUsize::new(0);
    struct NonClone(i32);
    let key = AttachmentType {
        namespace: "test",
        name: "counter",
        default: || panic!("a query must not create a default"),
        codec: Some(AttachmentCodec {
            encode: |_: &NonClone| panic!("a query must not encode"),
            decode: |saved| {
                DECODES.fetch_add(1, Ordering::Relaxed);
                decode(saved).map(NonClone)
            },
        }),
        copy_on_death: true,
        sync: true,
    };
    let mut original = Attachments::default();
    COUNTER.set(&mut original, Holder::Level, 42).unwrap();
    let saved = original.to_nbt();
    let mut map = Attachments::from_nbt(saved.clone());
    let snapshot = map.clone();
    assert!(Arc::ptr_eq(
        map.raw.as_ref().unwrap(),
        snapshot.raw.as_ref().unwrap()
    ));
    let entry = map.entry("test", "counter").unwrap().unwrap().clone();
    let value = entry.read(&key).unwrap();
    assert_eq!(value.0, 42);
    assert!(std::ptr::eq(value, entry.read(&key).unwrap()));
    assert!(std::ptr::eq(
        value,
        snapshot
            .entry("test", "counter")
            .unwrap()
            .unwrap()
            .read(&key)
            .unwrap()
    ));
    assert_eq!(DECODES.load(Ordering::Relaxed), 1);
    assert!(map.decoded("test", "counter").unwrap().is_none());
    assert_eq!(map.to_nbt(), saved);
    assert!(map.synced().is_empty());
    assert!(map.take_sync_changes().is_empty());
    assert!(
        map.copy_on_death()
            .unwrap()
            .entry("test", "counter")
            .unwrap()
            .is_none()
    );

    // Another query type gets its own borrowed cache; ordinary reads still decode raw.
    assert_eq!(entry.read(&COUNTER), Ok(&42));
    assert!(std::ptr::eq(value, entry.read(&key).unwrap()));
    assert_eq!(COUNTER.get_existing(&mut map, Holder::Level), Ok(Some(42)));
    let decoded = map.entry("test", "counter").unwrap().unwrap();
    assert!(matches!(
        decoded.read(&key),
        Err(AttachmentError::TypeMismatch)
    ));
    assert_eq!(map.to_nbt(), saved);
    assert!(map.take_sync_changes().is_empty());
    assert_eq!(entry.read(&key).unwrap().0, 42);
}
#[test]
fn query_reads_reject_invalid_policy_without_populating_the_cache() {
    let mut map = Attachments::default();
    map.apply_sync(change("synced", Some(9)));
    let invalid = AttachmentType {
        codec: None,
        ..SYNCED
    };
    let entry = map.entry("test", "synced").unwrap().unwrap();
    assert_eq!(
        entry.read(&invalid),
        Err(AttachmentError::InvalidSyncPolicy)
    );
    assert_eq!(entry.read(&SYNCED), Ok(&9));
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn failed_query_decodes_are_retried_without_changing_the_saved_binding() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    let key = AttachmentType {
        codec: Some(AttachmentCodec {
            encode,
            decode: |saved| {
                if ATTEMPTS.fetch_add(1, Ordering::Relaxed) == 0 {
                    Err(AttachmentError::Decode)
                } else {
                    decode(saved)
                }
            },
        }),
        ..SYNCED
    };
    let mut map = Attachments::default();
    map.apply_sync(change("synced", Some(9)));
    let saved = map.to_nbt();
    let entry = map.entry("test", "synced").unwrap().unwrap();
    assert_eq!(entry.read(&key), Err(AttachmentError::Decode));
    assert_eq!(entry.read(&key), Ok(&9));
    assert_eq!(entry.read(&key), Ok(&9));
    assert_eq!(ATTEMPTS.load(Ordering::Relaxed), 2);
    assert!(map.decoded("test", "synced").unwrap().is_none());
    assert_eq!(map.to_nbt(), saved);
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn sync_replacement_and_removal_leave_the_shared_old_entry_readable() {
    let mut map = Attachments::default();
    map.apply_sync(change("synced", Some(9)));
    let old = map.entry("test", "synced").unwrap().unwrap().clone();
    map.apply_sync(change("synced", Some(10)));
    assert_eq!(old.read(&SYNCED), Ok(&9));
    assert_eq!(SYNCED.get_existing(&mut map, Holder::Level), Ok(Some(10)));
    map.apply_sync(change("synced", None));
    assert_eq!(old.read(&SYNCED), Ok(&9));
    assert_eq!(SYNCED.get_existing(&mut map, Holder::Level), Ok(None));
}
#[test]
fn saved_values_round_trip_and_memory_values_do_not() {
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 42).unwrap();
    MEMORY.set(&mut map, Holder::Level, 8).unwrap();
    let mut loaded = Attachments::from_nbt(map.to_nbt());
    assert_eq!(COUNTER.get(&mut loaded, Holder::Level), Ok(42));
    assert_eq!(MEMORY.get(&mut loaded, Holder::Level), Ok(3));
    assert_eq!(COUNTER.remove(&mut loaded, Holder::Level), Ok(Some(42)));
    let mut reopened = Attachments::from_nbt(loaded.to_nbt());
    assert_eq!(COUNTER.get(&mut reopened, Holder::Level), Ok(0));
}
#[test]
fn untouched_saved_value_copies_on_respawn() {
    let keep = AttachmentType {
        namespace: "test",
        name: "keep",
        default: || 0,
        codec: Some(AttachmentCodec { encode, decode }),
        copy_on_death: true,
        sync: false,
    };
    let mut original = Attachments::default();
    keep.set(&mut original, Holder::Level, 42).unwrap();
    COUNTER.set(&mut original, Holder::Level, 5).unwrap();
    let loaded = Attachments::from_nbt(original.to_nbt());
    let mut respawned = loaded.copy_on_death().unwrap();
    assert_eq!(keep.get(&mut respawned, Holder::Level), Ok(42));
    assert_eq!(COUNTER.get(&mut respawned, Holder::Level), Ok(0));
}
#[test]
fn existing_reads_leave_an_absent_value_absent() {
    let mut map = Attachments::default();
    assert!(!COUNTER.has(&mut map, Holder::Level).unwrap());
    assert_eq!(COUNTER.get_existing(&mut map, Holder::Level), Ok(None));
    assert!(!COUNTER.has(&mut map, Holder::Level).unwrap());
    assert_eq!(map.to_nbt(), Compound::new());
    assert_eq!(COUNTER.get(&mut map, Holder::Level), Ok(0));
    assert!(COUNTER.has(&mut map, Holder::Level).unwrap());
    assert_ne!(map.to_nbt(), Compound::new());
    COUNTER.set(&mut map, Holder::Level, 5).unwrap();
    assert_eq!(COUNTER.get_existing(&mut map, Holder::Level), Ok(Some(5)));
}
#[test]
fn existing_read_decodes_a_saved_value_without_changing_it() {
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 42).unwrap();
    MEMORY.set(&mut map, Holder::Level, 8).unwrap();
    let saved = map.to_nbt();
    let mut loaded = Attachments::from_nbt(saved.clone());
    assert!(COUNTER.has(&mut loaded, Holder::Level).unwrap());
    assert_eq!(
        COUNTER.get_existing(&mut loaded, Holder::Level),
        Ok(Some(42))
    );
    assert_eq!(loaded.to_nbt(), saved);
    assert!(!MEMORY.has(&mut loaded, Holder::Level).unwrap());
    assert_eq!(MEMORY.get_existing(&mut loaded, Holder::Level), Ok(None));
}
#[test]
fn unknown_and_invalid_values_survive_a_failed_decode() {
    let saved: Compound = [(
        JavaString::from("test"),
        Tag::Compound(
            [
                (
                    JavaString::from("counter"),
                    Tag::Compound([(JavaString::from("value"), Tag::String("bad".into()))].into()),
                ),
                (JavaString(vec![0xd800]), Tag::Compound(Compound::new())),
            ]
            .into(),
        ),
    )]
    .into();
    let mut map = Attachments::from_nbt(saved.clone());
    let old = map.entry("test", "counter").unwrap().unwrap().clone();
    assert_eq!(old.read(&COUNTER), Err(AttachmentError::Decode));
    assert!(COUNTER.has(&mut map, Holder::Level).unwrap());
    assert_eq!(
        COUNTER.get_existing(&mut map, Holder::Level),
        Err(AttachmentError::Decode)
    );
    assert_eq!(
        COUNTER.get(&mut map, Holder::Level),
        Err(AttachmentError::Decode)
    );
    assert_eq!(map.to_nbt(), saved);
    assert_eq!(
        COUNTER.remove(&mut map, Holder::Level),
        Err(AttachmentError::Decode)
    );
    assert_eq!(
        COUNTER.remove(&mut map, Holder::Level),
        Ok(None),
        "removed all the same"
    );
    assert_eq!(old.read(&COUNTER), Err(AttachmentError::Decode));
}
#[test]
fn synced_set_and_remove_report_the_last_state_once() {
    let mut map = Attachments::default();
    SYNCED.set(&mut map, Holder::Level, 1).unwrap();
    SYNCED.set(&mut map, Holder::Level, 2).unwrap();
    SYNCED.remove(&mut map, Holder::Level).unwrap();
    assert_eq!(map.take_sync_changes(), [change("synced", None)]);
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn default_creation_is_synced_and_a_later_read_is_not() {
    let mut map = Attachments::default();
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(7));
    assert_eq!(map.take_sync_changes(), [change("synced", Some(7))]);
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(7));
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn unsynced_types_report_no_changes() {
    let mut map = Attachments::default();
    COUNTER.set(&mut map, Holder::Level, 1).unwrap();
    COUNTER.remove(&mut map, Holder::Level).unwrap();
    COUNTER.sync_data(&mut map, Holder::Level).unwrap();
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn sync_without_a_codec_is_refused() {
    let broken = AttachmentType {
        namespace: "test",
        name: "broken",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: true,
    };
    let mut map = Attachments::default();
    assert_eq!(
        broken.get(&mut map, Holder::Level),
        Err(AttachmentError::InvalidSyncPolicy)
    );
    assert_eq!(
        broken.set(&mut map, Holder::Level, 1),
        Err(AttachmentError::InvalidSyncPolicy)
    );
    assert_eq!(
        broken.sync_data(&mut map, Holder::Level),
        Err(AttachmentError::InvalidSyncPolicy)
    );
    assert!(map.take_sync_changes().is_empty());
}
#[test]
fn a_saved_sync_flag_puts_undecoded_values_in_the_snapshot() {
    let mut map = Attachments::default();
    SYNCED.set(&mut map, Holder::Level, 5).unwrap();
    COUNTER.set(&mut map, Holder::Level, 6).unwrap();
    let saved = map.to_nbt();
    let Some(Tag::Compound(names)) = saved.get(&"test".into()) else {
        panic!("namespace saved");
    };
    let Some(Tag::Compound(envelope)) = names.get(&"synced".into()) else {
        panic!("entry saved");
    };
    assert_eq!(envelope.get(&"sync".into()), Some(&Tag::Byte(1)));
    let loaded = Attachments::from_nbt(saved);
    assert_eq!(loaded.synced(), [change("synced", Some(5))]);
}
#[test]
fn applied_changes_decode_through_the_codec_and_removals_clear() {
    let mut map = Attachments::default();
    map.apply_sync(change("synced", Some(9)));
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(9));
    map.apply_sync(change("synced", None));
    assert_eq!(SYNCED.get(&mut map, Holder::Level), Ok(7));
}
#[test]
fn original_player_reads_never_store_defaults_or_decoded_values() {
    struct One(Attachments);
    impl AttachmentHost for One {
        fn attachments(
            &mut self,
            _: Holder,
            _: AttachmentAccess,
        ) -> Result<&mut Attachments, AttachmentError> {
            Ok(&mut self.0)
        }
    }
    let mut host = One(Attachments::default());
    let holder = Holder::OriginalPlayer(1);
    assert_eq!(COUNTER.get(&mut host, holder), Ok(0));
    assert_eq!(COUNTER.has(&mut host, holder), Ok(false));
    assert_eq!(COUNTER.get_existing(&mut host, holder), Ok(None));
    for write in [
        AttachmentWrite::Set,
        AttachmentWrite::Default,
        AttachmentWrite::Decoded,
    ] {
        assert_eq!(
            AttachmentStore::store(
                &mut host,
                holder,
                "test",
                "counter",
                Arc::new(9i32),
                AttachmentForm {
                    encoded: None,
                    policy: COUNTER.policy(),
                    write,
                }
            ),
            Err(AttachmentError::MissingHolder),
        );
    }
    host.0.apply_sync(change("counter", Some(42)));
    assert_eq!(COUNTER.get_existing(&mut host, holder), Ok(Some(42)));
    assert_eq!(COUNTER.get_existing(&mut host, holder), Ok(Some(42)));
}

#[test]
fn sync_data_reports_the_current_value() {
    struct One(Attachments);
    impl AttachmentHost for One {
        fn attachments(
            &mut self,
            _: Holder,
            _: AttachmentAccess,
        ) -> Result<&mut Attachments, AttachmentError> {
            Ok(&mut self.0)
        }
    }
    let mut host = One(Attachments::default());
    SYNCED.set(&mut host, Holder::Level, 4).unwrap();
    host.0.take_sync_changes();
    SYNCED.sync_data(&mut host, Holder::Level).unwrap();
    assert_eq!(host.0.take_sync_changes(), [change("synced", Some(4))]);
}

#[test]
fn read_only_holder_reads_without_caching_and_refuses_writes_before_callbacks() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DEFAULTS: AtomicUsize = AtomicUsize::new(0);
    static ENCODES: AtomicUsize = AtomicUsize::new(0);

    fn count_default() -> i32 {
        DEFAULTS.fetch_add(1, Ordering::Relaxed);
        99
    }
    fn count_encode(v: &i32) -> Result<Compound, AttachmentError> {
        ENCODES.fetch_add(1, Ordering::Relaxed);
        let mut out = Compound::new();
        out.insert("v".into(), Tag::Int(*v));
        Ok(out)
    }
    fn decode_i32(c: &Compound) -> Result<i32, AttachmentError> {
        match c.get(&JavaString::from("v")) {
            Some(Tag::Int(v)) => Ok(*v),
            _ => Err(AttachmentError::Decode),
        }
    }

    const TRACKED: AttachmentType<i32> = AttachmentType {
        namespace: "ro_test",
        name: "tracked",
        default: count_default,
        codec: Some(AttachmentCodec {
            encode: count_encode,
            decode: decode_i32,
        }),
        copy_on_death: false,
        sync: true,
    };
    const UNSYNCED: AttachmentType<i32> = AttachmentType {
        namespace: "ro_test",
        name: "unsynced",
        default: count_default,
        codec: None,
        copy_on_death: false,
        sync: false,
    };
    const SAVED_ONLY: AttachmentType<i32> = AttachmentType {
        namespace: "ro_test",
        name: "saved",
        default: count_default,
        codec: Some(AttachmentCodec {
            encode: count_encode,
            decode: decode_i32,
        }),
        copy_on_death: false,
        sync: false,
    };

    struct RoHost {
        level: Attachments,
        victim: Attachments,
        victim_holder: Holder,
    }
    impl AttachmentHost for RoHost {
        fn attachments(
            &mut self,
            holder: Holder,
            _: AttachmentAccess,
        ) -> Result<&mut Attachments, AttachmentError> {
            if holder == Holder::Level {
                Ok(&mut self.level)
            } else {
                Err(AttachmentError::MissingHolder)
            }
        }
        fn read_only_attachments(&self, holder: Holder) -> Option<&Attachments> {
            (holder == self.victim_holder).then_some(&self.victim)
        }
    }

    let victim_holder = Holder::Entity(77);
    let mut victim = Attachments::default();
    TRACKED.set(&mut victim, victim_holder, 42).unwrap();
    // Save and reload SAVED_ONLY so it is present only in saved (not decoded) form.
    let mut raw = Attachments::default();
    SAVED_ONLY.set(&mut raw, victim_holder, 13).unwrap();
    let saved_nbt = raw.to_nbt();
    let saved_map = Attachments::from_nbt(saved_nbt);
    // Merge saved_map's saved compound into victim via save/load round-trip on a separate map.
    let mut host = RoHost {
        level: Attachments::default(),
        victim,
        victim_holder,
    };

    DEFAULTS.store(0, Ordering::Relaxed);
    ENCODES.store(0, Ordering::Relaxed);

    // Reads on decoded value succeed.
    assert_eq!(TRACKED.has(&mut host, victim_holder), Ok(true));
    assert_eq!(TRACKED.get_existing(&mut host, victim_holder), Ok(Some(42)));
    assert_eq!(TRACKED.get(&mut host, victim_holder), Ok(42));
    assert_eq!(
        TRACKED.with_decoded(&mut host, victim_holder, |v| v.copied()),
        Ok(Some(42))
    );

    // Absent value: has=false, get_existing=None, remove=Ok(None), get=ReadOnlyHolder without default.
    assert_eq!(UNSYNCED.has(&mut host, victim_holder), Ok(false));
    assert_eq!(UNSYNCED.get_existing(&mut host, victim_holder), Ok(None));
    assert_eq!(UNSYNCED.remove(&mut host, victim_holder), Ok(None));
    assert_eq!(
        UNSYNCED.get(&mut host, victim_holder),
        Err(AttachmentError::ReadOnlyHolder)
    );
    assert_eq!(UNSYNCED.sync_data(&mut host, victim_holder), Ok(()));

    // Writes on read-only holder refuse with ReadOnlyHolder without calling encode or mutating.
    assert_eq!(
        TRACKED.set(&mut host, victim_holder, 100),
        Err(AttachmentError::ReadOnlyHolder)
    );
    assert_eq!(
        TRACKED.remove(&mut host, victim_holder),
        Err(AttachmentError::ReadOnlyHolder)
    );
    assert_eq!(
        TRACKED.sync_data(&mut host, victim_holder),
        Err(AttachmentError::ReadOnlyHolder)
    );
    assert_eq!(TRACKED.get_existing(&mut host, victim_holder), Ok(Some(42)));
    assert_eq!(DEFAULTS.load(Ordering::Relaxed), 0);
    assert_eq!(ENCODES.load(Ordering::Relaxed), 0);

    // Saved-only value decodes without caching or calling encode.
    host.victim = saved_map;
    assert_eq!(SAVED_ONLY.has(&mut host, victim_holder), Ok(true));
    assert_eq!(
        SAVED_ONLY.get_existing(&mut host, victim_holder),
        Ok(Some(13))
    );
    assert_eq!(
        SAVED_ONLY.with_decoded(&mut host, victim_holder, |v| v.copied()),
        Ok(None)
    );
    assert_eq!(ENCODES.load(Ordering::Relaxed), 0);

    // Level holder stays writable.
    assert_eq!(TRACKED.set(&mut host, Holder::Level, 7), Ok(()));
    assert_eq!(TRACKED.get_existing(&mut host, Holder::Level), Ok(Some(7)));
}
