use super::*;
use crate::{
    containers::BlockEntity,
    enchant::Enchantments,
    items::{ItemStack, Items},
    lan::{
        menu::{Rules, Slots, input},
        playerdata,
        provenance::{dimension_id, maybe_disk_codec},
    },
};
use horizon_core::{
    nbt::Tag,
    provenance::{
        Alert, AlertKind, Flush, Held, Loaded, Location, Pass, Place, Policy, Sink, StackId,
    },
};
use std::{ops::Range, path::Path, time::Instant};

const CHEST: (i32, i32, i32) = (0, 64, 0);

struct ItemRules(Items);

impl Rules for ItemRules {
    fn items(&self) -> &Items {
        &self.0
    }

    fn enchantments(&self) -> &Enchantments {
        static ENCHANTMENTS: std::sync::LazyLock<Enchantments> =
            std::sync::LazyLock::new(crate::enchant::tests::sample);
        &ENCHANTMENTS
    }

    fn max_stack(&self, item: &str) -> u32 {
        match item {
            "minecraft:netherite_sword" | "minecraft:totem_of_undying" => 1,
            _ => 64,
        }
    }
}

#[derive(Default)]
struct Noop(std::sync::atomic::AtomicU64);

impl Sink for Noop {
    fn policy(&self) -> Policy {
        let mut policy = Policy::default();
        policy.track_stackables = true;
        policy
    }
    fn reserve(&self, count: u32) -> Range<u64> {
        let start = 1 + self.0.fetch_add(u64::from(count), Ordering::Relaxed);
        start..start + u64::from(count)
    }
    fn transaction(
        &self,
        _: &horizon_core::provenance::Transaction<'_>,
    ) -> horizon_core::provenance::Verdict {
        horizon_core::provenance::Verdict::Allow
    }
    fn census(&self, _: &horizon_core::provenance::Census<'_>) {}
    fn alerts(&self, _: &mut Vec<Alert>) {}
    fn flush(&self, _: Flush) {}
}

fn ledger(world: &Path) -> Arc<dyn Sink> {
    ledger_with_tracking(world, "all")
}

fn ledger_with_tracking(world: &Path, track: &str) -> Arc<dyn Sink> {
    let config = format!("[antidupe]\nenabled=true\ntrack='{track}'\nlog=''\ninstance=12\n");
    let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(&config, world) else {
        panic!("the test ledger did not open");
    };
    sink
}

struct Fixture {
    hub: Hub,
    world: World,
    rules: ItemRules,
    windows: Vec<i32>,
    out: Vec<std::sync::mpsc::Receiver<crate::lan::Out>>,
}

impl Fixture {
    fn new(sink: Option<Arc<dyn Sink>>, players: u32) -> Self {
        let mut sync = SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:menu".into(),
            horizon_protocol::registry::Ids::from_names(vec!["minecraft:generic_9x6".into()]),
        );
        let (mut hub, first) = hub_with_sync(sync);
        let mut out = vec![first];
        for conn in 2..=players {
            out.push(add_broadcast_test_guest(&mut hub, conn));
        }
        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let chest = (0..54)
            .map(|slot| {
                if slot == 53 {
                    return None;
                }
                Some(if slot % 3 == 0 {
                    ItemStack::new("minecraft:netherite_sword", 1)
                } else {
                    ItemStack::new("minecraft:diamond", 16)
                })
            })
            .collect::<Vec<_>>();
        world
            .block_entities
            .insert(CHEST, BlockEntity::Chest(chest.clone()));
        hub.set_provenance(sink);
        let mut windows = Vec::new();
        for index in 0..players as usize {
            hub.guests.update(index, |guest| {
                for (slot, item) in guest.inventory.iter_mut().enumerate() {
                    *item = Some(if slot % 2 == 0 {
                        ItemStack::new("minecraft:diamond", 24)
                    } else {
                        ItemStack::new("minecraft:netherite_sword", 1)
                    });
                }
            });
            let window = hub
                .open_menu_window(
                    index as u32 + 1,
                    "minecraft:generic_9x6",
                    None,
                    Tag::String("Chest".into()),
                    Some(CHEST),
                    Slots::Block(CHEST),
                    chest.clone(),
                    None,
                )
                .unwrap();
            windows.push(window);
        }
        Self {
            hub,
            world,
            rules: ItemRules(Items::empty()),
            windows,
            out,
        }
    }

    fn click(&mut self, player: usize, slot: i16, button: i8, input: i32) -> (u64, Vec<ItemStack>) {
        let packet = play::ContainerClick {
            container: self.windows[player],
            state: 0,
            slot,
            button,
            input,
            changed: Vec::new(),
            carried: None,
        };
        self.hub.ticks += 1;
        let start = Instant::now();
        let mut prepared = self
            .hub
            .prepare_click(player as u32 + 1, &packet, &self.world)
            .unwrap();
        let (outcome, observed) =
            self.hub
                .run_click_observed(&mut prepared, &packet, &self.rules, &self.world, |_| None);
        let drops = self
            .hub
            .finish_click(prepared, &packet, &mut self.world, outcome);
        if let Some(observed) = observed {
            observed.mark_reidentified_chunks(&mut self.world);
            let entities: Vec<_> = drops
                .iter()
                .enumerate()
                .map(|(n, _)| Some(10_000 + u128::from(self.hub.ticks) * 64 + n as u128))
                .collect();
            observed.record(&mut self.hub, &packet, &entities);
        }
        let elapsed = start.elapsed().as_nanos() as u64;
        for _ in self.out[player].try_iter() {}
        (elapsed, drops)
    }

    fn place(&self) -> Place {
        Place::Chunk {
            dim: dimension_id("minecraft:overworld"),
            cx: 0,
            cz: 0,
        }
    }

    fn census(&mut self, pass: Pass) {
        let place = self.place();
        let dim = dimension_id("minecraft:overworld");
        let tick = self.hub.ticks;
        let max = |stack: &ItemStack| self.rules.max_stack_of(stack);
        let (players, observer) = self.hub.provenance_parts();
        let mut observer = observer.unwrap();
        let mut view = observer.census_view(&max);
        for (slot, stack) in self
            .world
            .block_entities
            .get_mut(&CHEST)
            .unwrap()
            .slots_mut()
            .iter_mut()
            .enumerate()
        {
            view.slot(
                Location::Block {
                    dim,
                    pos: [0, 64, 0],
                    slot: slot as u16,
                },
                stack,
            );
        }
        let held = view.finish();
        observer.census(tick, pass, place, &held);
        players.update_all(|guest| {
            let mut view = observer.census_view(&max);
            view.player(guest, true, false);
            let held = view.finish();
            observer.census(tick, pass, Place::Player(guest.uuid), &held);
        });
    }

    fn alerts(&self) -> Vec<Alert> {
        let mut alerts = Vec::new();
        self.hub.provenance().unwrap().alerts(&mut alerts);
        alerts
    }

    fn canary(&mut self) {
        // Duplicate a tracked sword in the live view. The production hygiene pass
        // records the child's ancestry before giving it a distinct identity.
        let slots = self
            .world
            .block_entities
            .get_mut(&CHEST)
            .unwrap()
            .slots_mut();
        slots[1] = slots[0].clone();
        self.click(0, 2, 0, input::PICKUP);
        self.click(0, 2, 0, input::PICKUP);
    }

    fn round_trip(&mut self, world: &Path) {
        for guest in &self.hub.guests {
            assert!(playerdata::save_disk(guest, world, true));
        }
        let pos = CHEST;
        let tag = maybe_disk_codec(true, || {
            crate::save::block_entity_encode::encode(
                pos,
                self.world.block_entities.get(&pos).unwrap(),
                "minecraft:chest",
            )
        });
        let chest_file = world.join("chest.dat");
        crate::save::write_dat_durable(&chest_file, tag).unwrap();
        self.census(Pass::Save);
        self.census(Pass::Unload);
        let tag = crate::save::read_dat(&chest_file).unwrap();
        let (pos, chest) =
            maybe_disk_codec(true, || crate::save::decode_block_entity(&tag)).unwrap();
        self.world.block_entities.insert(pos, chest);
        self.hub.guests.update_all(|guest| {
            assert!(
                guest.carried.is_none(),
                "an autosave fixture left a cursor stack"
            );
            let uuid = guest.uuid;
            assert!(playerdata::load_disk(
                guest,
                world,
                &Default::default(),
                true
            ));
            assert_eq!(guest.uuid, uuid);
        });
        self.census(Pass::Load);
        self.hub.provenance().unwrap().flush(Flush::Save);
    }
}

#[test]
fn provenance_wire_slot_is_byte_identical_with_ids() {
    use horizon_protocol::{
        buf::{Codec, Writer},
        item::Slot,
    };
    let mut item = ItemStack::new("minecraft:bundle", 1);
    item.data_mut()
        .bundle_contents
        .push(ItemStack::new("minecraft:diamond", 3));
    let encode = |stack| {
        let wire = crate::lan::guest::stack_to_network(|_| 19, |_, _| None, &Some(stack));
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        w.data
    };
    let plain = encode(item.clone());
    item.stack_id = StackId::new(12, 1);
    item.data_mut().bundle_contents[0].stack_id = StackId::new(12, 2);
    assert_eq!(encode(item), plain);
    assert!(plain.len() > 5, "the nested component was encoded");
}

#[test]
fn provenance_player_file_persists_ids_but_export_and_disabled_load_drop_them() {
    let dir = tempfile::tempdir().unwrap();
    let (mut hub, _) = hub_with_a_guest();
    let id = StackId::new(12, 5);
    let child_id = StackId::new(12, 6);
    hub.guests.update(0, |guest| {
        let mut bundle = ItemStack::new("minecraft:bundle", 1);
        bundle.stack_id = id;
        let mut child = ItemStack::new("minecraft:diamond", 2);
        child.stack_id = child_id;
        bundle.data_mut().bundle_contents.push(child);
        guest.inventory[0] = Some(bundle);
    });
    let guest = &hub.guests[0];
    let exported = playerdata::player_tag(guest);
    assert!(!format!("{exported:?}").contains("horizon:stack_id"));
    assert!(playerdata::save_disk(guest, dir.path(), true));
    let restored = hub
        .guests
        .update(0, |guest| guest.inventory[0].take())
        .unwrap();
    assert!(restored.stack_id.same_id(id));
    for active in [false, true] {
        hub.guests.update(0, |guest| {
            assert!(playerdata::load_disk(
                guest,
                dir.path(),
                &Default::default(),
                active
            ));
            let bundle = guest.inventory[0].as_ref().unwrap();
            let child = &bundle.extra.as_ref().unwrap().bundle_contents[0];
            assert_eq!(bundle.stack_id.raw(), if active { id.raw() } else { 0 });
            assert_eq!(
                child.stack_id.raw(),
                if active { child_id.raw() } else { 0 }
            );
        });
    }
}

#[test]
fn provenance_closed_click_policy_detects_a_cloned_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger(dir.path())), 1);
    f.census(Pass::Load);
    f.canary();
    let alerts = f.alerts();
    assert!(
        alerts
            .iter()
            .any(|a| matches!(a.kind, AlertKind::LocationCollision)),
        "{alerts:?}"
    );
    let sword = |slot: usize| {
        f.world.block_entities.get(&CHEST).unwrap().slots()[slot]
            .as_ref()
            .map(|stack| stack.stack_id.raw())
            .unwrap()
    };
    assert_ne!(sword(0), sword(1));
}

#[test]
fn provenance_survival_storage_and_drops_round_trip_without_alerts() {
    use horizon_core::provenance::{Actor, Cause};
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger(dir.path())), 1);
    f.hub.guests.update(0, |guest| guest.inventory.fill(None));
    f.census(Pass::Load);
    let max = |stack: &ItemStack| f.rules.max_stack_of(stack);
    let before = f.hub.provenance_player_before(0, &max).unwrap();
    f.hub.guests.update(0, |guest| {
        guest.inventory[0] = Some(ItemStack::new("minecraft:netherite_sword", 1));
        guest.inventory[1] = Some(ItemStack::new("minecraft:diamond", 32));
    });
    f.hub.provenance_player_after(
        0,
        &max,
        Cause::Command,
        Some(Actor::Command { by: None }),
        &before,
        false,
        |_| {},
    );
    assert!(
        f.hub.guests[0].inventory[0]
            .as_ref()
            .unwrap()
            .stack_id
            .is_tracked()
    );
    assert!(f.click(0, 0, 0, input::QUICK_MOVE).1.is_empty());
    assert!(f.world.block_entities.get(&CHEST).unwrap().slots()[0].is_none());
    mixed_cycle(&mut f, 0, 1);

    let (_, mut drops) = f.click(0, 3, 1, input::THROW);
    assert_eq!(drops.len(), 1);
    let dropped = drops.pop().unwrap();
    let entity_id = 10_000 + u128::from(f.hub.ticks) * 64;
    let at = Location::Entity {
        uuid: entity_id,
        slot: 0,
    };
    let max = |stack: &ItemStack| f.rules.max_stack_of(stack);
    let mut before: Vec<Held> = f.hub.provenance_player_before(0, &max).unwrap();
    let host = f.hub.provenance_host_mut().unwrap();
    let mut view = host.snapshot(&max);
    let mut picked = dropped.clone();
    view.stack(at, &mut picked);
    before.extend(view.finish());
    drop(host);
    f.hub.guests.update(0, |guest| {
        assert!(guest.inventory[2].is_none());
        guest.inventory[2] = Some(picked);
    });
    f.hub
        .provenance_player_after(0, &max, Cause::Pickup, None, &before, false, |_| {});
    assert!(
        f.hub.guests[0].inventory[2]
            .as_ref()
            .unwrap()
            .stack_id
            .same_id(dropped.stack_id)
    );

    f.hub.container_closed(1, f.windows[0]);
    f.round_trip(dir.path());
    let items = f.world.block_entities.get(&CHEST).unwrap().slots().to_vec();
    f.windows[0] = f
        .hub
        .open_menu_window(
            1,
            "minecraft:generic_9x6",
            None,
            Tag::String("Chest".into()),
            Some(CHEST),
            Slots::Block(CHEST),
            items,
            None,
        )
        .unwrap();
    f.click(0, 1, 0, input::PICKUP);
    f.click(0, 1, 0, input::PICKUP);
    let alerts = f.alerts();
    assert!(alerts.is_empty(), "{alerts:?}");
}

fn percentiles(samples: &mut [u64]) -> (u64, u64, u64) {
    samples.sort_unstable();
    let at = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    (at(50), at(95), at(99))
}

fn mixed_cycle(f: &mut Fixture, player: usize, cycle: usize) -> [u64; 8] {
    let diamond = (cycle % 17 * 3 + 1) as i16;
    let sword = diamond - 1;
    let empty = 53;
    [
        f.click(player, sword, 1, input::SWAP).0,
        f.click(player, sword, 1, input::SWAP).0,
        f.click(player, diamond, 1, input::PICKUP).0,
        f.click(player, empty, 0, input::PICKUP).0,
        f.click(player, empty, 0, input::PICKUP).0,
        f.click(player, diamond, 0, input::PICKUP).0,
        f.click(player, sword, 0, input::PICKUP).0,
        f.click(player, sword, 0, input::PICKUP).0,
    ]
}

#[test]
#[ignore = "measures 8000 full chest clicks per sink"]
fn provenance_click_bench() {
    let dir = tempfile::tempdir().unwrap();
    for (name, sink) in [
        ("off", None),
        ("noop", Some(Arc::new(Noop::default()) as Arc<dyn Sink>)),
        ("ledger", Some(ledger(dir.path()))),
    ] {
        let mut f = Fixture::new(sink, 1);
        if f.hub.provenance_on() {
            f.census(Pass::Load);
        }
        for cycle in 0..100 {
            mixed_cycle(&mut f, 0, cycle);
        }
        let mut samples = Vec::with_capacity(8000);
        for cycle in 0..1000 {
            samples.extend(mixed_cycle(&mut f, 0, cycle));
        }
        let (p50, p95, p99) = percentiles(&mut samples);
        println!(
            "PROVENANCE_CLICK_BENCH {name} n={} p50_ns={p50} p95_ns={p95} p99_ns={p99}",
            samples.len()
        );
        if f.hub.provenance_on() {
            assert!(f.alerts().is_empty());
        }
    }
}

#[test]
#[ignore = "runs 56000 clean clicks and repeated durable census cycles"]
fn provenance_click_soak() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger(dir.path())), 4);
    f.census(Pass::Load);
    let start = Instant::now();
    let mut samples = Vec::with_capacity(56_000);
    let mut peak_wal = 0;
    let mut snapshot = 0;
    let mut compacted_wal = 0;
    let ledger_dir = dir.path().join("horizon-antidupe");
    let bytes = |name| ledger_dir.join(name).metadata().map_or(0, |m| m.len());
    for cycle in 0..7000 {
        samples.extend(mixed_cycle(&mut f, cycle % 4, cycle));
        if cycle % 250 == 249 {
            peak_wal = peak_wal.max(bytes("wal.log"));
            f.round_trip(dir.path());
            snapshot = bytes("snapshot.bin");
            compacted_wal = bytes("wal.log");
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let (p50, p95, p99) = percentiles(&mut samples);
    let clean = f.alerts();
    assert!(clean.is_empty(), "{clean:?}");
    let mut detected = 0;
    let mut injected_alerts = 0;
    for _ in 0..128 {
        f.canary();
        let alerts = f.alerts();
        injected_alerts += alerts.len();
        if alerts
            .iter()
            .any(|a| matches!(a.kind, AlertKind::LocationCollision))
        {
            detected += 1;
        }
    }
    assert_eq!(detected, 128);
    println!(
        "PROVENANCE_CLICK_SOAK ops={} ops_sec={:.3} p50_ns={p50} p95_ns={p95} p99_ns={p99} wal_peak_bytes={peak_wal} wal_after_flush_bytes={compacted_wal} snapshot_bytes={snapshot} clean_alerts={} injected_alerts={injected_alerts} injected_detected={detected}/128",
        samples.len(),
        samples.len() as f64 / elapsed,
        clean.len(),
    );
}

#[test]
fn provenance_persisted_duplicate_stackable_ids_are_observed_before_rekeying() {
    assert_persisted_duplicate_alerts("all", ItemStack::new("minecraft:diamond", 16));
}

#[test]
fn provenance_persisted_duplicate_unstackable_ids_alert_under_default_tracking() {
    assert_persisted_duplicate_alerts(
        "unstackable",
        ItemStack::new("minecraft:netherite_sword", 1),
    );
}

fn assert_persisted_duplicate_alerts(track: &str, mut stack: ItemStack) {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger_with_tracking(dir.path(), track)), 1);
    let id = StackId::from_raw(f.hub.provenance().unwrap().reserve(1).start);
    stack.stack_id = id;
    let chest = BlockEntity::Chest(vec![Some(stack.clone()), Some(stack)]);
    let encoded = maybe_disk_codec(true, || {
        crate::save::block_entity_encode::encode(CHEST, &chest, "minecraft:chest")
    });
    let (_, decoded) =
        maybe_disk_codec(true, || crate::save::decode_block_entity(&encoded)).unwrap();
    f.world.block_entities.insert(CHEST, decoded);
    f.census(Pass::Load);
    let alerts = f.alerts();
    assert!(
        alerts.iter().any(|alert| {
            matches!(alert.kind, AlertKind::LocationCollision) && alert.id.same_id(id)
        }),
        "{alerts:?}"
    );
    assert!(
        f.world
            .block_entities
            .get(&CHEST)
            .unwrap()
            .slots()
            .iter()
            .flatten()
            .all(|stack| stack.stack_id.same_id(id))
    );
}

#[test]
fn provenance_inventory_window_closes_conservation_and_skips_unchanged_clicks() {
    use horizon_core::provenance::Cause;
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger(dir.path())), 1);
    f.census(Pass::Load);
    let max = |stack: &ItemStack| f.rules.max_stack_of(stack);
    let cause = Cause::Click {
        menu: 0,
        mode: input::SWAP as u8,
    };
    let before = f.hub.provenance_player_before(0, &max).unwrap();
    f.hub.guests.update(0, |guest| guest.inventory.swap(0, 2));
    f.hub
        .provenance_player_after(0, &max, cause, None, &before, true, |_| {});
    assert!(f.alerts().is_empty());

    let before = f.hub.provenance_player_before(0, &max).unwrap();
    f.hub
        .guests
        .update(0, |guest| guest.inventory[0].as_mut().unwrap().count += 2);
    f.hub
        .provenance_player_after(0, &max, cause, None, &before, true, |_| {});
    assert!(
        f.alerts()
            .iter()
            .any(|a| matches!(a.kind, AlertKind::CountInflation))
    );
    let before = f.hub.provenance_player_before(0, &max).unwrap();
    f.hub.ticks += 1;
    f.hub
        .provenance_player_after(0, &max, cause, None, &before, true, |_| {});
    assert!(f.alerts().is_empty());

    let packet = play::ContainerClick {
        container: f.windows[0],
        state: 0,
        slot: -999,
        button: 0,
        input: input::QUICK_CRAFT,
        changed: Vec::new(),
        carried: None,
    };
    let mut prepared = f.hub.prepare_click(1, &packet, &f.world).unwrap();
    let (_, observed) =
        f.hub
            .run_click_observed(&mut prepared, &packet, &f.rules, &f.world, |_| None);
    assert!(observed.is_none());
}

#[test]
fn provenance_autosaved_death_drop_and_second_player_pickup_are_one_clean_identity() {
    use horizon_core::provenance::Cause;
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(Some(ledger(dir.path())), 2);
    f.census(Pass::Load);
    f.census(Pass::Save);
    f.hub.provenance().unwrap().flush(Flush::Save);
    let max = |stack: &ItemStack| f.rules.max_stack_of(stack);
    let death_before = f.hub.provenance_player_before(0, &max).unwrap();
    let mut sword = f
        .hub
        .guests
        .update(0, |guest| guest.inventory[1].take())
        .unwrap();
    let id = sword.stack_id;
    let at = Location::Entity { uuid: 993, slot: 0 };
    f.hub
        .provenance_player_after(0, &max, Cause::Drop, None, &death_before, false, |view| {
            view.stack(at, &mut sword);
        });
    let mut pickup_before = f.hub.provenance_player_before(1, &max).unwrap();
    let host = f.hub.provenance_host().unwrap();
    let mut entity = host.snapshot(&max);
    entity.stack(at, &mut sword);
    pickup_before.extend(entity.finish());
    drop(host);
    f.hub.guests.update(1, |guest| {
        guest.inventory[1] = Some(sword);
    });
    f.hub
        .provenance_player_after(1, &max, Cause::Pickup, None, &pickup_before, false, |_| {});
    assert!(
        f.hub.guests[1].inventory[1]
            .as_ref()
            .unwrap()
            .stack_id
            .same_id(id)
    );
    let alerts = f.alerts();
    assert!(alerts.is_empty(), "{alerts:?}");
}

#[test]
fn provenance_disabled_command_packet_is_byte_identical_and_enabled_tools_are_restricted() {
    use super::*;
    use horizon_protocol::packets::play::Clientbound;
    let mut sync = SyncData::empty();
    sync.commands = Some(crate::lan::commands::CommandTree {
        root: serde_json::json!({"type":"root","children":{"help":{"type":"literal","executable":true}}}),
    });
    let (mut hub, _) = hub_with_sync(sync);
    let tree = hub.sync.commands.as_ref().unwrap();
    for level in 0..=4 {
        let baseline = tree.packet_with_features(
            level,
            true,
            &hub.sync.builtin,
            &crate::lan::commands::with_session_tools(&hub.mod_commands.0),
            &hub.sync.features,
            &hub.rule_registry,
        );
        assert_eq!(
            Clientbound::Commands(hub.commands_packet(level)).encode(),
            Clientbound::Commands(baseline).encode(),
        );
        assert!(
            !hub.commands_packet(level)
                .nodes
                .iter()
                .any(|n| n.name == "antidupe")
        );
    }
    let root = tempfile::tempdir().unwrap();
    let horizon_core::provenance::Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
        "[antidupe]\nenabled=true\nalert_level=3\nlog=''",
        root.path(),
    ) else {
        panic!("expected active ledger")
    };
    hub.set_provenance(Some(sink));
    assert!(
        !hub.commands_packet(2)
            .nodes
            .iter()
            .any(|n| n.name == "antidupe")
    );
    let packet = hub.commands_packet(3);
    let tools = packet.nodes.iter().find(|n| n.name == "antidupe").unwrap();
    let names: Vec<_> = tools
        .children
        .iter()
        .map(|&child| packet.nodes[child as usize].name.as_str())
        .collect();
    assert_eq!(names, ["alerts", "status", "trace"]);
    let quarantine = tempfile::tempdir().unwrap();
    let horizon_core::provenance::Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
        "[antidupe]\nenabled=true\nmode='quarantine'\nalert_level=3\nlog=''",
        quarantine.path(),
    ) else {
        panic!("expected quarantine ledger")
    };
    hub.set_provenance(Some(sink));
    let packet = hub.commands_packet(3);
    let tools = packet.nodes.iter().find(|n| n.name == "antidupe").unwrap();
    let names: Vec<_> = tools
        .children
        .iter()
        .map(|&child| packet.nodes[child as usize].name.as_str())
        .collect();
    assert_eq!(
        names,
        ["alerts", "quarantine", "release", "status", "trace"]
    );
}

#[test]
fn provenance_history_report_reaches_only_the_requesting_connection() {
    use super::*;
    use crate::lan::provenance::ProvenanceRequester;
    use horizon_core::provenance::{Actor, Flush, Loaded, MintSource, Minted, Query};

    let dir = tempfile::tempdir().unwrap();
    let Loaded::Active(sink) =
        horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
    else {
        panic!("expected active ledger")
    };
    let id = StackId::from_raw(sink.reserve(1).start);
    sink.minted(&Minted {
        tick: 1,
        id,
        item: "minecraft:diamond_sword".into(),
        count: 1,
        source: MintSource::Command,
        actor: Actor::Server,
        at: Location::PlayerSlot { player: 1, slot: 0 },
    });
    sink.flush(Flush::Shutdown);
    drop(sink);

    let Loaded::Active(sink) =
        horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
    else {
        panic!("expected active ledger")
    };
    let (mut hub, requester) = hub_with_sync(SyncData::empty());
    let other = add_broadcast_test_guest(&mut hub, 2);
    for (index, uuid) in [1, 2].into_iter().enumerate() {
        hub.ops.insert(uuid, 3);
        hub.guests.update(index, |guest| guest.permission = 3);
    }
    hub.set_provenance(Some(sink));
    let result = hub
        .query_provenance(
            ProvenanceRequester::Guest { conn: 1, uuid: 1 },
            &Query::Trace(id),
        )
        .unwrap();
    assert!(!result.done);
    let started = std::time::Instant::now();
    loop {
        hub.drain_provenance_reports(|line| panic!("operator trace reached console: {line}"));
        if let Ok(crate::lan::Out::Packet(bytes)) = requester.try_recv() {
            let mut reader = horizon_protocol::buf::Reader::new(&bytes);
            let packet_id = reader.varint().unwrap();
            let play::Clientbound::SystemChat(chat) =
                play::Clientbound::decode(packet_id, &bytes[reader.position()..]).unwrap()
            else {
                panic!("trace reached requester in wrong packet");
            };
            assert!(
                crate::save::text(chat.content.get("text"))
                    .is_some_and(|line| line.contains("history 0"))
            );
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "trace timed out"
        );
        std::thread::yield_now();
    }
    assert!(
        other.try_recv().is_err(),
        "trace reached a different operator"
    );
}

#[test]
fn provenance_velocity_rules_admit_untracked_rails_to_the_mint_sink() {
    use crate::lan::provenance::ProvenanceHost;
    use horizon_core::provenance::{Actor, Loaded, MintSource, Minted};

    let dir = tempfile::tempdir().unwrap();
    let Loaded::Active(sink) =
        horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
    else {
        panic!("expected active ledger")
    };
    let host = ProvenanceHost::new(sink);
    for (item, allowed) in [
        ("minecraft:rail", true),
        ("minecraft:diamond", true),
        ("minecraft:dirt", false),
    ] {
        let mut stack = ItemStack::new(item, 1);
        let event = Minted {
            tick: 1,
            id: StackId::NONE,
            item: stack.item.clone(),
            count: 1,
            source: MintSource::BlockBreak,
            actor: Actor::Server,
            at: Location::Block {
                dim: 0,
                pos: [0, 64, 0],
                slot: u16::MAX,
            },
        };
        assert_eq!(
            host.prepare_mint(&mut stack, 64, event, true).is_some(),
            allowed
        );
        assert!(!stack.stack_id.is_tracked(), "{item}");
    }
}

/// A resident region's shell hub books into the server's one ledger, not an independent one:
/// it has the host at all (a click there is observed), and its mints continue the server
/// host's reserved range instead of reserving a fresh block of ids.
#[test]
fn a_region_shell_shares_the_servers_ledger() {
    use horizon_core::provenance::{Actor, MintSource, Minted};

    let dir = tempfile::tempdir().unwrap();
    let sink = ledger(dir.path());
    let (mut hub, _first) = hub_with_sync(SyncData::empty());
    hub.set_provenance(Some(sink));
    let region = hub.region_shell();
    assert!(
        region.provenance_on(),
        "the region shell dropped the ledger"
    );

    let mint = |host: &crate::lan::provenance::ProvenanceHost| {
        let mut stack = ItemStack::new("minecraft:diamond", 1);
        let event = Minted {
            tick: 1,
            id: StackId::NONE,
            item: stack.item.clone(),
            count: 1,
            source: MintSource::BlockBreak,
            actor: Actor::Server,
            at: Location::Block {
                dim: 0,
                pos: [0, 64, 0],
                slot: u16::MAX,
            },
        };
        assert!(host.prepare_mint(&mut stack, 64, event, true).is_some());
        stack.stack_id
    };
    let server_host = hub.provenance_host().unwrap();
    let first = mint(&server_host);
    drop(server_host);
    let region_host = region.provenance_host().unwrap();
    let second = mint(&region_host);
    drop(region_host);
    assert_eq!(
        second.raw(),
        first.raw() + 1,
        "the region minted past the server's block: independent ledgers"
    );
}
