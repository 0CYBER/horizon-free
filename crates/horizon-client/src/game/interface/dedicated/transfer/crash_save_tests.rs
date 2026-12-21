use super::*;
use crate::game::lan_particles::tests::test_hub;
use crate::game::{lan::write_arrival_progress, stats};
use horizon_client::advancements::Tree;
use horizon_client::lan::{guest::Guest, hub::Hub, playerdata};
use horizon_client::{advancements::Progress, items::ItemStack, save};
use horizon_core::nbt::Tag;
use std::fs;
use std::path::Path;

const UUID: u128 = 1;
const ARRIVAL: [f64; 3] = [9.5, 68.0, 7.5];

fn commit_arrival(
    hub: &mut Hub,
    world: &Path,
    uuid: u128,
    id: u128,
    write_records: impl FnOnce(&Guest) -> Result<(), String>,
) -> Result<(String, bool), String> {
    let index = hub.imported_arrival(uuid, id)?;
    let guest = hub.guests.take_for_save(index);
    let written = playerdata::save_now_disk(&guest, world, hub.provenance_on())
        .and_then(|()| write_records(&guest));
    finish_arrival(hub, index, guest, id, written)
}

fn reopen(world: &Path, arrived: bool, advanced: bool, jumps: i32) {
    let uuid = [0, 0, 0, 1];
    let path = playerdata::path(world, UUID);
    let tag = save::read_player_dat(&path).unwrap();
    assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
    assert_eq!(
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "dat"))
            .count(),
        1
    );
    let (mut fresh, _near, _far) = test_hub("restart", vec![], None);
    fresh.guests.update(0, |guest| {
        assert!(playerdata::load(guest, world, &Default::default()));
        assert_eq!(guest.dimension, "minecraft:overworld");
        assert_eq!(
            guest.position,
            if arrived { ARRIVAL } else { [5.0, 64.0, 5.0] }
        );
        let stacks: Vec<_> = guest
            .inventory
            .iter()
            .flatten()
            .map(|s| (&*s.item, s.count))
            .collect();
        if arrived {
            assert_eq!(stacks, [("minecraft:diamond", 7)]);
        } else {
            assert!(stacks.is_empty());
        }
    });
    let progress =
        stats::read_advancements_json(&stats::player_json(world, "advancements", uuid)).unwrap();
    assert_eq!(
        Progress::from_json(&progress).has("test:arrive", "visit"),
        advanced
    );
    let counters = stats::read_stats_json(&stats::player_json(world, "stats", uuid)).unwrap();
    assert_eq!(
        counters["stats"]["minecraft:custom"]["minecraft:jump"],
        jumps
    );
}

#[test]
fn handover_retries_each_interrupted_commit_before_source_release() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let data = world.join("test/advancement");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("arrive.json"),
        r#"{"criteria":{"visit":{"trigger":"minecraft:impossible"}}}"#,
    )
    .unwrap();
    let tree = Tree::load(world);
    let (mut source, _source_client, _source_peer) = test_hub("source", vec![], None);
    let (mut target, _target_client, _target_peer) = test_hub("target", vec![], None);
    let uuid = [0, 0, 0, 1];
    let mut previous = stats::Stats::default();
    previous.custom("jump", 1);
    let guest = &target.guests[0];
    playerdata::save_now(guest, world).unwrap();
    let write_json = |dir: &str, json: &Value| {
        stats::write_player_json(&stats::player_json(world, dir, uuid), json)
    };
    write_arrival_progress(&tree, guest, Some(&previous), write_json).unwrap();

    source.guests.update(0, |g| {
        g.position = ARRIVAL;
        g.inventory[0] = Some(ItemStack::new("minecraft:diamond", 7));
    });
    let records = arrivals::Records {
        advancements: json!({"test:arrive":{"criteria":{"visit":"2026-01-01 00:00:00 +0000"}}}),
        stats: json!({"stats":{"minecraft:custom":{"minecraft:jump":42}}}),
    };
    let record = arrivals::export_record(&mut source, 0, true, records).unwrap();
    target.guests.update(0, |g| {
        g.placed = false;
        g.held = true;
    });
    let attributes = horizon_world::attributes::entity::Catalog::from_json(&json!({
        "data_version": horizon_world::DATA_VERSION, "attributes": [], "entities": {}
    }))
    .unwrap();
    let imported = horizon_client::lan::import::import_player(
        &mut target,
        &attributes,
        &Default::default(),
        UUID,
        &json!({"record":record,"place":false}),
    )
    .unwrap();
    target.guests.update(0, |g| {
        g.advancements = Progress::from_json(imported.advancements.as_ref().unwrap());
    });
    let counters = stats::Stats::from_json(imported.stats.as_ref().unwrap());
    let id = imported.handover;
    let write = |g: &Guest| write_arrival_progress(&tree, g, Some(&counters), write_json);

    // Block the next staging path. Each retry advances one file. A restart
    // sees a new inventory with old progress, then old stats alone, even
    // though the proxy has received no confirmation. Choosing which server
    // owns those mixed generations after a crash needs a recovery contract.
    for (blocked, arrived, advanced) in [
        (
            playerdata::path(world, UUID).with_extension("dat_new"),
            false,
            false,
        ),
        (
            stats::player_json(world, "advancements", uuid).with_extension("json_new"),
            true,
            false,
        ),
        (
            stats::player_json(world, "stats", uuid).with_extension("json_new"),
            true,
            true,
        ),
    ] {
        fs::create_dir(&blocked).unwrap();
        assert!(commit_arrival(&mut target, world, UUID, id, write).is_err());
        fs::remove_dir(&blocked).unwrap();
        assert!(target.imported_arrival(UUID, id).is_ok());
        assert!(source.handover_of(UUID, id).is_ok());
        reopen(world, arrived, advanced, 1);
    }

    // All files landed, but the server stopped before placement.
    let stopped = commit_arrival(&mut target, world, UUID, id, |guest| {
        write(guest)?;
        Err("interrupted before placement".into())
    });
    assert_eq!(stopped.unwrap_err(), "interrupted before placement");
    assert!(target.imported_arrival(UUID, id).is_ok());
    assert!(source.handover_of(UUID, id).is_ok());
    reopen(world, true, true, 42);

    commit_arrival(&mut target, world, UUID, id, write).unwrap();
    let args = format!(
        "{} {}",
        horizon_protocol::crypto::uuid_string(UUID),
        arrivals::handover_text(id)
    );
    // A lost reply can be retried against this placement before release.
    assert_eq!(arrivals::confirm_args(&target, &args), Ok((UUID, id)));
    assert!(target.placed_arrival(UUID, id).is_some());
    assert!(source.handover_of(UUID, id).is_ok());
    reopen(world, true, true, 42);
    assert_eq!(
        arrivals::release_request(&mut source, &format!("{args} moved"))["ok"],
        true
    );
    assert!(!source.guests.iter().any(|g| g.uuid == UUID));
    assert_eq!(
        target
            .guests
            .iter()
            .filter(|g| g.uuid == UUID && g.placed)
            .count(),
        1
    );
    reopen(world, true, true, 42);
}

fn confirmation(
    uuid: u128,
) -> (
    horizon_client::control::Request,
    std::sync::mpsc::Receiver<String>,
) {
    let (send, receive) = std::sync::mpsc::channel();
    let line = format!(
        "player-confirm {} {}",
        horizon_protocol::crypto::uuid_string(uuid),
        arrivals::handover_text(uuid + 100)
    );
    (horizon_client::control::Request::new(line, send), receive)
}

#[test]
fn a_failed_batch_member_stays_held_and_its_queued_retry_follows_the_write() {
    use horizon_gameplay::lan::arrival_writes::Batch;

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let data = world.join("test/advancement");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("arrive.json"),
        r#"{"criteria":{"visit":{"trigger":"minecraft:impossible"}}}"#,
    )
    .unwrap();
    let tree = Tree::load(world);
    let (mut hub, _near, _far) = test_hub("arrival batch", vec![], None);
    hub.transfers = Some(arrivals::Transfers::new(Default::default()));
    let mut saves = playerdata::Autosaves::default();
    saves.enqueue(&hub.guests[0], world);
    hub.guests.update_all(|g| {
        g.placed = false;
        g.held = true;
        g.imported = true;
        g.arrival_handover = Some(g.uuid + 100);
        g.position = ARRIVAL;
        g.inventory[0] = Some(ItemStack::new("minecraft:diamond", 7));
    });
    let mut counters = stats::Stats::default();
    counters.custom("jump", 42);
    let (first, failed) = confirmation(1);
    let (second, success) = confirmation(2);
    let (retry, retried) = confirmation(1);
    let mut queue = [second, retry].into_iter();
    let mut next = None;
    let batch = Batch::take(&hub, first, &mut next, || queue.next())
        .ok()
        .unwrap();
    let blocked =
        stats::player_json(world, "stats", playerdata::uuid_ints(1)).with_extension("json_new");
    fs::create_dir_all(&blocked).unwrap();
    assert_eq!(saves.completed(true).len(), 1);
    let prepared = batch.prepare(&hub, &tree, |_| Some(&counters));
    assert!(failed.try_recv().is_err() && success.try_recv().is_err());
    prepared.write(world, |file| {
        file.finish(|uuid, id, _| Ok(hub.confirm_arrival(uuid, id)?), |_, _| {});
    });
    assert!(
        serde_json::from_str::<Value>(&failed.try_recv().unwrap()).unwrap()["error"].is_string()
    );
    assert_eq!(
        serde_json::from_str::<Value>(&success.try_recv().unwrap()).unwrap()["placed"],
        true
    );
    assert!(hub.imported_arrival(1, 101).is_ok());
    assert!(hub.placed_arrival(2, 102).is_some());
    assert!(retried.try_recv().is_err());
    assert!(stats::player_json(world, "stats", playerdata::uuid_ints(2)).is_file());

    fs::remove_dir(blocked).unwrap();
    let retry = next.unwrap();
    let args = retry.line.strip_prefix("player-confirm ").unwrap();
    let (uuid, id) = arrivals::confirm_args(&hub, args).unwrap();
    commit_arrival(&mut hub, world, uuid, id, |guest| {
        write_arrival_progress(&tree, guest, Some(&counters), |dir, json| {
            stats::write_player_json(
                &stats::player_json(world, dir, playerdata::uuid_ints(uuid)),
                json,
            )
        })
    })
    .unwrap();
    assert!(hub.placed_arrival(1, 101).is_some());
    assert_eq!(
        stats::read_stats_json(&stats::player_json(
            world,
            "stats",
            playerdata::uuid_ints(1)
        ))
        .unwrap()["stats"]["minecraft:custom"]["minecraft:jump"],
        42
    );

    // A later autosave must be the final file, with the arrival as its backup.
    hub.guests.update(0, |g| {
        g.inventory[0] = Some(ItemStack::new("minecraft:diamond", 9))
    });
    saves.enqueue(&hub.guests[0], world);
    assert_eq!(saves.completed(true).len(), 1);
    let path = playerdata::path(world, 1);
    for (file, count) in [(path.clone(), 9), (path.with_extension("dat_old"), 7)] {
        let tag = save::read_player_dat(&file).unwrap();
        let Some(Tag::List(items)) = tag.get("Inventory") else {
            panic!("missing inventory")
        };
        assert_eq!(items[0].get("count"), Some(&Tag::Int(count)));
    }
}

#[test]
fn stopping_mid_batch_rejects_remaining_members_and_leaves_them_held() {
    use horizon_gameplay::lan::arrival_writes::Batch;

    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let tree = Tree::load(world);
    let (mut hub, _near, _far) = test_hub("arrival stop", vec![], None);
    hub.transfers = Some(arrivals::Transfers::new(Default::default()));
    hub.guests.update_all(|g| {
        g.placed = false;
        g.held = true;
        g.imported = true;
        g.arrival_handover = Some(g.uuid + 100);
    });

    // Stopping after batch selection (for instance during autosave drain) skips writes
    // and leaves every member held.
    let (first, first_reply) = confirmation(1);
    let (second, second_reply) = confirmation(2);
    let mut queue = [second].into_iter();
    let mut next = None;
    let batch = Batch::take(&hub, first, &mut next, || queue.next())
        .ok()
        .unwrap();
    hub.transfers.as_mut().unwrap().stopping = true;
    batch.prepare(&hub, &tree, |_| None).write(world, |file| {
        file.finish(|uuid, id, _| Ok(hub.confirm_arrival(uuid, id)?), |_, _| {});
    });
    for reply in [first_reply, second_reply] {
        assert_eq!(
            serde_json::from_str::<Value>(&reply.try_recv().unwrap()).unwrap()["error"],
            arrivals::STOPPING
        );
    }
    assert!(!playerdata::path(world, 1).exists());
    assert!(!playerdata::path(world, 2).exists());
    assert!(hub.imported_arrival(1, 101).is_ok());
    assert!(hub.imported_arrival(2, 102).is_ok());

    // Stopping triggered by the first arrival's login hook prevents later batch members
    // from being placed while keeping already-committed retries admissible.
    hub.transfers.as_mut().unwrap().stopping = false;
    let (first, first_reply) = confirmation(1);
    let (second, second_reply) = confirmation(2);
    let (retry_first, _retry_reply) = confirmation(1);
    let mut queue = [second, retry_first].into_iter();
    let mut next = None;
    let batch = Batch::take(&hub, first, &mut next, || queue.next())
        .ok()
        .unwrap();
    let prepared = batch.prepare(&hub, &tree, |_| None);
    let mut stop_requested = false;
    let mut placed_hooks = Vec::new();
    prepared.write(world, |file| {
        if stop_requested {
            hub.transfers.as_mut().unwrap().stopping = true;
        }
        file.finish(
            |uuid, id, _| {
                let announced = hub.confirm_arrival(uuid, id)?;
                placed_hooks.push(uuid);
                stop_requested = true;
                Ok(announced)
            },
            |_, _| {},
        );
    });
    assert_eq!(
        serde_json::from_str::<Value>(&first_reply.try_recv().unwrap()).unwrap()["placed"],
        true
    );
    assert_eq!(
        serde_json::from_str::<Value>(&second_reply.try_recv().unwrap()).unwrap()["error"],
        arrivals::STOPPING
    );
    assert_eq!(placed_hooks, [1]);
    assert!(hub.placed_arrival(1, 101).is_some());
    assert!(hub.placed_arrival(2, 102).is_none());
    assert!(hub.imported_arrival(2, 102).is_ok());

    let retry = next.unwrap();
    let retry_args = retry.line.strip_prefix("player-confirm ").unwrap();
    assert_eq!(arrivals::confirm_args(&hub, retry_args), Ok((1, 101)));
    assert!(hub.placed_arrival(1, 101).is_some());
    let second_args = format!(
        "{} {}",
        horizon_protocol::crypto::uuid_string(2),
        arrivals::handover_text(102)
    );
    assert_eq!(
        arrivals::confirm_args(&hub, &second_args),
        Err(arrivals::STOPPING.into())
    );
}
