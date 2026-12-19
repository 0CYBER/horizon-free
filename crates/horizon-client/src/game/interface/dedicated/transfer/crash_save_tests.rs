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
