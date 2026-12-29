use super::*;
use horizon_mod_runtime::attachments::{Holder, index::AttachmentIndex};
use std::sync::{Arc, Mutex};
fn guest(conn: u32) -> Guest {
    let (tx, _) = std::sync::mpsc::channel();
    Guest::new(
        super::super::Joined {
            conn,
            uuid: u128::from(conn) + 100,
            name: format!("guest{conn}"),
            properties: vec![],
            info: horizon_protocol::packets::configuration::ClientInformation::new(8),
            brand: "horizon".into(),
            sender: super::super::PlayerSender::new(tx, Default::default()),
            latency: Default::default(),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        conn as i32 + 10,
        [0.0, 64.0, 0.0],
        8,
    )
}
fn check(list: &GuestList) {
    for (index, guest) in list.iter().enumerate() {
        assert_eq!(list.connection_index(guest.conn), Some(index));
        assert_eq!(
            list.identity_index(guest.uuid, guest.entity_id as u32),
            Some(index)
        );
        assert_eq!(list.uuid_index(guest.uuid), Some(index));
    }
}

#[test]
fn uuid_index_and_lock_free_written_tracking_match_linear_scan() {
    let mut list = GuestList::default();
    for conn in 0..500_u32 {
        list.push(guest(conn));
    }
    check(&list);

    // Verify O(1) uuid_index matches linear scan across insert, replace, remove, reverse.
    list.insert(0, guest(900));
    check(&list);
    let _ = list.replace(10, guest(901));
    check(&list);
    let _ = list.remove(250);
    check(&list);
    list.reverse();
    check(&list);

    // Verify lock-free drain_written fast path returns nothing when clean, then yields edited rows.
    let mut seen = Vec::new();
    list.drain_written(|place, g| seen.push((place, g.conn)));
    assert!(seen.is_empty());

    let layout_before = list.layout();
    list.update(0, |g| g.position[0] += 1.0);
    assert_eq!(list.layout(), layout_before);
    list.drain_written(|place, g| seen.push((place, g.conn)));
    assert_eq!(seen.len(), 1);
    seen.clear();
    list.drain_written(|place, g| seen.push((place, g.conn)));
    assert!(seen.is_empty());

    // Benchmark: 20,000 UUID lookups over 500 guests (linear scan vs O(1) uuid_index).
    let queries: Vec<u128> = (0..500_u32).map(|c| u128::from(c) + 100).collect();
    let t0 = std::time::Instant::now();
    let mut acc_lin = 0usize;
    for _ in 0..40 {
        for &u in &queries {
            if let Some(i) = list.iter().position(|g| g.uuid == u) {
                acc_lin = acc_lin.wrapping_add(i);
            }
        }
    }
    let dt_lin = t0.elapsed();

    let t1 = std::time::Instant::now();
    let mut acc_idx = 0usize;
    for _ in 0..40 {
        for &u in &queries {
            if let Some(i) = list.uuid_index(u) {
                acc_idx = acc_idx.wrapping_add(i);
            }
        }
    }
    let dt_idx = t1.elapsed();
    assert_eq!(acc_lin, acc_idx);
    eprintln!(
        "BENCH guest_list uuid lookup (20k queries / 500 guests): linear={:.3}ms indexed={:.3}ms speedup={:.2}x",
        dt_lin.as_secs_f64() * 1e3,
        dt_idx.as_secs_f64() * 1e3,
        dt_lin.as_secs_f64() / dt_idx.as_secs_f64().max(1e-9),
    );
}
const VALUE: horizon_mod_runtime::attachments::AttachmentType<i32> =
    horizon_mod_runtime::attachments::AttachmentType {
        namespace: "guest_test",
        name: "value",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: false,
    };

#[test]
fn canonical_attachment_retirement_does_not_wait_for_removed_records_or_clones() {
    for action in ["remove", "replace", "retain", "clear", "drop", "update"] {
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let key = ("guest_test".into(), "value".into());
        let mut player = guest(1);
        VALUE
            .set(&mut player.attachments, Holder::Level, 7)
            .unwrap();
        player.attachments.bind_index(&index, player.uuid);
        let mut saved = player.attachments.clone();
        let before = index.lock().unwrap().snapshot(&key);
        let mut list = GuestList::default();
        list.push(player);
        drop(saved.clone());
        assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
        let mut removed = match action {
            "remove" => Some(list.remove(0)),
            "replace" => Some(list.replace(0, guest(2))),
            "retain" => {
                list.retain(|_| false);
                None
            }
            "clear" => {
                list.clear();
                None
            }
            "drop" => {
                drop(std::mem::take(&mut list));
                None
            }
            "update" => {
                list.update(0, |g| *g = guest(2));
                None
            }
            _ => unreachable!(),
        };
        if let Some(player) = &mut removed {
            VALUE
                .set(&mut player.attachments, Holder::Level, 9)
                .unwrap();
        }
        assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
        assert_eq!(before[0].entry.read(&VALUE), Ok(&7));
        assert_eq!(VALUE.get_existing(&mut saved, Holder::Level), Ok(Some(7)));
    }
}

#[test]
fn identity_edits_retire_only_the_retained_old_attachment_registration() {
    for field in ["connection", "uuid", "entity"] {
        for replace_registration in [false, true] {
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let key = ("guest_test".into(), "value".into());
            let mut player = guest(1);
            VALUE
                .set(&mut player.attachments, Holder::Level, 7)
                .unwrap();
            let old = player.attachments.bind_index(&index, player.uuid);
            let mut table = crate::join_seq::residency::table::EntityTable::new(Default::default());
            let mut list = GuestList::default();
            list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
            list.push(player);
            list.update(0, |g| {
                match field {
                    "connection" => g.conn = 9,
                    "uuid" => g.uuid = 909,
                    _ => g.entity_id = 19,
                }
                if replace_registration {
                    g.attachments = Default::default();
                    VALUE.set(&mut g.attachments, Holder::Level, 9).unwrap();
                    g.attachments.bind_index(&index, g.uuid);
                }
            });
            let entries = index.lock().unwrap().snapshot(&key);
            assert!(
                !old.unregister(),
                "old binding already retired: {field}, replacement={replace_registration}"
            );
            if replace_registration {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].entry.read(&VALUE), Ok(&9));
            } else {
                assert!(entries.is_empty(), "{field}");
            }
            assert!(
                table
                    .server_admitted_identity(list[0].entity_id as u32, |at| resident(&list, at))
                    .is_some()
            );
        }
    }
}

#[test]
fn displaced_updates_retire_retained_owners() {
    for action in ["replace", "swap", "capture", "connection", "unwind"] {
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let key = ("guest_test".into(), "value".into());
        let mut player = guest(1);
        VALUE
            .set(&mut player.attachments, Holder::Level, 7)
            .unwrap();
        player.attachments.bind_index(&index, player.uuid);
        let mut list = GuestList::default();
        list.push(player);
        let mut retained = guest(2);
        match action {
            "replace" => retained = list.update(0, |g| std::mem::replace(g, guest(2))),
            "swap" => list.update(0, |g| std::mem::swap(g, &mut retained)),
            "capture" => list.update_all(|g| retained = std::mem::replace(g, guest(2))),
            "connection" => {
                retained = list
                    .update_connection(1, |g| std::mem::replace(g, guest(2)))
                    .unwrap()
            }
            "unwind" => {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    list.update(0, |g| {
                        std::mem::swap(g, &mut retained);
                        panic!("fixture")
                    })
                }));
            }
            _ => unreachable!(),
        }
        assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
        VALUE
            .set(&mut retained.attachments, Holder::Level, 9)
            .unwrap();
        assert!(index.lock().unwrap().snapshot(&key).is_empty(), "{action}");
    }
}

#[test]
fn a_save_take_moves_canonical_binding_and_destruction_retires_it() {
    let index = Arc::new(Mutex::new(AttachmentIndex::default()));
    let key = ("guest_test".into(), "value".into());
    let mut player = guest(1);
    VALUE
        .set(&mut player.attachments, Holder::Level, 7)
        .unwrap();
    let binding = player.attachments.bind_index(&index, player.uuid);
    let mut list = GuestList::default();
    list.push(player);
    let player = list.take_for_save(0);
    assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
    list.insert(0, player);
    assert!(binding.unregister(), "the move did not replace the binding");
    list.attachments_mut(1).unwrap().bind_index(&index, 101);
    let mut borrowed = std::mem::take(&mut **list.attachments_mut(1).unwrap());
    let player = list.take_for_save(0);
    drop(player);
    VALUE.set(&mut borrowed, Holder::Level, 9).unwrap();
    assert!(index.lock().unwrap().snapshot(&key).is_empty());
}

#[test]
fn connectionless_actors_do_not_expand_the_material_body_index() {
    let mut list = GuestList::default();
    list.push(guest(1));
    for conn in 2..=257 {
        let mut fake = guest(conn);
        fake.kind = crate::lan::guest::GuestKind::Fake;
        list.push(fake);
    }
    assert_eq!(
        list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        list.simulation_indexed_iter()
            .map(|(i, g)| (i, g.conn))
            .collect::<Vec<_>>(),
        [(0, 1)]
    );
    list.reverse();
    assert_eq!(
        list.simulation_iter().map(|g| g.conn).collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        list.simulation_indexed_iter()
            .map(|(i, g)| (i, g.conn))
            .collect::<Vec<_>>(),
        [(256, 1)]
    );
    list.remove(256);
    assert_eq!(list.simulation_iter().count(), 0);
    check(&list);
}

#[test]
fn a_panicking_retain_preserves_surviving_lookup_indexes() {
    let mut list = GuestList::default();
    list.extend([guest(1), guest(2), guest(3)]);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        list.retain(|row| match row.conn {
            1 => false,
            2 => panic!("retain predicate failed"),
            _ => true,
        });
    }));
    assert!(result.is_err());
    assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [2, 3]);
    assert_eq!(list.connection_index(1), None);
    assert_eq!(list.identity_index(101, 11), None);
    check(&list);
    assert_eq!(
        list.simulation_indexed_iter()
            .map(|(i, g)| (i, g.conn))
            .collect::<Vec<_>>(),
        [(0, 2), (1, 3)]
    );
}

#[test]
fn membership_changes_keep_both_indexes_and_iteration_order() {
    let mut list = GuestList::default();
    list.extend([guest(1), guest(2), guest(3)]);
    check(&list);
    let removed = list.remove(1);
    check(&list);
    assert_eq!(list.connection_index(2), None);
    assert_eq!(list.identity_index(102, 12), None);
    assert_eq!(list.iter().map(|g| g.conn).collect::<Vec<_>>(), [1, 3]);
    list.insert(1, removed);
    check(&list);
    list.replace(0, guest(4));
    check(&list);
    assert_eq!(list.connection_index(1), None);
    list.reverse();
    check(&list);
    list.update(0, |guest| {
        guest.placed = true;
        guest.position[0] = 42.0;
    });
    check(&list);
    list.retain(|g| g.conn != 2);
    check(&list);
    assert_eq!(list.connection_index(2), None);
    assert_eq!(list.identity_index(102, 12), None);
    list.clear();
    assert!(list.is_empty());
    assert_eq!(list.connection_index(3), None);
    assert_eq!(list.identity_index(103, 13), None);
}

fn resident(
    list: &GuestList,
    at: crate::join_seq::residency::table::Location,
) -> Option<crate::join_seq::residency::table::SourceEntity<u32>> {
    use crate::join_seq::residency::{Source, table::SourceEntity};
    let Source::Guest(conn) = at.source else {
        return None;
    };
    let guest = &list[list.connection_index(conn)?];
    (guest.residency.location() == Some(at)).then_some(SourceEntity {
        id: guest.entity_id as u32,
        value: conn,
    })
}

#[test]
fn actual_guest_loans_keep_cold_profile_identity_and_retire_before_id_reuse() {
    use crate::join_seq::residency::{
        Journal,
        table::{EntityLookup, EntityTable},
    };
    let mut list = GuestList::default();
    let mut table = EntityTable::new(Journal::default());
    list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
    list.extend([guest(1), guest(2)]);
    list.update(1, |g| g.kind = crate::lan::guest::GuestKind::Fake);
    assert!(!list[0].placed);
    let (original, state, details) = table
        .server_admitted_identity(11, |at| resident(&list, at))
        .unwrap();
    assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
    assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
    let held = list.take_for_save(0);
    let (at, state, details) = table
        .server_admitted_identity(11, |at| resident(&list, at))
        .unwrap();
    assert_eq!(at, original);
    assert_eq!(state, EntityLookup::Taken);
    assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
    assert!(matches!(
        table.server_entity_lookup(12, |at| resident(&list, at)),
        EntityLookup::Found { value: 2, .. }
    ));
    list.insert(1, held);
    assert!(
        matches!(table.server_entity_lookup(11, |at| resident(&list, at)), EntityLookup::Found { location, value: 1 } if location == original)
    );
    drop(list.take_for_save(1));
    assert_eq!(
        table.server_entity_lookup::<()>(11, |_| panic!("retired guest must not resolve")),
        EntityLookup::Missing
    );
    list.update(0, |g| {
        g.entity_id = 11;
        g.uuid = 909;
    });
    let (replacement, state, details) = table
        .server_admitted_identity(11, |at| resident(&list, at))
        .unwrap();
    assert_ne!(replacement.join, original.join);
    assert!(matches!(state, EntityLookup::Found { value: 2, .. }));
    assert_eq!(details.known_uuid, Some([0, 0, 0, 909]));
    assert_eq!(
        table.server_entity_lookup::<()>(12, |_| panic!("old key must retire")),
        EntityLookup::Missing
    );
    list.clear();
    assert_eq!(
        table.server_entity_lookup::<()>(11, |_| panic!("cleared guest must not resolve")),
        EntityLookup::Missing
    );
    assert!(table.end_tick().is_ok());
}

#[test]
fn pending_guest_admits_once_and_a_real_saved_record_rebinds_after_epoch_reset() {
    use crate::join_seq::residency::{
        Journal,
        table::{EntityLookup, EntityTable},
    };
    let mut list = GuestList::default();
    let mut pending = guest(1);
    pending.entity_id = 0;
    let join = pending.residency.join();
    let mut table = EntityTable::new(Journal::default());
    list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
    list.push(pending);
    assert_eq!(
        table.server_entity_lookup::<()>(0, |_| panic!("pending id is not admitted")),
        EntityLookup::Missing
    );
    list.update(0, |g| g.entity_id = 31);
    let (at, state, details) = table
        .server_admitted_identity(31, |at| resident(&list, at))
        .unwrap();
    assert_eq!(at.join, join);
    assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
    assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
    let saved = list.take_for_save(0);
    table.reset();
    list.bind_residency(&table.producer(), |_| mod_api::DimensionKey::OVERWORLD);
    list.push(saved);
    let (at, state, details) = table
        .server_admitted_identity(31, |at| resident(&list, at))
        .unwrap();
    assert_eq!(at.join, join);
    assert!(matches!(state, EntityLookup::Found { value: 1, .. }));
    assert_eq!(details.known_uuid, Some([0, 0, 0, 101]));
    assert!(table.end_tick().is_ok());
}

#[test]
fn key_and_kind_changes_repair_lookups_before_return_and_after_unwind() {
    let mut list = GuestList::default();
    list.extend([guest(1), guest(2)]);
    list.update(0, |row| {
        row.conn = 9;
        row.uuid = 900;
        row.entity_id = 90;
        row.kind = crate::lan::guest::GuestKind::Fake;
    });
    assert_eq!(list.connection_index(1), None);
    assert_eq!(list.identity_index(101, 11), None);
    assert_eq!(list.connection_index(9), Some(0));
    assert_eq!(list.identity_index(900, 90), Some(0));
    assert_eq!(
        list.simulation_iter()
            .map(|row| row.conn)
            .collect::<Vec<_>>(),
        [2]
    );
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        list.update(0, |row| {
            *row = guest(3);
            panic!("mutation fixture");
        });
    }));
    assert!(failed.is_err());
    assert_eq!(list.connection_index(9), None);
    assert_eq!(list.identity_index(900, 90), None);
    assert_eq!(list.connection_index(3), Some(0));
    assert_eq!(
        list.simulation_iter()
            .map(|row| row.conn)
            .collect::<Vec<_>>(),
        [3, 2]
    );
}

/// Every entity id any row has (and a few nobody has), asked with and without a condition, gets the walk's
/// answer.
fn check_entities(list: &GuestList) {
    let mut ids: Vec<i32> = list.iter().map(|g| g.entity_id).collect();
    ids.extend([-7, 0, 1_000_000]);
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let first = list.iter().position(|g| g.entity_id == id);
        assert_eq!(list.entity_row(id, |_| true), first, "entity {id}");
        let odd = |g: &Guest| g.conn % 2 == 1;
        let wanted = list.iter().position(|g| g.entity_id == id && odd(g));
        assert_eq!(list.entity_row(id, odd), wanted, "odd conn of entity {id}");
        assert_eq!(
            list.find_entity(id, |_| true).map(|g| g.conn),
            first.map(|row| list[row].conn)
        );
    }
}

#[test]
fn the_entity_index_finds_the_rows_a_walk_finds() {
    let mut list = GuestList::default();
    for conn in 0..40_u32 {
        list.push(guest(conn));
    }
    check_entities(&list);
    // Rows sharing one id: the walk answers, also with a condition that skips the first.
    list.update(5, |g| g.entity_id = 0);
    list.update(9, |g| g.entity_id = 0);
    list.update(12, |g| g.entity_id = 0);
    check_entities(&list);
    list.update(5, |g| g.entity_id = 77);
    check_entities(&list);
    list.insert(3, guest(100));
    check_entities(&list);
    let _ = list.replace(10, guest(101));
    check_entities(&list);
    let _ = list.remove(20);
    check_entities(&list);
    let _ = list.remove(list.len() - 1);
    check_entities(&list);
    let last = list.take_for_save(list.len() - 1);
    check_entities(&list);
    list.push(last);
    check_entities(&list);
    list.reverse();
    check_entities(&list);
    list.retain(|g| g.conn % 3 != 0);
    check_entities(&list);
    list.clear();
    check_entities(&list);
    assert_eq!(list.entity_row(10, |_| true), None);
}

/// The rows the name index gives for `name`, and what a walk of every row comparing names finds.
fn named(list: &GuestList, name: &str) -> (Vec<usize>, Vec<usize>) {
    let walked = list
        .iter()
        .enumerate()
        .filter(|(_, g)| g.name.eq_ignore_ascii_case(name))
        .map(|(index, _)| index)
        .collect();
    (list.name_indexes(name).collect(), walked)
}

/// Every row's name, in any case, and some names nobody has, answered as the walk answers.
fn check_names(list: &GuestList) {
    let mut probes: Vec<String> = list.iter().map(|g| g.name.clone()).collect();
    probes.extend(list.iter().map(|g| g.name.to_ascii_uppercase()));
    probes.extend(["nobody".to_owned(), String::new(), "GUEST1".to_owned()]);
    for probe in &probes {
        let (indexed, walked) = named(list, probe);
        assert_eq!(indexed, walked, "{probe}");
    }
    assert_eq!(list.name_keys.len(), list.len());
}

/// The name index answers as a walk of every row does, in row order, through every way the rows change:
/// joins, the last row leaving and coming back, a row leaving from the middle, retain, insert, replace, swap,
/// reverse, renames (in case only, to a new name, to another row's name), an edit of an indexed key, and clear.
#[test]
fn the_name_index_finds_the_rows_a_walk_finds() {
    let mut list = GuestList::default();
    for conn in 0..12_u32 {
        list.push(guest(conn));
        check_names(&list);
    }
    // Two rows with one name.
    list.push(guest(3));
    check_names(&list);
    let last = list.len() - 1;
    let back = list.take_for_save(last);
    check_names(&list);
    list.push(back);
    check_names(&list);
    let _ = list.remove(4);
    check_names(&list);
    list.retain(|g| g.conn != 7);
    check_names(&list);
    list.insert(1, guest(40));
    check_names(&list);
    let _ = list.replace(2, guest(41));
    check_names(&list);
    list.swap(0, 3);
    check_names(&list);
    list.reverse();
    check_names(&list);
    list.update(0, |g| g.name = g.name.to_ascii_uppercase());
    check_names(&list);
    list.update(1, |g| g.name = "Renamed".into());
    check_names(&list);
    let other = list[2].name.to_ascii_lowercase();
    list.update(3, |g| g.name = other.clone());
    check_names(&list);
    let found: Vec<usize> = list.name_indexes(&other.to_ascii_uppercase()).collect();
    assert!(found.contains(&2) && found.contains(&3), "{found:?}");
    list.update(1, |g| g.name.make_ascii_lowercase());
    check_names(&list);
    list.update(1, |g| g.name.push('x'));
    check_names(&list);
    list.update_all(|g| {
        if g.conn % 2 == 0 {
            g.name = format!("All{}", g.conn);
        }
    });
    check_names(&list);
    list.update(0, |g| {
        g.conn = 900;
        g.name = "Moved".into();
    });
    check_names(&list);
    list.clear();
    check_names(&list);
    assert!(list.names.is_empty());
    list.push(guest(1));
    check_names(&list);
}

/// 10 000 joins, each followed by a lookup of the newcomer by name in another case (every join runs commands
/// by name): the newcomer is the only row of its name.
#[test]
fn ten_thousand_joins_find_each_newcomer_by_name() {
    let mut list = GuestList::default();
    for conn in 0..10_000_u32 {
        list.push(guest(conn));
        let upper = list[conn as usize].name.to_ascii_uppercase();
        assert!(list.name_indexes(&upper).eq([conn as usize]));
    }
}

#[test]
fn a_name_has_one_key_in_every_ascii_case() {
    let long = "L".repeat(40);
    let names: Vec<&str> = vec![
        "Notch",
        "x",
        "",
        "Steve_1",
        "a_name_of_exactly_sixteen",
        &long,
    ];
    for name in &names {
        assert_eq!(
            name_key(name),
            name_key(&name.to_ascii_uppercase()),
            "{name}"
        );
        assert_eq!(
            name_key(name),
            name_key(&name.to_ascii_lowercase()),
            "{name}"
        );
    }
    let keys: std::collections::HashSet<u64> = names.iter().map(|n| name_key(n)).collect();
    assert_eq!(
        keys.len(),
        names.len(),
        "distinct names have distinct keys here"
    );
    // A trailing NUL is another name, not padding.
    assert_ne!(name_key("ab"), name_key("ab\0"));
}

/// An edit that leaves the name alone (`update_nameless`) writes what `update` writes, with the name index and
/// every other index as they were.
#[test]
fn a_nameless_edit_writes_as_update_does_and_leaves_the_name_index_alone() {
    let mut nameless = GuestList::default();
    let mut plain = GuestList::default();
    for conn in 1..=6_u32 {
        nameless.push(guest(conn));
        plain.push(guest(conn));
    }
    let write = |g: &mut Guest| {
        g.sneaking = !g.sneaking;
        g.input = 33;
        g.last_action_tick = g.last_action_tick.wrapping_add(7);
    };
    for _ in 0..5 {
        for index in [0, 3, 5] {
            nameless.update_nameless(index, write);
            plain.update(index, write);
        }
        check_names(&nameless);
        check_names(&plain);
        for index in 0..nameless.len() {
            assert_eq!(nameless[index].sneaking, plain[index].sneaking);
            assert_eq!(nameless[index].input, plain[index].input);
            assert_eq!(
                nameless[index].last_action_tick,
                plain[index].last_action_tick
            );
        }
    }
    // The indexes still find every row, by connection and name.
    for (index, guest) in nameless.iter().enumerate() {
        assert_eq!(nameless.connection_index(guest.conn), Some(index));
        assert!(
            nameless
                .name_indexes(&guest.name.to_ascii_uppercase())
                .any(|row| row == index)
        );
    }
    // A nameless edit is a write all the same.
    nameless.drain_written(|_, _| {});
    nameless.update_nameless(1, |g| g.sneaking = !g.sneaking);
    let mut written = Vec::new();
    nameless.drain_written(|row, _| written.push(row));
    assert_eq!(written, [1]);
}

/// An edit that renames a row through `update_nameless` is a mistake the debug build catches.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "update_nameless changed the name")]
fn a_nameless_edit_that_renames_is_caught() {
    let mut list = GuestList::default();
    list.push(guest(1));
    list.update_nameless(0, |g| g.name = "Renamed".into());
}

thread_local! {
    static KEY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The dimension key the residency tests bind: the nether and the end by name, a name longer
/// than 64 bytes as the end too, the rest the overworld. Counts its calls.
fn counted_key(id: &str) -> mod_api::DimensionKey {
    KEY_CALLS.with(|calls| calls.set(calls.get() + 1));
    match id {
        "minecraft:the_nether" => mod_api::DimensionKey::NETHER,
        "minecraft:the_end" => mod_api::DimensionKey::END,
        _ if id.len() > 64 => mod_api::DimensionKey::END,
        _ => mod_api::DimensionKey::OVERWORLD,
    }
}

/// An edit that leaves a guest's dimension name as it was does not resolve the name to a key
/// (a hundred thousand edits a tick at 6000 players), and one that changes it rebinds the
/// guest's residency to the new key: a short name, a long one, and back.
#[test]
fn an_edit_resolves_the_dimension_only_when_the_name_changed() {
    let journal = crate::join_seq::residency::Journal::default();
    let mut list = GuestList::default();
    list.extend((0..6_u32).map(guest));
    list.bind_residency(&journal, counted_key);
    let owner = |list: &GuestList, i: usize| list[i].residency.location().unwrap().owner.dimension;
    assert!((0..6).all(|i| owner(&list, i) == mod_api::DimensionKey::OVERWORLD));

    KEY_CALLS.with(|calls| calls.set(0));
    list.update_all(|g| g.position[0] += 1.0);
    // The same name written again (a fresh handle of it, not a self-assignment).
    list.update(3, |g| {
        g.dimension = horizon_core::LevelName::new(g.dimension.as_str())
    });
    list.update_where(
        |g| g.conn < 4,
        |g| g.dimension = "minecraft:overworld".into(),
    );
    assert_eq!(KEY_CALLS.with(std::cell::Cell::get), 0);

    list.update(2, |g| g.dimension = "minecraft:the_nether".into());
    assert_eq!(owner(&list, 2), mod_api::DimensionKey::NETHER);
    assert!(
        (0..6)
            .filter(|&i| i != 2)
            .all(|i| owner(&list, i) == mod_api::DimensionKey::OVERWORLD)
    );

    // The same name again, in a new string: no new key.
    KEY_CALLS.with(|calls| calls.set(0));
    list.update(2, |g| {
        g.dimension = String::from("minecraft:the_nether").into()
    });
    assert_eq!(KEY_CALLS.with(std::cell::Cell::get), 0);
    assert_eq!(owner(&list, 2), mod_api::DimensionKey::NETHER);

    // A long name: a change to and from it is still seen.
    let long = format!("pack:{}", "d".repeat(80));
    list.update(4, |g| g.dimension = long.as_str().into());
    assert_eq!(owner(&list, 4), mod_api::DimensionKey::END);
    list.update(4, |g| g.position[2] += 1.0);
    assert_eq!(owner(&list, 4), mod_api::DimensionKey::END);
    list.update(4, |g| g.dimension = "minecraft:overworld".into());
    assert_eq!(owner(&list, 4), mod_api::DimensionKey::OVERWORLD);

    // Back from the nether, and into the end by a new value.
    list.update(2, |g| g.dimension = "".into());
    assert_eq!(owner(&list, 2), mod_api::DimensionKey::OVERWORLD);
    list.update(2, |g| g.dimension = "minecraft:the_end".into());
    assert_eq!(owner(&list, 2), mod_api::DimensionKey::END);
    check(&list);
}

/// `update_where` and `update_with` edit exactly the rows they pick, in join order, and note
/// no write for the rows they leave alone (a pass that changes nothing marks nothing written).
#[test]
fn update_where_edits_only_the_rows_it_picks() {
    let mut list = GuestList::default();
    for conn in 0..20_u32 {
        list.push(guest(conn));
    }
    list.drain_written(|_, _| {});
    let mut order = Vec::new();
    list.update_where(
        |g| g.conn % 4 == 1,
        |g| {
            order.push(g.conn);
            g.position[0] += 1.0;
        },
    );
    assert_eq!(order, [1, 5, 9, 13, 17]);
    assert!(
        list.iter()
            .all(|g| (g.position[0] == 1.0) == (g.conn % 4 == 1))
    );
    let mut written = Vec::new();
    list.drain_written(|place, g| written.push((place, g.conn)));
    assert_eq!(written, [(1, 1), (5, 5), (9, 9), (13, 13), (17, 17)]);
    check(&list);

    // Nothing picked: nothing written, nothing edited.
    list.update_where(|_| false, |_| unreachable!());
    let mut any = false;
    list.drain_written(|_, _| any = true);
    assert!(!any);

    // `update_with` hands each picked row what the finder worked out.
    let mut asked = 0;
    list.update_with(
        |g| {
            asked += 1;
            (g.conn < 3).then_some(f64::from(g.conn) * 10.0)
        },
        |g, y| g.position[1] = y,
    );
    assert_eq!(asked, 20);
    assert_eq!(list[1].position[1], 10.0);
    assert_eq!(list[2].position[1], 20.0);
    assert_eq!(list[3].position[1], 64.0);

    // An edit that changes an indexed key still reindexes, as `update` does.
    list.update_where(|g| g.conn == 7, |g| g.conn = 700);
    assert_eq!(list.connection_index(700), Some(7));
    assert_eq!(list.connection_index(7), None);
}

#[test]
fn snapshotted_connections_resolve_to_the_current_first_guest() {
    let mut list = GuestList::default();
    list.extend([guest(1), guest(2), guest(3), guest(4)]);
    let conns: Vec<_> = list.iter().map(|g| g.conn).collect();

    list.remove(1);
    list.remove(1);
    let mut replacement = guest(5);
    replacement.conn = 3;
    list.push(replacement);
    list.update(0, |g| g.conn = 4);

    let resolved: Vec<_> = conns
        .into_iter()
        .map(|conn| list.connection_index(conn).map(|i| list[i].entity_id))
        .collect();
    assert_eq!(resolved, [None, None, Some(15), Some(11)]);
}

#[test]
fn duplicate_keys_keep_first_match_after_supported_reorders_and_replacement() {
    let mut list = GuestList::default();
    list.extend([guest(1), guest(2), guest(1)]);
    list.swap(0, 1);
    assert_eq!(list.connection_index(1), Some(1));
    assert_eq!(list.identity_index(101, 11), Some(1));
    list.update(0, |row| *row = guest(1));
    assert_eq!(list.connection_index(1), Some(0));
    list.remove(0);
    assert_eq!(list.connection_index(1), Some(0));
    list.replace(0, guest(4));
    assert_eq!(list.connection_index(1), Some(1));
    list.update_all(|row| row.position[0] += 1.0);
    assert!(list.iter().all(|row| row.position[0] == 1.0));
    assert_eq!(list.connection_index(1), Some(1));
}

#[test]
fn count_aware_uuid_and_conn_indexes_handle_duplicates_and_match_linear_scan() {
    let mut list = GuestList::default();

    // Duplicate UUID (42): row 0 unplaced, row 2 placed.
    let mut g0 = guest(1);
    g0.uuid = 42;
    g0.placed = false;

    let mut g1 = guest(2);
    g1.uuid = 99;
    g1.placed = true;

    let mut g2 = guest(3);
    g2.uuid = 42;
    g2.placed = true;

    // Duplicate conn (0, e.g. fake actors): row 3 unplaced, row 4 placed.
    let mut g3 = guest(0);
    g3.uuid = 1001;
    g3.placed = false;

    let mut g4 = guest(0);
    g4.uuid = 1002;
    g4.placed = true;

    list.extend([g0, g1, g2, g3, g4]);

    assert_eq!(list.uuid_row_info(42), Some((0, 2)));
    assert_eq!(list.uuid_row_info(99), Some((1, 1)));
    assert_eq!(list.uuid_row_info(777), None);
    assert_eq!(list.uuid_index(42), Some(0));
    assert_eq!(list.find_index_by_uuid(42, |g| g.placed), Some(2));
    assert_eq!(list.find_index_by_uuid(42, |g| !g.placed), Some(0));
    assert_eq!(list.find_by_uuid(42, |g| g.placed).map(|g| g.conn), Some(3));
    assert_eq!(list.find_index_by_uuid(99, |g| g.placed), Some(1));
    assert_eq!(list.find_index_by_uuid(99, |g| !g.placed), None);

    // `update_by_uuid` updates the first matching row (row 2), not row 0.
    assert_eq!(
        list.update_by_uuid(
            42,
            |g| g.placed,
            |g| {
                g.moved = true;
                g.conn
            }
        ),
        Some(3)
    );
    assert!(!list[0].moved);
    assert!(list[2].moved);

    assert_eq!(list.connection_row_info(0), Some((3, 2)));
    assert_eq!(list.connection_index(0), Some(3));
    assert_eq!(list.find_index_by_conn(0, |g| g.placed), Some(4));
    assert_eq!(
        list.find_by_conn(0, |g| g.placed).map(|g| g.uuid),
        Some(1002)
    );
    assert_eq!(list.find_index_by_conn(0, |g| !g.placed), Some(3));
    assert_eq!(list.find_index_by_conn(2, |g| g.placed), Some(1));
    assert_eq!(list.find_index_by_conn(2, |g| !g.placed), None);

    // Removing row 0 drops UUID 42 count back to 1 (O(1) fast path).
    let _ = list.remove(0);
    assert_eq!(list.uuid_row_info(42), Some((1, 1)));
    assert_eq!(list.find_index_by_uuid(42, |g| g.placed), Some(1));
    assert_eq!(list.find_index_by_uuid(42, |g| !g.placed), None);
    assert_eq!(list.connection_row_info(0), Some((2, 2)));
    assert_eq!(list.find_index_by_conn(0, |g| g.placed), Some(3));
}
