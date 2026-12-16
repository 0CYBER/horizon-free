//! Cross-dimension world-border lookups on region workers (#24883).
//!
//! A region worker owns only its own dimension, so `levels.parked` is empty;
//! syncing every open dimension's border via `copy_clock_from` and the global
//! tick snapshot ensures `portal_plan` and `border_of` clamp to the target
//! dimension's border rather than falling back to the worker's own border.

use super::*;
use crate::game::game_tests::tests::server_game;
use crate::game::regions::{RegionLink, SetShared, Spares};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64};

/// Opens a server game with both Overworld (size `ow_size`) and Nether (size
/// `nether_size`), with `active_dim` in place and the other parked, and builds
/// a single-dimension region worker in `active_dim` synced via `copy_clock_from`.
fn server_and_worker<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
    active_dim: Dim,
    ow_size: f64,
    nether_size: f64,
) -> (Game<'a>, Box<Game<'static>>) {
    let mut server = server_game(resources);
    server.border.set_center([0.0, 0.0]);
    server.border.set_size(ow_size);

    let mut nether = server.open_level(Dim::Nether).expect("open nether level");
    nether.border.set_center([0.0, 0.0]);
    nether.border.set_size(nether_size);
    server.levels.parked.insert(Dim::Nether, nether);

    if active_dim == Dim::Nether {
        server.enter_level(Dim::Nether).expect("enter nether");
    }

    let res = server.static_resources();
    let mut worker = Box::new(
        crate::game::integrated::server_game(
            res,
            server.pack.clone(),
            server.options.clone(),
            server.settings.clone(),
        )
        .expect("build worker game"),
    );
    worker.regions.worker = true;
    worker.dim = active_dim;
    worker.regions.global = Arc::clone(&server.regions.global);
    worker.regions.tasks = Arc::clone(&server.regions.tasks);
    worker.copy_clock_from(&server);

    assert!(
        worker.levels.parked.is_empty(),
        "region workers hold only their own dimension"
    );
    (server, worker)
}

#[test]
#[ignore = "daily"]
fn nether_region_worker_portal_plan_clamps_to_overworld_border() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (_server, worker) = server_and_worker(&mut resources, Dim::Nether, 100_000.0, 5_000.0);

        let plan = worker.portal_plan(
            BlockPos::new(1042, 64, -288),
            Vec3::new(1042.5, 64.0, -287.5),
            0.6,
            1.8,
            false,
        );
        assert_eq!(plan.dim, Dim::Overworld);
        assert_eq!(plan.approximate.x, 8340);
        assert_eq!(plan.approximate.z, -2300);
    });
}

#[test]
#[ignore = "daily"]
fn overworld_region_worker_portal_plan_clamps_to_nether_border() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (_server, worker) =
            server_and_worker(&mut resources, Dim::Overworld, 100_000.0, 5_000.0);

        let plan = worker.portal_plan(
            BlockPos::new(23430, 64, 1377),
            Vec3::new(23430.0, 64.0, 1377.0),
            0.6,
            1.8,
            false,
        );
        assert_eq!(plan.dim, Dim::Nether);
        assert_eq!(plan.approximate.x, 2499);
        assert_eq!(plan.approximate.z, 172);
    });
}

#[test]
#[ignore = "daily"]
fn region_worker_border_of_tracks_global_updates_and_spares_clears_it() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (mut server, mut worker) =
            server_and_worker(&mut resources, Dim::Nether, 100_000.0, 5_000.0);

        assert_eq!(worker.border_of(Dim::Nether).size(), 5_000.0);
        assert_eq!(worker.border_of(Dim::Overworld).size(), 100_000.0);

        // Give the worker a region link so `read_global` ingests snapshots.
        let spares = Arc::new(Spares::default());
        worker.regions.link = Some(RegionLink {
            shared: Arc::new(SetShared::default()),
            id: 1,
            spares: Arc::clone(&spares),
            ids: Arc::new(AtomicU64::new(1)),
            pool: Arc::new(AtomicU32::new(1)),
        });

        // Server updates the parked Overworld border and publishes a new global tick.
        server
            .levels
            .parked
            .get_mut(&Dim::Overworld)
            .expect("parked overworld")
            .border
            .set_size(20_000.0);
        server.publish_global();
        worker.read_global();

        assert_eq!(worker.border_of(Dim::Overworld).size(), 20_000.0);
        assert_eq!(worker.border_of(Dim::Nether).size(), 5_000.0);

        // Returning the worker to the spare pool clears synced dimension borders.
        spares.give(worker);
        let recycled = spares.take().expect("recycled spare");
        assert!(recycled.regions.dim_borders.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn region_worker_dimension_registry_includes_synced_dimensions() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let mut resources = None;
        let (_server, mut worker) =
            server_and_worker(&mut resources, Dim::Nether, 100_000.0, 5_000.0);
        worker
            .native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);

        assert!(worker.levels.parked.is_empty());
        let entries = worker
            .registry_entries("minecraft:dimension")
            .expect("dimension registry available on worker");
        let names: Vec<String> = entries.iter().map(ToString::to_string).collect();
        assert!(
            names.iter().any(|id| id == "minecraft:the_nether"),
            "worker's own dimension must be listed: {names:?}"
        );
        assert!(
            names.iter().any(|id| id == "minecraft:overworld"),
            "synced open dimension must be listed on worker: {names:?}"
        );
        assert_eq!(
            names.len(),
            names
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            "dimension entries must be deduplicated: {names:?}"
        );
        assert!(worker.registry_has_entry("minecraft:dimension", "minecraft:overworld"));
        assert!(worker.registry_has_entry("minecraft:dimension", "minecraft:the_nether"));
        assert!(!worker.registry_has_entry("minecraft:dimension", "minecraft:nonexistent"));
    });
}
